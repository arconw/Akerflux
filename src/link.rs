//! A window's connection to its server: the profile socket on this machine, or
//! SSH or wsl.exe to `akerflux host relay` elsewhere. One reader thread keeps the
//! order of everything the server sends, because each sync reply is a delta
//! on top of the previous one. Only the first connection and Start the server
//! start a server that does not run; a reconnect leaves a stopped one alone.

use crate::api::Profile;
use crate::app::{CommandReply, LinkEvent, RemoteLink};
use crate::desktop_sync::{Call, Command, Hello, ServerCalls, SyncReply, SyncRequest};
use crate::domain::ThreadId;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SYNC_EVERY: Duration = Duration::from_millis(100);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_EVERY: Duration = Duration::from_secs(3);

/// Where a window's server is.
#[derive(Clone, Debug)]
pub enum Route {
    Local(Profile),
    Remote(ServerTarget),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServerTarget {
    /// An OpenSSH host alias or `user@host`, or the name of a WSL distribution.
    pub host: String,
    /// Akerflux on the server. When empty, where `server install` puts it,
    /// else `akerflux` from the PATH of a non-interactive SSH session.
    #[serde(default)]
    pub program: String,
    /// The server's profile; its default profile when empty.
    #[serde(default)]
    pub profile: String,
    /// The SSH command and its options; `$AKERFLUX_SSH` or `ssh` when empty.
    /// For WSL, a command in place of wsl.exe, for tests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh: Vec<String>,
    /// The server runs in a WSL distribution of this computer, not over SSH.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wsl: bool,
}

/// Starts Akerflux where `server install` puts it by default, else from PATH:
/// SSH runs commands without the login files, so ~/.local/bin is often
/// missing from PATH there.
const FIND_PROGRAM: &str =
    "sh -c 'p=\"$HOME\"/.local/bin/akerflux; [ -x \"$p\" ] || p=akerflux; exec \"$p\" \"$@\"' akerflux";

impl ServerTarget {
    /// The server's name in titles and messages.
    #[must_use]
    pub fn label(&self) -> String {
        if self.wsl {
            format!("{} (WSL)", self.host)
        } else {
            self.host.clone()
        }
    }

    /// The command that runs `script` on the server; `ssh_options` come before
    /// the host.
    #[must_use]
    pub fn command(&self, ssh_options: &[&str], script: &str) -> std::process::Command {
        if self.wsl {
            return crate::wsl::run(&self.ssh, &self.host, script);
        }
        let mut command = self.ssh_command();
        command.args(ssh_options).arg(&self.host).arg(script);
        crate::wsl::hide_console(&mut command);
        command
    }

    /// The words of a command that runs `script` on the server in a terminal
    /// of this computer.
    #[must_use]
    pub fn terminal_words(&self, script: &str) -> Vec<String> {
        if self.wsl {
            let mut words = if self.ssh.is_empty() { crate::wsl::words() } else { self.ssh.clone() };
            words.extend(crate::wsl::arguments(&self.host, script));
            return words;
        }
        let mut words = self.ssh_words();
        words.extend(["-t".to_owned(), self.host.clone(), script.to_owned()]);
        words
    }

    /// Keeps the distribution of a WSL server running while the server runs.
    pub fn keep_running(&self) {
        if !self.wsl {
            return;
        }
        let server = format!("{}|{}", self.program.trim(), self.profile.trim());
        let status = self.remote_command(&["--owner", "--json", "host", "status"]);
        if let Err(error) = crate::wsl::keep_running(&self.ssh, &self.host, &server, &status) {
            eprintln!("akerflux: could not keep {} running: {error}", self.host);
        }
    }

    /// The command that runs on the server.
    #[must_use]
    pub fn remote_command(&self, tail: &[&str]) -> String {
        let mut words = Vec::new();
        if !self.profile.trim().is_empty() {
            words.push("--profile".to_owned());
            words.push(self.profile.trim().to_owned());
        }
        words.extend(tail.iter().map(|word| (*word).to_owned()));
        // A leading ~/ stays unquoted so the remote shell expands it.
        let quoted = |word: &str| match word.strip_prefix("~/") {
            Some(rest) => format!("~/{}", shell_words::quote(rest)),
            None => shell_words::quote(word).into_owned(),
        };
        let program = match self.program.trim() {
            "" => FIND_PROGRAM.to_owned(),
            program => quoted(program),
        };
        std::iter::once(program).chain(words.iter().map(|word| quoted(word))).collect::<Vec<_>>().join(" ")
    }

    /// `ssh` with the options of `AKERFLUX_SSH`, for tests and custom setups.
    #[must_use]
    pub fn ssh_command(&self) -> std::process::Command {
        let words = self.ssh_words();
        let mut command = std::process::Command::new(&words[0]);
        command.args(&words[1..]);
        command
    }

    /// The SSH program and its options, without the host.
    #[must_use]
    pub fn ssh_words(&self) -> Vec<String> {
        Some(self.ssh.clone())
            .filter(|words| !words.is_empty())
            .or_else(|| {
                std::env::var("AKERFLUX_SSH")
                    .ok()
                    .and_then(|value| shell_words::split(&value).ok())
            })
            .filter(|words| !words.is_empty())
            .unwrap_or_else(|| vec!["ssh".into()])
    }
}

impl Route {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Local(_) => "This computer".into(),
            Self::Remote(target) => target.label(),
        }
    }
}

struct Connection {
    writer: Box<dyn Write + Send>,
    lines: Receiver<Option<Value>>,
    child: Option<Child>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct Link {
    route: Route,
    connection: Option<Connection>,
    next_id: u64,
    sync_in_flight: Option<u64>,
    last_sync: Option<Instant>,
    retry_at: Instant,
    reported_lost: bool,
    /// The last reason reported, so a new reason after a failed attempt is told too.
    lost_reason: String,
    queued: VecDeque<LinkEvent>,
    stderr: Arc<Mutex<String>>,
    /// A reconnect runs on a thread of its own, so a server that does not
    /// answer never holds up the window.
    pending: Option<Receiver<Result<Connection, String>>>,
    /// The user asked to start the server: the next attempt starts it.
    start: bool,
}

impl Link {
    #[must_use]
    pub fn new(route: Route) -> Self {
        Self {
            route,
            connection: None,
            next_id: 1,
            sync_in_flight: None,
            last_sync: None,
            retry_at: Instant::now(),
            reported_lost: false,
            lost_reason: String::new(),
            queued: VecDeque::new(),
            stderr: Arc::new(Mutex::new(String::new())),
            pending: None,
            start: false,
        }
    }

    #[must_use]
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Connects now, starting a server over SSH that does not run, and returns
    /// the server's greeting.
    pub fn connect(&mut self) -> Result<Hello, String> {
        self.connection = None;
        self.sync_in_flight = None;
        let connection = open(&self.route, &self.stderr, true)?;
        self.greet(connection)
    }

    /// Starts a connection on a thread of its own; [`RemoteLink::poll`] picks it up.
    fn connect_in_background(&mut self) {
        let (tx, rx) = mpsc::channel();
        let (route, stderr) = (self.route.clone(), self.stderr.clone());
        let start = std::mem::take(&mut self.start);
        std::thread::Builder::new()
            .name("akerflux-connect".into())
            .spawn(move || {
                let _ = tx.send(open(&route, &stderr, start));
            })
            .expect("start the link connector");
        self.pending = Some(rx);
    }

    fn greet(&mut self, connection: Connection) -> Result<Hello, String> {
        self.connection = Some(connection);
        self.sync_in_flight = None;
        let (events, hello) = self.call("desktop.hello", json!({}), CONNECT_TIMEOUT);
        self.queued.extend(events);
        let hello = hello.and_then(|value| {
            serde_json::from_value::<Hello>(value).map_err(|error| error.to_string())
        });
        match hello {
            Ok(hello) => {
                if let Route::Remote(target) = &self.route {
                    target.keep_running();
                }
                self.reported_lost = false;
                self.last_sync = None;
                self.start = false;
                // The controller learns of every connection, also the first.
                self.queued.push_back(LinkEvent::Connected(Box::new(hello.clone())));
                Ok(hello)
            }
            Err(error) => {
                self.connection = None;
                Err(self.with_stderr(error))
            }
        }
    }

    /// The first connection failed and the window opens anyway: it shows
    /// `reason` and keeps trying.
    pub fn start_lost(&mut self, reason: String) {
        self.connection = None;
        self.reported_lost = true;
        self.lost_reason.clone_from(&reason);
        self.retry_at = Instant::now() + RETRY_EVERY;
        self.queued.push_back(LinkEvent::Lost(reason));
    }

    fn with_stderr(&self, error: String) -> String {
        let stderr = self.stderr.lock().map(|text| text.trim().to_owned()).unwrap_or_default();
        if stderr.is_empty() {
            error
        } else {
            format!("{error}: {stderr}")
        }
    }

    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let connection = self.connection.as_mut().ok_or("not connected to the server")?;
        let mut bytes = serde_json::to_vec(&line).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        connection
            .writer
            .write_all(&bytes)
            .and_then(|()| connection.writer.flush())
            .map_err(|error| format!("the connection to the server broke: {error}"))?;
        Ok(id)
    }

    /// Sends a request and waits for its reply. Sync replies that arrive first
    /// come back as events, in order.
    fn call(&mut self, method: &str, params: Value, timeout: Duration) -> (Vec<LinkEvent>, Result<Value, String>) {
        let mut events = Vec::new();
        // Offline requests fail at once and leave the next attempt where it was,
        // or a window that keeps asking would never reconnect.
        if self.connection.is_none() {
            return (events, Err(self.with_stderr("not connected to the server".into())));
        }
        let id = match self.send(method, params) {
            Ok(id) => id,
            Err(error) => {
                self.drop_connection(&mut events, error.clone());
                return (events, Err(error));
            }
        };
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let received = match self.connection.as_ref() {
                Some(connection) => connection.lines.recv_timeout(left),
                None => return (events, Err("not connected to the server".into())),
            };
            match received {
                Ok(Some(message)) => {
                    if message.get("id").and_then(Value::as_u64) == Some(id) {
                        return (events, reply_result(&message));
                    }
                    self.handle(message, &mut events);
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    let error = self.with_stderr("the server closed the connection".into());
                    self.drop_connection(&mut events, error.clone());
                    return (events, Err(error));
                }
                Err(RecvTimeoutError::Timeout) => {
                    let error = format!("the server did not answer {method} in time");
                    self.drop_connection(&mut events, error.clone());
                    return (events, Err(error));
                }
            }
        }
    }

    fn handle(&mut self, message: Value, events: &mut Vec<LinkEvent>) {
        let id = message.get("id").and_then(Value::as_u64);
        if id.is_some() && id == self.sync_in_flight {
            self.sync_in_flight = None;
            match reply_result(&message)
                .and_then(|value| serde_json::from_value::<SyncReply>(value).map_err(|error| error.to_string()))
            {
                Ok(reply) => {
                    if reply.more {
                        self.last_sync = None;
                    }
                    events.push(LinkEvent::Sync(reply));
                }
                Err(error) => eprintln!("[link] sync failed: {error}"),
            }
        }
    }

    fn drop_connection(&mut self, events: &mut Vec<LinkEvent>, reason: String) {
        let dropped = self.connection.take().is_some();
        if dropped || !self.reported_lost {
            self.reported_lost = true;
            self.lost_reason.clone_from(&reason);
            events.push(LinkEvent::Lost(reason));
        }
        self.sync_in_flight = None;
        if dropped {
            self.retry_at = Instant::now() + RETRY_EVERY;
        }
    }

    #[must_use]
    pub fn connected(&self) -> bool {
        self.connection.is_some()
    }
}

impl RemoteLink for Link {
    fn server_name(&self) -> Option<String> {
        match &self.route {
            Route::Local(_) => None,
            Route::Remote(target) => Some(target.label()),
        }
    }

    fn retry_now(&mut self) {
        self.retry_at = Instant::now();
    }

    fn start_now(&mut self) {
        self.start = true;
        self.retry_at = Instant::now();
    }

    fn reconnecting(&self) -> bool {
        self.pending.is_some() || (self.start && self.connection.is_none())
    }

    fn command(&mut self, command: &Command) -> (Vec<LinkEvent>, Result<CommandReply, String>) {
        let mut events = self.queued.drain(..).collect::<Vec<_>>();
        let params = json!({ "command": command });
        let (more, reply) = self.call("desktop.command", params, COMMAND_TIMEOUT);
        events.extend(more);
        let reply = reply.and_then(|value| {
            let result = match value.get("result") {
                Some(result) => match (result.get("ok"), result.get("error")) {
                    (_, Some(error)) => Err(error.as_str().unwrap_or("the server refused").to_owned()),
                    (Some(ok), None) => Ok(ok.clone()),
                    (None, None) => Ok(Value::Null),
                },
                None => Ok(Value::Null),
            };
            let sync = value
                .get("sync")
                .cloned()
                .map(serde_json::from_value::<SyncReply>)
                .transpose()
                .map_err(|error| error.to_string())?
                .unwrap_or_default();
            Ok(CommandReply { result, sync })
        });
        (events, reply)
    }

    fn poll(&mut self, open: &[ThreadId]) -> Vec<LinkEvent> {
        let mut events = self.queued.drain(..).collect::<Vec<_>>();
        if self.connection.is_none() {
            let Some(pending) = self.pending.as_ref() else {
                if Instant::now() >= self.retry_at {
                    self.connect_in_background();
                }
                return events;
            };
            let opened = match pending.try_recv() {
                Ok(opened) => opened,
                Err(TryRecvError::Empty) => return events,
                Err(TryRecvError::Disconnected) => Err("the connection attempt ended".into()),
            };
            self.pending = None;
            match opened.and_then(|connection| self.greet(connection)) {
                Ok(_) => events.extend(self.queued.drain(..)),
                Err(error) => {
                    events.extend(self.queued.drain(..));
                    // Start the server came during an attempt that does not start it.
                    self.retry_at = if self.start { Instant::now() } else { Instant::now() + RETRY_EVERY };
                    if !self.reported_lost || self.lost_reason != error {
                        self.reported_lost = true;
                        self.lost_reason.clone_from(&error);
                        events.push(LinkEvent::Lost(error));
                    }
                    return events;
                }
            }
        }
        loop {
            let received = match self.connection.as_ref() {
                Some(connection) => connection.lines.try_recv(),
                None => break,
            };
            match received {
                Ok(Some(message)) => self.handle(message, &mut events),
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    let error = self.with_stderr("the server closed the connection".into());
                    self.drop_connection(&mut events, error);
                    return events;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        let due = self.last_sync.is_none_or(|last| last.elapsed() >= SYNC_EVERY);
        if self.sync_in_flight.is_none() && due {
            let request = SyncRequest { open: open.to_vec(), newest_first: true };
            match self.send("desktop.sync", json!(request)) {
                Ok(id) => {
                    self.sync_in_flight = Some(id);
                    self.last_sync = Some(Instant::now());
                }
                Err(error) => self.drop_connection(&mut events, error),
            }
        }
        events
    }
}

/// A second connection to the server for [`Call`]s, which any thread of the
/// window may send. It connects when the first call comes and again after a
/// failure.
pub struct LinkCalls {
    route: Route,
    state: Mutex<Lane>,
    /// Calls that start an agent wait here, so quick ones never queue behind them.
    slow: Mutex<Lane>,
    stderr: Arc<Mutex<String>>,
}

#[derive(Default)]
struct Lane {
    connection: Option<Connection>,
    next: u64,
    /// A failed connection makes calls fail at once for a while, so panels
    /// that ask on every refresh do not start SSH again and again.
    failed_at: Option<Instant>,
}

impl LinkCalls {
    #[must_use]
    pub fn new(route: Route) -> Self {
        Self {
            route,
            state: Mutex::default(),
            slow: Mutex::default(),
            stderr: Arc::new(Mutex::new(String::new())),
        }
    }
}

impl ServerCalls for LinkCalls {
    fn call(&self, call: &Call) -> Result<Value, String> {
        let lane = if call.is_slow() { &self.slow } else { &self.state };
        let mut state = lane.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Lane { connection, next, failed_at } = &mut *state;
        if connection.is_none() {
            if failed_at.is_some_and(|at| at.elapsed() < RETRY_EVERY) {
                return Err("not connected to the server".into());
            }
            let connected = open(&self.route, &self.stderr, false);
            *failed_at = connected.is_err().then(Instant::now);
            *connection = Some(connected?);
        }
        *next += 1;
        let id = *next;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "desktop.call", "params": {"call": call}});
        let result = (|| {
            let open = connection.as_mut().ok_or("not connected to the server")?;
            let mut bytes = serde_json::to_vec(&line).map_err(|error| error.to_string())?;
            bytes.push(b'\n');
            open.writer
                .write_all(&bytes)
                .and_then(|()| open.writer.flush())
                .map_err(|error| format!("the connection to the server broke: {error}"))?;
            let deadline = Instant::now() + COMMAND_TIMEOUT;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match open.lines.recv_timeout(left) {
                    Ok(Some(message)) if message.get("id").and_then(Value::as_u64) == Some(id) => {
                        return Ok(reply_result(&message));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                        return Err("the server closed the connection".to_owned());
                    }
                    Err(RecvTimeoutError::Timeout) => return Err("the server did not answer in time".to_owned()),
                }
            }
        })();
        match result {
            Ok(reply) => reply,
            Err(error) => {
                *connection = None;
                *failed_at = Some(Instant::now());
                Err(error)
            }
        }
    }
}

fn reply_result(message: &Value) -> Result<Value, String> {
    if let Some(error) = message.get("error") {
        return Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the server refused the request")
            .to_owned());
    }
    Ok(message.get("result").cloned().unwrap_or(Value::Null))
}

/// Reads JSON lines on a thread of its own; `None` marks the end. Other lines
/// go to `other`, when there is one.
fn spawn_reader(reader: impl Read + Send + 'static, other: Option<Arc<Mutex<String>>>) -> Receiver<Option<Value>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("akerflux-link".into())
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match serde_json::from_slice::<Value>(&line) {
                        Ok(value) => {
                            if tx.send(Some(value)).is_err() {
                                return;
                            }
                        }
                        Err(_) => {
                            if let Some(other) = &other {
                                keep_line(other, &crate::wsl::decode(&line));
                            }
                        }
                    },
                }
            }
            let _ = tx.send(None);
        })
        .expect("start the link reader");
    rx
}

/// `start`: over SSH, the relay starts the server when it does not run.
fn open(route: &Route, stderr: &Arc<Mutex<String>>, start: bool) -> Result<Connection, String> {
    match route {
        Route::Local(profile) => connect_local(profile),
        Route::Remote(target) => connect_remote(target, stderr, start),
    }
}

/// What the connecting program said, for the reason of a failure.
fn keep_line(text: &Mutex<String>, line: &str) {
    let line = line.trim();
    // A new host key is no reason why a connection failed.
    if line.is_empty() || line.starts_with("Warning: Permanently added") {
        return;
    }
    if let Ok(mut text) = text.lock() {
        if text.len() > 4000 {
            text.clear();
        }
        text.push_str(line);
        text.push('\n');
    }
}

#[cfg(not(unix))]
fn connect_local(_profile: &Profile) -> Result<Connection, String> {
    Err("this computer runs no Akerflux server".into())
}

#[cfg(unix)]
fn connect_local(profile: &Profile) -> Result<Connection, String> {
    let stream = std::os::unix::net::UnixStream::connect(profile.socket_path())
        .map_err(|error| format!("no server runs on this computer: {error}"))?;
    let token = crate::api::read_owner_token(profile).map_err(|error| error.to_string())?;
    let reader = stream.try_clone().map_err(|error| error.to_string())?;
    let mut connection = Connection {
        writer: Box::new(stream),
        lines: spawn_reader(reader, None),
        child: None,
    };
    let auth = json!({"jsonrpc": "2.0", "id": 0, "method": "auth", "params": {"token": token}});
    writeln!(connection.writer, "{auth}").map_err(|error| error.to_string())?;
    match connection.lines.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Some(reply)) if reply.pointer("/result/authorized") == Some(&json!(true)) => Ok(connection),
        Ok(Some(reply)) => Err(format!(
            "the server refused this window: {}",
            reply_result(&reply).err().unwrap_or_default()
        )),
        _ => Err("the server did not answer".into()),
    }
}

fn connect_remote(target: &ServerTarget, stderr_text: &Arc<Mutex<String>>, start: bool) -> Result<Connection, String> {
    let relay: &[&str] = if start { &["host", "relay", "--start"] } else { &["host", "relay"] };
    // A machine that is off fails within ConnectTimeout, not the system's minutes.
    let options = ["-T", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4", "-o", "ConnectTimeout=10"];
    let mut command = target.command(&options, &target.remote_command(relay));
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (program, name) = if target.wsl { ("wsl.exe", "wsl") } else { ("ssh", "ssh") };
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {program}: {error}"))?;
    let stdin = child.stdin.take().ok_or_else(|| format!("{program} has no input"))?;
    let stdout = child.stdout.take().ok_or_else(|| format!("{program} has no output"))?;
    if let Ok(mut text) = stderr_text.lock() {
        text.clear();
    }
    if let Some(stderr) = child.stderr.take() {
        let keep = stderr_text.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
                keep_line(&keep, &crate::wsl::decode(&line));
                line.clear();
            }
        });
    }
    let connection = Connection {
        writer: Box::new(stdin),
        // wsl.exe writes its own errors to standard output.
        lines: spawn_reader(stdout, target.wsl.then(|| stderr_text.clone())),
        child: Some(child),
    };
    // The relay greets first, after it joined the server as the owner.
    match connection.lines.recv_timeout(CONNECT_TIMEOUT) {
        Ok(Some(message)) if message.get("method").and_then(Value::as_str) == Some("relay") => {
            Ok(connection)
        }
        Ok(Some(_)) => Err("the server answered with something other than an Akerflux relay".into()),
        _ => {
            std::thread::sleep(Duration::from_millis(100));
            let stderr = stderr_text.lock().map(|text| text.trim().to_owned()).unwrap_or_default();
            Err(if stderr.is_empty() {
                format!("{name} {} closed before the Akerflux relay answered", target.host)
            } else {
                format!("{name} {}: {stderr}", target.host)
            })
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(path: &std::path::Path, name: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\necho {name} \"$@\"\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// What the remote shell of a non-interactive SSH session runs.
    fn run_remote(home: &std::path::Path, path: &str, target: &ServerTarget) -> String {
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(target.remote_command(&["host", "relay", "--start"]))
            .env_clear()
            .env("HOME", home)
            .env("PATH", path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn a_host_alone_finds_akerflux_where_server_install_puts_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let other = dir.path().join("usr/bin");
        program(&other.join("akerflux"), "path");
        let target = ServerTarget { host: "server".into(), profile: "~/p".into(), ..Default::default() };
        let path = format!("{}:/usr/bin:/bin", other.display());
        let profile = home.join("p");
        assert_eq!(run_remote(&home, &path, &target), format!("path --profile {} host relay --start", profile.display()));
        program(&home.join(".local/bin/akerflux"), "installed");
        assert_eq!(run_remote(&home, &path, &target), format!("installed --profile {} host relay --start", profile.display()));
        let named = ServerTarget { program: other.join("akerflux").display().to_string(), ..target };
        assert!(run_remote(&home, &path, &named).starts_with("path "), "a named program is used as given");
    }

    #[test]
    fn wsl_runs_the_same_command_in_the_distribution_without_a_second_shell() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        program(&home.join(".local/bin/akerflux"), "installed");
        let target = ServerTarget { host: "Ubuntu 26".into(), profile: "~/p".into(), wsl: true, ..Default::default() };
        assert_eq!(target.label(), "Ubuntu 26 (WSL)");
        let words = target.terminal_words(&target.remote_command(&["host", "relay", "--start"]));
        assert_eq!(words[1..6], ["-d", "Ubuntu 26", "--exec", "sh", "-c"]);
        // What wsl.exe starts in the distribution.
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &words[6]])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            format!("installed --profile {} host relay --start", home.join("p").display())
        );
    }
}
