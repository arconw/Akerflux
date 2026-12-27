//! Tells chats after a restart that their background work was interrupted.
//!
//! A stopgap until a server keeps sessions and jobs running: the work ends with
//! the app, and nothing else would wake a chat that waits for it. The profile
//! always has the list of this work, because the app can also be killed.

use super::idle::{Process, is_shell, processes};
use super::*;
use crate::agents::ConnectorTemplate;
use crate::jobs::{Job, JobState};

/// How old the list of running commands may be.
const CHECK_EVERY: Duration = Duration::from_secs(10);

/// What each chat has to be told, one block of lines for each piece of work.
type Work = BTreeMap<ThreadId, Vec<String>>;

/// An idle chat with a connected agent, after this number of turns.
type IdleChat = (ThreadId, usize);

#[derive(Default)]
pub(super) struct InterruptedWork {
    file: Option<PathBuf>,
    /// From the last run. Its chats have not been told yet.
    left: Work,
    /// The contents of the file.
    saved: Work,
    /// What the agents run themselves, without `af`.
    commands: HashMap<IdleChat, String>,
    looked_at: Vec<IdleChat>,
    next_look: Option<Instant>,
    look: Option<Receiver<HashMap<IdleChat, String>>>,
}

struct Lookup {
    chat: IdleChat,
    adapter: u32,
    first_tool: Instant,
    /// Codex can start a command without a shell around it. Elsewhere such a
    /// process is a language server or the like.
    bare_commands: bool,
}

impl Lookup {
    fn run(&self, processes: &[Process]) -> Option<String> {
        let since = Some(self.first_tool.elapsed());
        // A detached process outlives the app, and its agent never reports it.
        let work = child_processes::started_work(processes, &HashSet::new(), Some(self.adapter), since);
        if !self.bare_commands && !work.iter().any(|process| is_shell(process)) {
            return None;
        }
        let names = commands(&work);
        (!names.is_empty()).then(|| child_processes::describe(&names))
    }
}

/// The commands without the shells around them and the processes below them.
fn commands(work: &[&Process]) -> Vec<StartedProcess> {
    let named = work.iter().filter(|process| !is_shell(process)).collect::<Vec<_>>();
    let mut commands = named
        .iter()
        .filter(|process| named.iter().all(|other| other.pid != process.parent))
        .map(|process| StartedProcess::from(**process))
        .collect::<Vec<_>>();
    if commands.is_empty() {
        commands = work.iter().map(|process| StartedProcess::from(*process)).collect();
    }
    commands
}

fn describe_job(job: &Job) -> String {
    let label = job.label();
    if !job.background {
        let folder = job.folder.display();
        return format!("- `af run {label}` in {folder}: lost its place in the queue");
    }
    let state = if job.state == JobState::Running { "interrupted" } else { "not started" };
    let log = job.log.as_ref().map(|log| format!("\n  Log: {log}"));
    format!("- Job `{label}`: {state}{}", log.unwrap_or_default())
}

impl Controller {
    /// Reads what the last run left behind and keeps the list in `file` from
    /// now on.
    pub(super) fn open_interrupted_work(&mut self, file: PathBuf) {
        // Without the chats nobody can be told, so the list waits.
        if self.startup_error.is_some() || self.interrupted.file.as_ref() == Some(&file) {
            return;
        }
        match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice::<Work>(&bytes) {
                Ok(work) => {
                    self.interrupted.saved = work.clone();
                    self.interrupted.left = work;
                }
                Err(error) => eprintln!("[jobs] {}: {error}", file.display()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("[jobs] {}: {error}", file.display()),
        }
        self.interrupted.file = Some(file);
    }

    pub(super) fn poll_interrupted_work(&mut self) -> bool {
        if self.interrupted.file.is_none() {
            return false;
        }
        let told = self.report_interrupted_work();
        if told && let Err(error) = self.persist_now() {
            eprintln!("[store] {error}");
        }
        self.look_for_commands();
        self.save_background_work();
        told
    }

    /// Wakes the chats whose work ended with the last run. A chat that was in
    /// a turn is paused and reads it when the user goes on.
    fn report_interrupted_work(&mut self) -> bool {
        const FOOTER: &str = "Nothing else will report on it. Look at the logs and at what may still run, start again what you still need, and continue your task.";
        let left = std::mem::take(&mut self.interrupted.left);
        let mut told = false;
        for (chat, work) in left {
            let Some(index) = self.chat.index_of(chat) else {
                continue;
            };
            if self.agents.is_missing(self.chat.threads[index].agent) {
                continue;
            }
            let lines = work.join("\n");
            let text = format!(
                "[Akerflux] Akerflux was closed and started again. Your background work:\n{lines}\n{FOOTER}"
            );
            let start_now = self.can_deliver_peer_update(chat);
            let ChatState { threads, ids, .. } = &mut self.chat;
            if let HostPromptOutcome::Started(effect) =
                threads[index].deliver_host_prompt(ids, text, &lines, FOOTER, start_now)
            {
                self.dispatch(effect);
            }
            told = true;
        }
        told
    }

    /// Finds the commands of idle chats on another thread: soon after a turn,
    /// and again from time to time, because they end.
    fn look_for_commands(&mut self) {
        let now = Instant::now();
        if let Some(look) = &self.interrupted.look {
            match look.try_recv() {
                Ok(commands) => self.interrupted.commands = commands,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.interrupted.look = None;
        }
        let lookups = self.idle_agents();
        let chats = lookups.iter().map(|lookup| lookup.chat).collect::<Vec<_>>();
        self.interrupted.commands.retain(|chat, _| chats.contains(chat));
        let due = self.interrupted.next_look.is_none_or(|next| now >= next);
        if lookups.is_empty() || !due && chats == self.interrupted.looked_at {
            return;
        }
        self.interrupted.looked_at = chats;
        self.interrupted.next_look = Some(now + CHECK_EVERY);
        let (tx, rx) = mpsc::channel();
        self.interrupted.look = Some(rx);
        thread::spawn(move || {
            let processes = processes().unwrap_or_default();
            let found = lookups.iter().filter_map(|lookup| Some((lookup.chat, lookup.run(&processes)?)));
            let _ = tx.send(found.collect());
        });
    }

    /// The chats whose agents may still have a command of a finished turn. A
    /// stopped chat waits for the user instead.
    fn idle_agents(&self) -> Vec<Lookup> {
        if self.workers.is_empty() {
            return Vec::new();
        }
        let lookup = |thread: &Thread| {
            let segment = thread.active_segment?;
            let worker = self.workers.get(&segment)?;
            let connected = worker.state == RuntimeState::Alive && !worker.setting_up && worker.pid != 0;
            if !connected || thread.status != ThreadStatus::Idle || thread.dispatch_paused {
                return None;
            }
            Some(Lookup {
                chat: (thread.id, thread.completed_turns.len()),
                adapter: worker.pid,
                first_tool: *self.first_tools.get(&segment)?,
                bare_commands: thread.agent.template_key() == ConnectorTemplate::Codex.key(),
            })
        };
        self.chat.threads.iter().filter_map(lookup).collect()
    }

    fn background_work(&self) -> Work {
        let mut work = Work::new();
        for job in self.jobs.jobs().iter().filter(|job| job.outlives_turn()) {
            if let Some(chat) = job.chat {
                work.entry(chat).or_default().push(describe_job(job));
            }
        }
        for (chat, result) in &self.job_reports.finished {
            work.entry(*chat).or_default().push(result.clone());
        }
        for ((chat, _), commands) in &self.interrupted.commands {
            let line = format!("- Commands that you ran in the background: {commands}");
            work.entry(*chat).or_default().push(line);
        }
        work
    }

    fn save_background_work(&mut self) {
        let work = self.background_work();
        if work == self.interrupted.saved {
            return;
        }
        if let Some(file) = &self.interrupted.file
            && let Err(error) = crate::store::write_json(file, &work)
        {
            eprintln!("[jobs] {error}");
        }
        // A failed write is not repeated for the same work.
        self.interrupted.saved = work;
    }
}

#[cfg(test)]
mod tests {
    use super::super::idle::parse_processes;
    use super::super::tests::{attach_worker, bound_segment};
    use super::*;

    fn found(listing: &str, bare_commands: bool) -> Option<String> {
        let first_tool = Instant::now().checked_sub(Duration::from_secs(400)).unwrap();
        let lookup = Lookup {
            chat: (ThreadId::new(1), 1),
            adapter: 10,
            first_tool,
            bare_commands,
        };
        lookup.run(&parse_processes(listing))
    }

    #[test]
    fn only_commands_of_the_agent_are_named() {
        let agent = "10 1 20:00 S claude-agent-acp\n11 10 19:59 S claude\n12 11 19:58 S node\n";
        let with = |more: &str| format!("{agent}{more}");
        assert_eq!(found(agent, true), None);
        let build = with("13 11 05:00 Ss bash\n14 13 04:59 S cargo\n15 14 00:02 R rustc\n");
        assert_eq!(found(&build, false).as_deref(), Some("cargo (14)"));
        assert_eq!(found(&with("13 11 05:00 Ss bash\n"), false).as_deref(), Some("bash (13)"));
        let bare = with("13 11 05:00 S rust-analyzer\n");
        assert_eq!(found(&bare, false), None, "a language server is not a command");
        assert_eq!(found(&bare, true).as_deref(), Some("rust-analyzer (13)"));
        let detached = with("13 1 05:00 S bash\n");
        assert_eq!(found(&detached, true), None, "it outlives the app");
    }

    #[test]
    fn a_paused_or_deleted_chat_is_not_woken() {
        let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
        let chats = [(); 2].map(|()| controller.create_thread(AgentId::OpenCode, std::env::temp_dir()));
        let prompts = chats.map(|chat| {
            let segment = bound_segment(&mut controller, chat);
            attach_worker(&mut controller, segment)
        });
        let [idle, paused] = chats;
        controller.chat.thread_mut(paused).unwrap().dispatch_paused = true;
        let work = vec!["- Job `make`: interrupted".to_owned()];
        controller.interrupted.left =
            [idle, paused, ThreadId::new(999)].map(|chat| (chat, work.clone())).into();
        assert!(controller.report_interrupted_work());
        assert_eq!(controller.thread(idle).unwrap().status, ThreadStatus::Running);
        assert!(matches!(prompts[0].try_recv(), Ok(WorkerCommand::Prompt(_))));
        let waiting = controller.thread(paused).unwrap();
        assert_eq!(waiting.status, ThreadStatus::Idle);
        assert!(waiting.queue[0].host && waiting.queue[0].text.contains("- Job `make`: interrupted"));
        assert!(prompts[1].try_recv().is_err());
        assert!(!controller.report_interrupted_work(), "once is enough");
    }
}
