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
    /// Started by a running job, so it uses that job's turn.
    pub nested: bool,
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
    /// The command as one short line that cannot imitate other output.
    pub fn label(&self) -> String {
        let mut label = self
            .command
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

    fn holds_turn(&self) -> bool {
        !self.nested && self.state != JobState::Waiting
    }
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
        // A command inside a running job must not wait for that job's own end.
        let outer = self.jobs.iter_mut().find(|job| {
            job.state == JobState::Running
                && (request.inside == Some(job.token.as_str())
                    || job.process.is_some_and(|id| request.ancestors.contains(&id)))
        });
        let nested = outer.is_some();
        if let Some(outer) = outer {
            outer.clients.push(request.client);
            if request.unless_running.is_empty() {
                return Ok(outer.id);
            }
        } else if let Some(job) = self.jobs.iter_mut().find(|job| {
            job.chat.is_some()
                && job.chat == request.chat
                && job.clients.is_empty()
                && job.command == request.command
                && job.folder == request.folder
        }) {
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
            nested,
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

    /// Gives up the place of a command that has not started.
    pub fn remove(&mut self, id: u64) {
        self.jobs.retain(|job| job.id != id || job.state == JobState::Running);
    }

    /// Gives up the places that a stopped chat kept. The commands in its shell
    /// may take a moment to end.
    pub fn leave(&mut self, chat: ThreadId) -> bool {
        let before = self.jobs.len();
        self.jobs.retain_mut(|job| {
            let own = job.chat == Some(chat);
            job.stopped |= own;
            !own || !job.clients.is_empty()
        });
        self.jobs.len() != before
    }

    /// Drops closed connections. The turn of a job ends with its last one. A
    /// chat that still waits keeps its place.
    pub fn retain_clients(&mut self, open: impl Fn(u64) -> bool, now: Instant) -> bool {
        let before = self.jobs.len();
        let mut left = false;
        self.jobs.retain_mut(|job| {
            if job.clients.is_empty() {
                return true;
            }
            job.clients.retain(|client| open(*client));
            if !job.clients.is_empty() {
                return true;
            }
            left = true;
            job.left = Some(now);
            job.process = None;
            job.state != JobState::Running
                && job.chat.is_some()
                && !job.nested
                && !job.stopped
        });
        left || self.jobs.len() != before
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
            let Some(left) = job.left else {
                return true;
            };
            now.saturating_duration_since(left) < KEEP
                && job.chat.is_some_and(|id| chat(id) != ChatState::Gone)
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
            if !job.nested && free == 0 {
                continue;
            }
            if !job.clients.is_empty() {
                job.state = JobState::Running;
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
            free = free.saturating_sub(usize::from(!job.nested));
        }
        (changed, offers)
    }

    /// The jobs that have to end or start before `job` can start.
    pub fn waits_for(&self, job: &Job) -> Vec<&Job> {
        let holders = self.jobs.iter().filter(|other| other.holds_turn()).count();
        if job.state != JobState::Waiting || job.nested || holders < self.limits.running as usize {
            return Vec::new();
        }
        self.jobs
            .iter()
            .filter(|other| {
                other.holds_turn()
                    || (other.id < job.id && !other.nested && other.blocked.is_empty())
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
            let request = Request {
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

        fn close(&mut self, client: u64) {
            self.queue.retain_clients(|open| open != client, self.now);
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
