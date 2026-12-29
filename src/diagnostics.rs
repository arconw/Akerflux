//! Opt-in desktop diagnostics. Callers format only the metadata that belongs
//! in a shareable report. Never send Display/Debug output from an external
//! error, process, input event, settings object or application state.

mod system;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FILE_LIMIT: u64 = 256 * 1024;
const CONTEXT_LIMIT: usize = 8 * 1024;
const LINE_LIMIT: usize = 1024;
const QUEUE_LIMIT: usize = 256;
const UI_STALL: Duration = Duration::from_secs(1);
const CURRENT: &str = "current.log";
const PREVIOUS: &str = "previous.log";

static ENABLED: AtomicBool = AtomicBool::new(false);
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static ACTIVE: Mutex<Option<Session>> = Mutex::new(None);
static PANIC_HOOK: Once = Once::new();

enum Message {
    Entry { timestamp_ms: u128, text: String },
    Snapshot(mpsc::Sender<io::Result<Vec<u8>>>),
    Flush(mpsc::Sender<()>),
}

struct Session {
    sender: mpsc::SyncSender<Message>,
    writer: JoinHandle<()>,
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

pub(crate) fn record(area: &'static str, details: impl FnOnce() -> String) {
    if !enabled() {
        return;
    }
    let message = Message::Entry {
        timestamp_ms: timestamp_ms(),
        text: format!("{area} {}", details()),
    };
    if !ACTIVE
        .try_lock()
        .ok()
        .and_then(|active| {
            active
                .as_ref()
                .map(|session| session.sender.try_send(message).is_ok())
        })
        .unwrap_or(false)
    {
        DROPPED.fetch_add(1, Relaxed);
    }
}

pub(crate) fn heartbeat() {
    HEARTBEAT.fetch_add(1, Relaxed);
}

pub(crate) fn prepare_directory(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    if fs::symlink_metadata(dir)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::other("diagnostic directory is not a directory"))
    }
}

pub(crate) fn start(dir: &Path, backend: &'static str) -> io::Result<()> {
    let mut active = ACTIVE.lock().unwrap_or_else(|error| error.into_inner());
    if active.is_some() {
        return Ok(());
    }
    prepare_directory(dir)?;
    let log = DiskLog::open(dir.to_owned())?;
    let (sender, receiver) = mpsc::sync_channel(QUEUE_LIMIT);
    HEARTBEAT.store(0, Relaxed);
    DROPPED.store(0, Relaxed);
    let writer = thread::Builder::new()
        .name("akerflux-diagnostics".into())
        .spawn(move || write_session(log, receiver, backend))?;
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record("panic", || match info.location() {
                Some(location) => {
                    let file = location.file();
                    let source = if file.starts_with("src/")
                        && file
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"/_.".contains(&byte))
                    {
                        file
                    } else {
                        "external"
                    };
                    format!(
                        "source={source} line={} column={}",
                        location.line(),
                        location.column()
                    )
                }
                None => "location=unavailable".into(),
            });
            flush_panic();
            previous(info);
        }));
    });
    *active = Some(Session { sender, writer });
    ENABLED.store(true, Relaxed);
    Ok(())
}

fn flush_panic() {
    if !enabled() || thread::current().name() == Some("akerflux-diagnostics") {
        return;
    }
    let (reply, result) = mpsc::channel();
    let queued = ACTIVE.try_lock().ok().is_some_and(|active| {
        active
            .as_ref()
            .is_some_and(|session| session.sender.try_send(Message::Flush(reply)).is_ok())
    });
    if queued {
        // A panic at an FFI boundary can abort before the session drops.
        let _ = result.recv_timeout(Duration::from_millis(100));
    }
}

pub(crate) fn stop() {
    ENABLED.store(false, Relaxed);
    let session = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    if let Some(Session { sender, writer }) = session {
        drop(sender);
        let _ = writer.join();
    }
}

pub(crate) fn save_report(dir: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("missing report directory"))?;
    if destination
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            [CURRENT, PREVIOUS].contains(&name)
                && parent
                    .canonicalize()
                    .ok()
                    .zip(dir.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b)
        })
    {
        return Err(io::Error::other("cannot overwrite a diagnostic log"));
    }
    let sender = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(|session| session.sender.clone());
    let report = if let Some(sender) = sender {
        let (reply, result) = mpsc::channel();
        sender
            .send(Message::Snapshot(reply))
            .map_err(io::Error::other)?;
        drop(sender);
        result.recv().map_err(io::Error::other)??
    } else {
        read_report(dir)?
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&report)?;
    file.persist(destination)?;
    Ok(())
}

fn timestamp_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn write_session(mut log: DiskLog, receiver: mpsc::Receiver<Message>, backend: &str) {
    let _ = log.write(timestamp_ms(), "diagnostics enabled");
    let build = format!(
        "build version={} commit={} os={} arch={} backend={}",
        crate::build_info::VERSION,
        env!("AKERFLUX_BUILD_COMMIT"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        backend,
    );
    let _ = log.write_context(
        std::iter::once(build).chain(
            system::facts()
                .into_iter()
                .map(|line| format!("system {line}")),
        ),
    );
    let mut heartbeat = HEARTBEAT.load(Relaxed);
    let mut last_beat = Instant::now();
    let mut stalled = false;
    loop {
        let next = receiver.recv_timeout(Duration::from_millis(250));
        let current = HEARTBEAT.load(Relaxed);
        let elapsed = last_beat.elapsed();
        if current != heartbeat {
            if stalled {
                let _ = log.write(
                    timestamp_ms(),
                    &format!("ui recovered elapsed_ms={}", elapsed.as_millis()),
                );
            }
            stalled = false;
            heartbeat = current;
            last_beat = Instant::now();
        } else if !stalled && elapsed >= UI_STALL && enabled() {
            stalled = true;
            let _ = log.write(
                timestamp_ms(),
                &format!("ui stalled elapsed_ms={}", elapsed.as_millis()),
            );
        }
        let missed = DROPPED.swap(0, Relaxed);
        if missed > 0 {
            let _ = log.write(timestamp_ms(), &format!("diagnostics dropped={missed}"));
        }
        match next {
            Ok(Message::Entry { timestamp_ms, text }) => {
                let _ = log.write(timestamp_ms, &text);
            }
            Ok(Message::Snapshot(reply)) => {
                let _ = reply.send(read_report(&log.dir));
            }
            Ok(Message::Flush(reply)) => {
                let _ = reply.send(());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = log.write(timestamp_ms(), "diagnostics disabled");
}

struct DiskLog {
    dir: PathBuf,
    file: File,
    len: u64,
    context: Vec<u8>,
}

impl DiskLog {
    fn open(dir: PathBuf) -> io::Result<Self> {
        let file = open_log(&dir.join(CURRENT), true)?;
        let len = file.metadata()?.len();
        Ok(Self {
            dir,
            file,
            len,
            context: Vec::new(),
        })
    }

    fn write_context(&mut self, entries: impl Iterator<Item = String>) -> io::Result<()> {
        let millis = timestamp_ms();
        for entry in entries {
            if let Some(line) = log_line(millis, &entry) {
                if self.context.len() + line.len() > CONTEXT_LIMIT {
                    break;
                }
                self.write(millis, &entry)?;
                self.context.extend_from_slice(line.as_bytes());
            }
        }
        Ok(())
    }

    fn write(&mut self, millis: u128, text: &str) -> io::Result<()> {
        let Some(line) = log_line(millis, text) else {
            return Ok(());
        };
        if self.len + line.len() as u64 > FILE_LIMIT {
            let current = self.dir.join(CURRENT);
            let previous = self.dir.join(PREVIOUS);
            #[cfg(windows)]
            if previous.exists() {
                fs::remove_file(&previous)?;
            }
            fs::rename(&current, previous)?;
            self.file = open_log(&current, true)?;
            // Repeat the report's build and system facts as old events expire.
            self.file.write_all(&self.context)?;
            self.len = self.context.len() as u64;
        }
        self.file.write_all(line.as_bytes())?;
        self.len += line.len() as u64;
        Ok(())
    }
}

fn log_line(millis: u128, text: &str) -> Option<String> {
    // All event fields are ASCII and single-line.
    (text.len() <= LINE_LIMIT && text.bytes().all(|byte| (b' '..=b'~').contains(&byte)))
        .then(|| format!("{}.{:03} {text}\n", millis / 1000, millis % 1000))
}

fn open_log(path: &Path, append: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    if append {
        options.create(true).append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("diagnostic log is not a regular file"))
    }
}

fn read_report(dir: &Path) -> io::Result<Vec<u8>> {
    let mut report = b"Akerflux diagnostics report\nTimes are Unix seconds (UTC).\n\n".to_vec();
    let header_len = report.len();
    for name in [PREVIOUS, CURRENT] {
        match open_log(&dir.join(name), false) {
            Ok(file) => {
                file.take(FILE_LIMIT).read_to_end(&mut report)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if report.len() == header_len {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no diagnostic events",
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_log_is_bounded_and_exports_complete_lines_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut log = DiskLog::open(path.to_owned()).unwrap();
        log.write_context(std::iter::once("build version=test".into()))
            .unwrap();
        let details = "a".repeat(LINE_LIMIT - 32);
        for index in 0..900 {
            log.write(index, &format!("entry {index:03} {details}"))
                .unwrap();
        }
        log.write(900, "invalid\nprivate").unwrap();
        let backup_len = fs::metadata(path.join(PREVIOUS)).unwrap().len();
        let latest_len = fs::metadata(path.join(CURRENT)).unwrap().len();
        assert!(backup_len > FILE_LIMIT - LINE_LIMIT as u64);
        assert!(latest_len <= FILE_LIMIT);
        let report = String::from_utf8(read_report(path).unwrap()).unwrap();
        assert!(!report.contains("entry 000 "));
        assert!(!report.contains("private"));
        assert!(report.contains("build version=test"));
        let recent = report
            .lines()
            .filter_map(|line| line.split_whitespace().nth(2)?.parse::<u32>().ok())
            .collect::<Vec<_>>();
        assert_eq!(recent.last(), Some(&899));
        assert!(recent.windows(2).all(|pair| pair[0] + 1 == pair[1]));
    }
}
