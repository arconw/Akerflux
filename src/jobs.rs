//! The queue for heavy commands of all agents. It only decides who may start:
//! `af run` starts the command itself, in the shell of its caller, and holds the
//! turn for as long as its connection to the host is open.

use crate::app::Process;
use crate::domain::ThreadId;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a turn is held for a chat that was told about it.
pub(crate) const OFFER: Duration = Duration::from_secs(2 * 60);
/// How long a chat keeps its place without asking again.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// How long a job may wait, and then run, before its chat counts as finished
/// anyway. A development server never ends.
const HOLD: Duration = Duration::from_secs(30 * 60);
const MAX_JOBS: usize = 200;
const MAX_LABEL: usize = 200;
pub(crate) const MAX_RUNNING: u64 = 64;
pub(crate) const MAX_THREADS: u64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Limits {
    /// Commands that may run at once.
    pub running: u32,
    /// Threads of each command, or all of them.
    pub threads: Option<u32>,
    pub set_by: Option<ThreadId>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            running: 1,
            threads: None,
            set_by: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobState {
    Waiting,
    /// The chat was told that its turn has come. The turn is held until then.
    Offered(Instant),
    Running,
}

/// What the host can do with a chat that is not waiting inside `af run`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChatState {
    Idle,
    Busy,
    /// Deleted.
    Gone,
}

pub(crate) struct Request<'a> {
    pub chat: Option<ThreadId>,
    pub command: &'a str,
    pub folder: &'a Path,
    pub unless_running: Vec<String>,
    /// The command outlives the call of its agent and wakes the chat.
    pub background: bool,
    /// The command is heavy and needs a turn.
    pub queued: bool,
    pub log: Option<&'a str>,
    /// The connection that asks, and its process.
    pub client: u64,
    pub process: Option<u32>,
    /// The token of the job this command was started by.
    pub inside: Option<&'a str>,
    /// Process IDs above the caller, which find that job without the token.
    pub ancestors: &'a [u32],
}

#[derive(Clone, Debug)]
pub(crate) struct Job {
    pub id: u64,
    /// Marks the commands that this one starts.
    pub token: String,
    pub chat: Option<ThreadId>,
    pub folder: PathBuf,
    pub state: JobState,
    /// Needs no turn: not heavy, or started by a running job, whose turn it
    /// uses.
    pub free: bool,
    pub background: bool,
    /// The output of a background command.
    pub log: Option<String>,
    /// When a background command started to run.
    pub started: Option<Instant>,
    queued: bool,
    /// The job that started this one.
    within: Option<u64>,
    /// The connection that added it. A background job ends with it.
    owner: u64,
    added: Instant,
    /// Running programs it waits for.
    pub blocked: Vec<String>,
    command: String,
    unless_running: Vec<String>,
    clients: Vec<u64>,
    process: Option<u32>,
    joined: Instant,
    /// When the last connection closed.
    left: Option<Instant>,
    /// The chat let an offered turn pass, so it is not woken again.
    missed: bool,
    /// The chat was stopped, so the place ends with the connection.
    stopped: bool,
}

impl Job {
    pub fn label(&self) -> String {
        one_line(&self.command)
    }

    fn holds_turn(&self) -> bool {
        !self.free && self.state != JobState::Waiting
    }

    pub fn is_heavy(&self) -> bool {
        self.queued
    }

    /// Whether its chat waits for it without a turn of its own.
    pub fn outlives_turn(&self) -> bool {
        self.background || (self.clients.is_empty() && self.state != JobState::Running)
    }
}

/// A text from an agent as one short line that cannot imitate other output.
pub(crate) fn one_line(text: &str) -> String {
    let mut label = text
        .split(|character: char| character.is_control() || character.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    label.retain(|character| {
        !matches!(character, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    });
    if label.chars().count() > MAX_LABEL {
        label = label.chars().take(MAX_LABEL).chain(['…']).collect();
    }
    label
}

pub(crate) struct JobQueue {
    limits: Limits,
    file: Option<PathBuf>,
    /// In the order of their turns.
    jobs: Vec<Job>,
    next: u64,
}

impl Default for JobQueue {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            file: None,
            jobs: Vec::new(),
            next: 1,
        }
    }
}

impl JobQueue {
    /// Reads the limits from `file` and keeps them there from now on.
    pub fn open(&mut self, file: &Path) {
        if self.file.as_deref() == Some(file) {
            return;
        }
        self.file = Some(file.to_owned());
        match std::fs::read(file) {
            Ok(bytes) => match serde_json::from_slice::<Limits>(&bytes) {
                Ok(limits) => {
                    self.limits = Limits {
                        running: limits.running.max(1),
                        ..limits
                    };
                }
                Err(error) => eprintln!("[jobs] {}: {error}", file.display()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("[jobs] {}: {error}", file.display()),
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn set_limits(&mut self, limits: Limits) -> Result<(), String> {
        if let Some(file) = &self.file {
            let write = || {
                let folder = file.parent().unwrap_or(Path::new("."));
                let mut next = tempfile::NamedTempFile::new_in(folder)?;
                next.write_all(&serde_json::to_vec(&limits)?)?;
                next.persist(file).map_err(|error| error.error)?;
                Ok::<_, std::io::Error>(())
            };
            write().map_err(|error| format!("{}: {error}", file.display()))?;
        }
        self.limits = limits;
        Ok(())
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.jobs.iter().find(|job| job.id == id)
    }

    /// The job that a connection already belongs to.
    pub fn of_client(&self, client: u64, id: u64) -> Option<&Job> {
        self.get(id).filter(|job| job.clients.contains(&client))
    }

    /// Adds a command, or takes up the place that its chat already has.
    pub fn join(&mut self, request: Request, token: String, now: Instant) -> Result<u64, String> {
        let within = self.outer(&request);
        let holder = within.and_then(|id| self.holder(id)).filter(|_| request.queued);
        let nested = holder.is_some();
        if let Some(outer) = self.jobs.iter_mut().find(|job| Some(job.id) == holder) {
            // A command inside a running job must not wait for that job's end.
            outer.clients.push(request.client);
            if request.unless_running.is_empty() && !request.background {
                return Ok(outer.id);
            }
        } else if !request.background
            && let Some(job) = self.jobs.iter_mut().find(|job| {
                job.chat.is_some()
                    && !job.background
                    && job.chat == request.chat
                    && job.clients.is_empty()
                    && job.command == request.command
                    && job.folder == request.folder
            })
        {
            job.unless_running = request.unless_running;
            job.blocked.clear();
            job.clients.push(request.client);
            job.process = request.process;
            job.joined = now;
            job.left = None;
            job.missed = false;
            job.stopped = false;
            return Ok(job.id);
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(format!("The queue already has {MAX_JOBS} commands."));
        }
        let id = self.next;
        self.next += 1;
        self.jobs.push(Job {
            id,
            token,
            chat: request.chat,
            folder: request.folder.to_owned(),
            state: JobState::Waiting,
            free: nested || !request.queued,
            background: request.background,
            log: request.log.map(one_line),
            started: None,
            queued: request.queued,
            within,
            owner: request.client,
            added: now,
            blocked: Vec::new(),
            command: request.command.to_owned(),
            unless_running: request.unless_running,
            clients: vec![request.client],
            process: request.process,
            joined: now,
            left: None,
            missed: false,
            stopped: false,
        });
        Ok(id)
    }

    /// The running job that a command was started by.
    fn outer(&self, request: &Request) -> Option<u64> {
        let running = |job: &&Job| job.state == JobState::Running;
        let found = |wanted: &dyn Fn(&Job) -> bool| {
            self.jobs.iter().filter(running).find(|job| wanted(job)).map(|job| job.id)
        };
        found(&|job| request.inside == Some(job.token.as_str())).or_else(|| {
            // The nearest one, when jobs are inside each other.
            request.ancestors.iter().find_map(|id| found(&|job| job.process == Some(*id)))
        })
    }

    /// The job whose turn `id` uses. A background command that is not heavy
    /// has none itself, but may be a part of a job that has.
    fn holder(&self, id: u64) -> Option<u64> {
        let mut next = Some(id);
        while let Some(job) = next.and_then(|id| self.get(id)) {
            if job.queued && job.state == JobState::Running {
                return Some(job.id);
            }
            next = job.within.filter(|outer| *outer < job.id);
        }
        None
    }

    /// Gives up the place of a command, or stops a background job. The process
    /// that runs it ends it when it finds the job gone.
    pub fn remove(&mut self, id: u64) {
        self.jobs.retain(|job| job.id != id || !(job.background || job.state != JobState::Running));
    }

    /// Ends a background job that has a result. Commands which it started and
    /// left behind keep the turn.
    pub fn finish(&mut self, id: u64) -> Option<Job> {
        let index = self.jobs.iter().position(|job| job.id == id && job.background)?;
        let job = &mut self.jobs[index];
        let finished = job.clone();
        job.clients.retain(|client| *client != job.owner);
        if job.clients.is_empty() {
            self.jobs.remove(index);
        } else {
            job.background = false;
        }
        Some(finished)
    }

    /// The unfinished jobs of a chat that go on without its turn.
    pub fn unfinished(&self, chat: ThreadId) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(move |job| job.chat == Some(chat) && job.outlives_turn())
    }

    /// Whether the chat has a job whose result it probably still reports.
    pub fn holds_report(&self, chat: ThreadId, now: Instant) -> bool {
        self.unfinished(chat).any(|job| {
            now.saturating_duration_since(job.started.unwrap_or(job.added)) < HOLD
        })
    }

    /// Gives up the places that a stopped chat kept. The commands in its shell
    /// may take a moment to end. Its background jobs are stopped.
    pub fn leave(&mut self, chat: ThreadId) -> bool {
        let before = self.jobs.len();
        self.jobs.retain_mut(|job| {
            let own = job.chat == Some(chat);
            job.stopped |= own;
            !own || !(job.background || job.clients.is_empty())
        });
        self.jobs.len() != before
    }

    /// Drops closed connections. The turn of a job ends with its last one. A
    /// chat that still waits keeps its place. Returns whether anything changed
    /// and the background jobs that were cut off.
    pub fn retain_clients(
        &mut self,
        open: impl Fn(u64) -> bool,
        now: Instant,
    ) -> (bool, Vec<Job>) {
        let before = self.jobs.len();
        let mut lost = Vec::new();
        let mut left = false;
        self.jobs.retain_mut(|job| {
            if job.clients.is_empty() {
                return true;
            }
            job.clients.retain(|client| open(*client));
            if job.background && !job.clients.contains(&job.owner) {
                lost.push(job.clone());
                left = true;
                job.background = false;
                job.stopped = true;
            }
            if !job.clients.is_empty() {
                return true;
            }
            left = true;
            job.left = Some(now);
            job.process = None;
            job.state != JobState::Running
                && job.chat.is_some()
                && !job.free
                && !job.stopped
        });
        (left || self.jobs.len() != before, lost)
    }

    /// Whether some command waits for a program to stop.
    pub fn needs_processes(&self) -> bool {
        self.jobs
            .iter()
            .any(|job| job.state == JobState::Waiting && !job.unless_running.is_empty())
    }

    /// Hands out the free turns. Returns whether anything changed and the jobs
    /// whose chats have to be told about their turn. `processes` comes with the
    /// time when it was read.
    pub fn advance(
        &mut self,
        now: Instant,
        processes: Option<(Instant, &[Process])>,
        chat: impl Fn(ThreadId) -> ChatState,
    ) -> (bool, Vec<u64>) {
        let before = self.jobs.len();
        self.jobs.retain(|job| {
            let gone = job.chat.is_none_or(|id| chat(id) == ChatState::Gone);
            match job.left {
                Some(left) => !gone && now.saturating_duration_since(left) < KEEP,
                None => !(gone && job.background),
            }
        });
        let mut changed = self.jobs.len() != before;
        for job in &mut self.jobs {
            if let JobState::Offered(until) = job.state
                && (now >= until || !job.clients.is_empty())
            {
                // A returning chat starts below, because it is the first in
                // the queue that can.
                job.missed = job.clients.is_empty();
                job.state = JobState::Waiting;
                changed = true;
            }
        }
        let running = self.jobs.iter().filter(|job| job.holds_turn()).count();
        let mut free = (self.limits.running as usize).saturating_sub(running);
        let mut woken = HashSet::new();
        let mut offers = Vec::new();
        for job in &mut self.jobs {
            if job.state != JobState::Waiting {
                continue;
            }
            if !job.unless_running.is_empty() {
                let Some((_, processes)) = processes.filter(|(read, _)| *read >= job.joined) else {
                    continue;
                };
                let blocked = running_programs(&job.unless_running, job.process, processes);
                if job.blocked != blocked {
                    job.blocked = blocked;
                    changed = true;
                }
                if !job.blocked.is_empty() {
                    continue;
                }
            }
            if !job.free && free == 0 {
                continue;
            }
            if !job.clients.is_empty() {
                job.state = JobState::Running;
                job.started = Some(now);
            } else {
                let Some(id) = job.chat.filter(|id| {
                    !job.missed && !woken.contains(id) && chat(*id) == ChatState::Idle
                }) else {
                    continue;
                };
                woken.insert(id);
                offers.push(job.id);
                job.state = JobState::Offered(now + OFFER);
            }
            changed = true;
            free = free.saturating_sub(usize::from(!job.free));
        }
        (changed, offers)
    }

    /// The jobs that have to end or start before `job` can start.
    pub fn waits_for(&self, job: &Job) -> Vec<&Job> {
        let holders = self.jobs.iter().filter(|other| other.holds_turn()).count();
        if job.state != JobState::Waiting || job.free || holders < self.limits.running as usize {
            return Vec::new();
        }
        self.jobs
            .iter()
            .filter(|other| {
                other.holds_turn()
                    || (other.id < job.id && !other.free && other.blocked.is_empty())
            })
            .collect()
    }
}

/// The wanted programs that run, without those above `caller`: it would wait
/// for its own end.
fn running_programs(wanted: &[String], caller: Option<u32>, processes: &[Process]) -> Vec<String> {
    let mut own = BTreeSet::new();
    let mut next = caller;
    while let Some(id) = next.filter(|id| own.insert(*id)) {
        next = processes.iter().find(|process| process.pid == id).map(|process| process.parent);
    }
    // Linux cuts process names after 15 bytes.
    let named = |process: &Process, wanted: &str| {
        process.name == wanted || (process.name.len() == 15 && wanted.starts_with(&process.name))
    };
    processes
        .iter()
        .filter(|process| !own.contains(&process.pid))
        .filter(|process| wanted.iter().any(|wanted| named(process, wanted)))
        .map(|process| format!("{} ({})", process.name, process.pid))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        queue: JobQueue,
        now: Instant,
    }

    fn fixture(running: u32) -> Fixture {
        let mut queue = JobQueue::default();
        queue.limits.running = running;
        Fixture {
            queue,
            now: Instant::now(),
        }
    }

    impl Fixture {
        /// Each command comes from the connection and process with its number.
        fn join(&mut self, client: u64, chat: u64, command: &str) -> u64 {
            self.join_with(client, chat, command, &[], None, &[])
        }

        fn join_with(
            &mut self,
            client: u64,
            chat: u64,
            command: &str,
            unless: &[&str],
            inside: Option<&str>,
            ancestors: &[u32],
        ) -> u64 {
            self.ask(client, chat, command, unless, inside, ancestors, (false, true))
        }

        /// A background job with the token and connection `client`.
        fn background(&mut self, client: u64, chat: u64, queued: bool, inside: Option<&str>) -> u64 {
            self.ask(client, chat, "job", &[], inside, &[], (true, queued))
        }

        #[allow(clippy::too_many_arguments)]
        fn ask(
            &mut self,
            client: u64,
            chat: u64,
            command: &str,
            unless: &[&str],
            inside: Option<&str>,
            ancestors: &[u32],
            (background, queued): (bool, bool),
        ) -> u64 {
            let request = Request {
                background,
                queued,
                log: None,
                chat: (chat > 0).then(|| ThreadId::new(chat)),
                command,
                folder: Path::new("/p"),
                unless_running: unless.iter().map(|name| (*name).to_owned()).collect(),
                client,
                process: Some(client as u32),
                inside,
                ancestors,
            };
            self.queue.join(request, format!("token-{client}"), self.now).unwrap()
        }

        fn close(&mut self, client: u64) -> usize {
            self.queue.retain_clients(|open| open != client, self.now).1.len()
        }

        fn advance(&mut self) -> Vec<u64> {
            self.queue.advance(self.now, None, |_| ChatState::Idle).1
        }

        fn running(&self) -> Vec<u64> {
            let running = |job: &&Job| job.state == JobState::Running;
            self.queue.jobs.iter().filter(running).map(|job| job.id).collect()
        }

        fn waits_for(&self, id: u64) -> Vec<u64> {
            let job = self.queue.get(id).unwrap();
            self.queue.waits_for(job).iter().map(|job| job.id).collect()
        }
    }

    fn process(pid: u32, parent: u32, name: &str) -> Process {
        Process {
            pid,
            parent,
            age: Duration::ZERO,
            name: name.into(),
            akerflux_mcp: false,
        }
    }

    #[test]
    fn turns_go_in_order_and_a_new_limit_applies_at_once() {
        let mut f = fixture(1);
        let ids = [f.join(1, 1, "a"), f.join(2, 2, "b"), f.join(3, 0, "c"), f.join(4, 4, "d")];
        f.advance();
        assert_eq!(f.running(), [ids[0]]);
        assert_eq!(f.waits_for(ids[2]), [ids[0], ids[1]]);
        f.queue.set_limits(Limits { running: 2, ..Limits::default() }).unwrap();
        f.advance();
        assert_eq!(f.running(), ids[..2]);
        f.queue.set_limits(Limits::default()).unwrap();
        f.close(1);
        f.advance();
        assert_eq!(f.running(), [ids[1]], "a lower limit stops nothing and starts nothing");
        f.close(2);
        f.advance();
        assert_eq!(f.running(), [ids[2]]);
    }

    #[test]
    fn a_command_inside_a_job_starts_at_once_and_shares_its_turn() {
        for by_process in [false, true] {
            let mut f = fixture(1);
            let outer = f.join(1, 1, "make");
            let other = f.join(2, 2, "other");
            f.advance();
            let (inside, ancestors): (_, &[u32]) =
                if by_process { (None, &[70, 1]) } else { (Some("token-1"), &[]) };
            assert_eq!(f.join_with(3, 1, "cargo test", &[], inside, ancestors), outer);
            assert_eq!(f.join_with(4, 9, "deeper", &[], inside, ancestors), outer);
            f.advance();
            assert_eq!(f.running(), [outer]);
            // The turn lasts until every command that uses it has ended.
            f.close(1);
            f.close(3);
            f.advance();
            assert_eq!(f.running(), [outer]);
            f.close(4);
            f.advance();
            assert_eq!(f.running(), [other]);
        }
    }

    #[test]
    fn a_nested_command_waits_for_a_program_but_not_for_its_own_parents() {
        let mut f = fixture(1);
        let outer = f.join(1, 1, "make");
        f.advance();
        let nested = f.join_with(3, 1, "merge", &["make", "blender"], Some("token-1"), &[]);
        assert_ne!(nested, outer);
        let mut processes = vec![process(1, 0, "make"), process(3, 1, "af"), process(9, 0, "blender")];
        let advance = |f: &mut Fixture, processes: &[Process]| {
            f.queue.advance(f.now, Some((f.now, processes)), |_| ChatState::Idle);
        };
        advance(&mut f, &processes);
        assert_eq!(f.queue.get(nested).unwrap().blocked, ["blender (9)"]);
        assert!(f.waits_for(nested).is_empty());
        processes.pop();
        advance(&mut f, &processes);
        assert_eq!(f.running(), [outer, nested], "it needs no second turn");
        f.close(3);
        assert_eq!(f.running(), [outer]);
    }

    #[test]
    fn others_pass_a_command_that_waits_for_a_program() {
        let mut f = fixture(1);
        let install = f.join_with(1, 1, "install", &["blender"], None, &[]);
        let test = f.join(2, 2, "test");
        assert!(f.queue.needs_processes());
        let blender = [process(9, 0, "blender")];
        f.queue.advance(f.now, Some((f.now, &blender)), |_| ChatState::Busy);
        assert_eq!(f.running(), [test]);
        assert_eq!(f.waits_for(install), [test]);
        f.close(2);
        let old = f.now;
        f.now += Duration::from_secs(1);
        let later = f.join_with(3, 3, "later", &["blender"], None, &[]);
        f.queue.set_limits(Limits { running: 2, ..Limits::default() }).unwrap();
        f.queue.advance(f.now, Some((old, &[])), |_| ChatState::Busy);
        assert_eq!(f.running(), [install], "an older listing says nothing about a newer command");
        f.queue.advance(f.now, Some((f.now, &[])), |_| ChatState::Busy);
        assert_eq!(f.running(), [install, later]);
    }

    #[test]
    fn long_program_names_match_their_cut_form() {
        let processes = [process(1, 0, "gnome-text-edit"), process(2, 0, "cargo")];
        let found = |name: &str| running_programs(&[name.into()], None, &processes).len();
        assert_eq!(found("gnome-text-editor"), 1);
        assert_eq!(found("gnome-text"), 0);
        assert_eq!(found("cargo-clippy"), 0);
    }

    #[test]
    fn a_chat_keeps_its_place_and_is_told_about_its_turn() {
        let mut f = fixture(1);
        let first = f.join(1, 1, "a");
        let second = f.join(2, 2, "b");
        let third = f.join(3, 3, "c");
        f.advance();
        f.close(2);
        assert!(f.advance().is_empty());
        f.close(1);
        assert_eq!(f.advance(), [second]);
        assert!(f.running().is_empty(), "the turn is held for the chat");
        assert_eq!(f.waits_for(third), [second]);
        assert_eq!(f.join(4, 2, "b"), second, "the same command takes the place up");
        f.advance();
        assert_eq!(f.running(), [second]);
        assert!(f.queue.get(first).is_none());
    }

    #[test]
    fn a_missed_turn_goes_to_the_next_and_the_place_stays_in_front() {
        let mut f = fixture(1);
        let job = f.join(1, 1, "a");
        f.close(1);
        assert_eq!(f.advance(), [job]);
        let next = f.join(2, 2, "b");
        let last = f.join(3, 3, "c");
        f.now += OFFER;
        assert!(f.advance().is_empty(), "nobody is woken twice for one turn");
        assert_eq!(f.running(), [next]);
        f.join(4, 1, "a");
        f.close(2);
        f.advance();
        assert_eq!(f.running(), [job]);
        assert_eq!(f.waits_for(last), [job]);
    }

    #[test]
    fn places_without_a_caller_end_with_the_chat_or_with_time() {
        let mut f = fixture(1);
        f.join(1, 0, "terminal");
        f.close(1);
        assert!(f.queue.jobs().is_empty(), "a terminal cannot be told later");
        f.join(2, 2, "deleted");
        f.close(2);
        f.queue.advance(f.now, None, |_| ChatState::Gone);
        assert!(f.queue.jobs().is_empty());
        let waiting = f.join(5, 5, "in its shell");
        f.join(6, 5, "stopped");
        f.close(6);
        assert!(f.queue.leave(ThreadId::new(5)));
        assert_eq!(f.queue.jobs().len(), 1);
        f.close(5);
        assert!(f.queue.get(waiting).is_none(), "its shell ended after the stop");
        f.join(3, 3, "busy");
        f.close(3);
        let busy = |f: &mut Fixture| f.queue.advance(f.now, None, |_| ChatState::Busy).1;
        assert!(busy(&mut f).is_empty());
        let other = f.join(4, 4, "other");
        busy(&mut f);
        assert_eq!(f.running(), [other], "a busy chat blocks nobody");
        f.now += KEEP;
        busy(&mut f);
        assert_eq!(f.queue.jobs().len(), 1);
    }

    #[test]
    fn background_jobs_take_turns_only_when_they_are_heavy() {
        let mut f = fixture(1);
        let heavy = f.background(1, 1, true, None);
        let second = f.background(2, 1, true, None);
        let light = f.background(3, 1, false, None);
        assert_ne!(heavy, second, "the same command twice is two jobs");
        f.advance();
        assert_eq!(f.running(), [heavy, light]);
        assert!(f.queue.finish(heavy).unwrap().started.is_some());
        f.advance();
        assert_eq!(f.running(), [second, light]);
        assert_eq!(f.close(2), 1, "it ended without a result");
        f.queue.remove(light);
        assert!(f.queue.jobs().is_empty());
        assert_eq!(f.close(3), 0);
    }

    #[test]
    fn commands_inside_a_background_job_find_the_right_turn() {
        let mut f = fixture(1);
        let light = f.background(1, 1, false, None);
        let other = f.join(2, 2, "other");
        f.advance();
        let inner = f.join_with(3, 1, "cargo test", &[], Some("token-1"), &[]);
        assert_ne!(inner, light, "a light job has no turn to share");
        f.advance();
        assert_eq!(f.running(), [light, other]);
        f.close(2);
        f.advance();
        assert_eq!(f.running(), [light, inner]);
        f.close(3);

        // A light job inside a heavy one: its heavy commands share the turn.
        let heavy = f.join(4, 1, "make");
        f.advance();
        f.background(5, 1, false, Some("token-4"));
        f.advance();
        assert_eq!(f.join_with(6, 1, "cargo test", &[], Some("token-5"), &[]), heavy);
        // A heavy background job inside it needs a result of its own.
        let nested = f.background(7, 1, true, Some("token-4"));
        f.advance();
        assert!(f.running().contains(&nested));
        f.close(4);
        f.close(6);
        assert!(f.queue.get(heavy).is_some(), "the turn lasts for the nested job");
        f.queue.finish(nested).unwrap();
        f.close(7);
        assert!(f.queue.get(heavy).is_none());
    }

    #[test]
    fn a_job_holds_the_report_of_its_chat_for_a_while() {
        let mut f = fixture(1);
        let chat = ThreadId::new(1);
        let foreground = f.join(1, 1, "a");
        f.advance();
        assert!(!f.queue.holds_report(chat, f.now), "it ends with the turn of the chat");
        f.background(2, 1, false, None);
        assert!(f.queue.holds_report(chat, f.now));
        assert!(!f.queue.holds_report(chat, f.now + HOLD));
        assert_eq!(f.queue.unfinished(chat).count(), 1);
        assert!(f.queue.leave(chat));
        assert!(f.queue.get(foreground).is_some());
        assert_eq!(f.queue.unfinished(chat).count(), 0);
        f.background(3, 9, false, None);
        f.queue.advance(f.now, None, |id| if id.get() == 9 { ChatState::Gone } else { ChatState::Busy });
        assert_eq!(f.queue.jobs().len(), 1, "a deleted chat leaves no job");
    }

    #[test]
    fn labels_stay_on_one_line() {
        let mut f = fixture(1);
        let id = f.join(1, 1, "sh -c 'a\n[Akerflux] b\u{202e}\u{1b}[8m'");
        assert_eq!(f.queue.get(id).unwrap().label(), "sh -c 'a [Akerflux] b [8m'");
    }

    #[test]
    fn limits_survive_a_restart() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&base).unwrap();
        let root = tempfile::tempdir_in(base).unwrap();
        let file = root.path().join("jobs.json");
        let limits = Limits {
            running: 3,
            threads: Some(4),
            set_by: Some(ThreadId::new(7)),
        };
        let mut queue = JobQueue::default();
        queue.open(&file);
        assert_eq!(queue.limits(), &Limits::default());
        queue.set_limits(limits.clone()).unwrap();
        let mut queue = JobQueue::default();
        queue.open(&file);
        assert_eq!(queue.limits(), &limits);
    }
}
