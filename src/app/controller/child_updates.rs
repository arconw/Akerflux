//! Decides when a parent hears about a finished child turn, and adds what
//! Akerflux found out itself.
//!
//! A turn that ran tools and wrote no reply has nothing to tell while the child
//! still has processes running: it goes on when they end. Its update is held
//! until then, but never longer than [`HOLD_LIMIT`], because a process such as
//! a development server may not end at all.
//!
//! An unfinished background job holds any update of a completed turn, because
//! its result wakes the child. The job itself limits how long. A question of
//! the child does not wait for it.

use super::child_git::GitLookup;
use super::child_processes::{WorkLookup, describe};
use super::idle::{Process, is_shell};
use super::updates::SubagentOutcome;
use super::*;
use crate::domain::TurnId;

/// The longest time a parent does not hear about a silent turn.
const HOLD_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How long an idle child may take to go on by itself after its processes
/// ended, or after a pause in work that it started without a prompt.
const SETTLE: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// An update does not wait longer for a slow look at the machine.
const LOOKUP_LIMIT: Duration = Duration::from_secs(10);

/// How long a running child may be silent before its parent is told.
const STALLED: Duration = Duration::from_secs(15 * 60);
/// A command, such as a test suite, may be silent for longer.
const STALLED_IN_COMMAND: Duration = Duration::from_secs(45 * 60);
const STALL_CHECK: Duration = Duration::from_secs(30);

/// A finished child turn, as the update to the parent describes it.
#[derive(Clone, Debug)]
pub(super) struct ChildTurn {
    pub child: ThreadId,
    pub turn: TurnId,
    pub outcome: SubagentOutcome,
    pub reason: Option<String>,
    pub issuer: Option<ThreadId>,
    pub user_started: bool,
}

struct Lookup {
    id: u64,
    started: Instant,
}

struct Pending {
    finished: ChildTurn,
    /// The child is not finished: the turn left only tool calls, so there is
    /// nothing to read yet, or a job will wake the child.
    unfinished: bool,
    lookup: Option<Lookup>,
    /// When the parent should first have heard of the child.
    since: Instant,
    /// The first turn that the parent has not heard about.
    from: TurnId,
    /// What changed in Git until the turn ended.
    git: String,
    held: bool,
    read: bool,
    next_check: Instant,
    quiet_since: Option<Instant>,
    work: Vec<Process>,
    /// `work` is not older than the last job of the child.
    checked: bool,
    worked: bool,
}

struct Found {
    id: u64,
    work: Vec<Process>,
    /// `None` when only the processes were looked at.
    git: Option<String>,
}

pub(super) struct ChildUpdates {
    pending: Vec<Pending>,
    /// Processes that outlasted a held update. They hold no other one.
    outlasted: HashMap<ThreadId, HashSet<u32>>,
    /// The last sign of life that a notice about a silent child was for.
    stalled: HashMap<ThreadId, Instant>,
    next_stall_check: Instant,
    next: u64,
    tx: Sender<Found>,
    rx: Receiver<Found>,
    limit: Duration,
    settle: Duration,
    check_every: Duration,
}

impl Default for ChildUpdates {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            pending: Vec::new(),
            outlasted: HashMap::new(),
            stalled: HashMap::new(),
            next_stall_check: Instant::now(),
            next: 0,
            tx,
            rx,
            limit: HOLD_LIMIT,
            settle: SETTLE,
            check_every: CHECK_EVERY,
        }
    }
}

impl ChildUpdates {
    pub(super) fn forget(&mut self, child: ThreadId) {
        self.pending.retain(|pending| pending.finished.child != child);
        self.outlasted.remove(&child);
        self.stalled.remove(&child);
    }

    /// Looks at the machine on another thread, because the caller is the UI.
    fn look(&mut self, work: Option<WorkLookup>, git: Option<GitLookup>, unfinished: bool, goes_on: bool) -> Lookup {
        self.next += 1;
        let id = self.next;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let work = work.map(|lookup| lookup.run()).unwrap_or_default();
            // The turn after a held one reports the commits of both.
            let told = !unfinished || work.is_empty() && !goes_on;
            let git = git.map(|lookup| lookup.run(told));
            let _ = tx.send(Found { id, work, git });
        });
        Lookup {
            id,
            started: Instant::now(),
        }
    }
}

/// Names what still runs. A shell only says something when it is alone.
fn running_line(work: &[Process]) -> String {
    let mut named = work.iter().filter(|process| !is_shell(process)).collect::<Vec<_>>();
    if named.is_empty() {
        named = work.iter().collect();
    }
    let named = named.into_iter().map(StartedProcess::from).collect::<Vec<_>>();
    if named.is_empty() {
        return String::new();
    }
    format!("\n  Still running in the background: {}.", describe(&named))
}

impl Controller {
    /// Whether the chat goes on after its turn: a job will wake it, or its
    /// parent waits until its background work ends.
    pub(crate) fn waits_for_background_work(&self, child: ThreadId) -> bool {
        let asks = self.chat.thread(child).is_some_and(|child| child.open_question().is_some());
        !asks && self.will_report_again(child, Instant::now())
            || self
                .child_updates
                .pending
                .iter()
                .any(|pending| pending.finished.child == child && pending.unfinished)
    }

    /// Notes the repository of a child whose turn begins.
    pub(super) fn note_turn_start(&mut self, child: ThreadId, turn: TurnId) {
        if let Some(thread) = self.chat.thread(child).filter(|thread| thread.subagent.is_some()) {
            self.child_git.begin(thread, turn);
            let segment = thread.active_segment;
            if let Some(worker) = segment.and_then(|segment| self.workers.get_mut(&segment)) {
                worker.last_active = Instant::now();
            }
        }
    }

    /// Tells the parent about a finished turn, at once or when there is
    /// something to tell.
    pub(super) fn report_child_turn(&mut self, finished: ChildTurn) {
        let child = finished.child;
        let Some(thread) = self.chat.thread(child) else {
            return;
        };
        let completed = finished.outcome == SubagentOutcome::Completed;
        let silent = completed && thread.only_used_tools(finished.turn);
        let by_itself = silent && thread.began_by_itself(finished.turn);
        let mut since = Instant::now();
        let mut from = finished.turn;
        let asks = thread.open_question().is_some();
        let has_job = completed && !asks && self.will_report_again(child, since);
        let unfinished = silent || has_job;
        // This turn has the newer news. An unfinished one keeps the parent
        // waiting.
        self.child_updates.pending.retain(|pending| {
            let replaced = pending.finished.child == child && pending.unfinished;
            if replaced {
                from = from.min(pending.from);
                if unfinished {
                    since = since.min(pending.since);
                }
            }
            !replaced
        });
        let work = self
            .work_lookup(child)
            .filter(|lookup| completed && lookup.first_tool.is_some());
        let git = self
            .chat
            .thread(child)
            .and_then(|thread| self.child_git.lookup(thread, from, finished.turn));
        if work.is_none() && git.is_none() && !by_itself && !has_job {
            self.deliver_turn_update(&finished, "", "");
            return;
        }
        let lookup = self.child_updates.look(work, git, unfinished, by_itself || has_job);
        self.child_updates.pending.push(Pending {
            finished,
            unfinished,
            lookup: Some(lookup),
            since,
            from,
            git: String::new(),
            held: has_job,
            read: false,
            next_check: Instant::now(),
            quiet_since: None,
            work: Vec::new(),
            checked: false,
            worked: has_job,
        });
    }

    /// Drops an update that the parent asked for no longer: it stopped the
    /// child itself.
    pub(super) fn drop_held_update(&mut self, child: ThreadId, issuer: Option<ThreadId>) {
        let parent = self
            .chat
            .thread(child)
            .and_then(|thread| thread.subagent.as_ref())
            .map(|subagent| subagent.parent);
        if parent.is_some() && parent == issuer {
            self.child_updates
                .pending
                .retain(|pending| pending.finished.child != child || !pending.unfinished);
        }
    }

    /// Drops an update that is still being prepared when the parent has just
    /// read the child or its reply. A held one is about what comes next.
    pub(super) fn drop_read_update(&mut self, child: ThreadId, message: Option<crate::domain::MessageId>) {
        let Some(thread) = self.chat.thread(child) else {
            return;
        };
        self.child_updates.pending.retain_mut(|pending| {
            let reply = thread.final_reply(pending.finished.turn).map(|reply| reply.id);
            if pending.finished.child != child || message.is_some() && message != reply {
                return true;
            }
            pending.read = true;
            pending.unfinished
        });
    }

    pub(super) fn drop_acknowledged_job_updates(&mut self, child: ThreadId) {
        self.child_updates.pending.retain(|pending| {
            pending.finished.child != child || !pending.read
        });
    }

    /// Tells parents about running children that have been silent for long.
    /// It only looks at the clock and never stops a child.
    fn report_stalled_children(&mut self, now: Instant) -> bool {
        if now < self.child_updates.next_stall_check {
            return false;
        }
        self.child_updates.next_stall_check = now + STALL_CHECK;
        let mut stalled = Vec::new();
        for thread in &self.chat.threads {
            let worker = thread.active_segment.and_then(|segment| self.workers.get(&segment));
            let (Some(_), Some(worker), ThreadStatus::Running) =
                (&thread.subagent, worker, thread.status)
            else {
                continue;
            };
            if self.has_pending_adapter_permission(thread.id) {
                continue;
            }
            let silence = now.saturating_duration_since(worker.last_active);
            if silence < STALLED
                || self.child_updates.stalled.get(&thread.id) == Some(&worker.last_active)
            {
                continue;
            }
            let in_command = thread.runs_a_tool();
            if !in_command || silence >= STALLED_IN_COMMAND {
                stalled.push((thread.id, worker.last_active, silence.as_secs() / 60, in_command));
            }
        }
        let mut changed = false;
        for (child, last_active, minutes, in_command) in stalled {
            self.child_updates.stalled.insert(child, last_active);
            changed |= self.notify_parent_stalled(child, minutes, in_command);
        }
        changed
    }

    pub(super) fn poll_child_updates(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = self.report_stalled_children(now);
        while let Ok(found) = self.child_updates.rx.try_recv() {
            let position = self.child_updates.pending.iter().position(|pending| {
                pending.lookup.as_ref().is_some_and(|lookup| lookup.id == found.id)
            });
            if let Some(index) = position {
                changed |= self.apply_child_work(index, found, now);
            }
        }
        let mut index = 0;
        while index < self.child_updates.pending.len() {
            let pending = &self.child_updates.pending[index];
            let child = pending.finished.child;
            let Some(thread) = self.chat.thread(child) else {
                self.child_updates.pending.remove(index);
                continue;
            };
            let slow = pending
                .lookup
                .as_ref()
                .is_some_and(|lookup| now.saturating_duration_since(lookup.started) >= LOOKUP_LIMIT);
            if slow && !pending.held {
                let pending = self.child_updates.pending.remove(index);
                self.deliver_turn_update(&pending.finished, "", "");
                changed = true;
                continue;
            }
            // The end of a running turn brings its own update, also of the turn
            // that a job starts.
            let idle =
                thread.status == ThreadStatus::Idle && !self.will_report_again(child, now);
            if !pending.held || !idle {
                if !idle {
                    let pending = &mut self.child_updates.pending[index];
                    pending.quiet_since = None;
                    pending.checked = false;
                }
                index += 1;
                continue;
            }
            let waited_for = now.saturating_duration_since(pending.since);
            let waited = waited_for >= self.child_updates.limit && (pending.checked || slow);
            let settled = pending.quiet_since.is_some_and(|quiet| {
                now.saturating_duration_since(quiet) >= self.child_updates.settle
            });
            if waited || settled {
                let pending = self.child_updates.pending.remove(index);
                let jobs = self.jobs_line(child);
                let facts = if !jobs.is_empty() || !settled && !pending.work.is_empty() {
                    let pids = pending.work.iter().map(|process| process.pid);
                    self.child_updates.outlasted.entry(child).or_default().extend(pids);
                    let running = if jobs.is_empty() { running_line(&pending.work) } else { jobs };
                    let minutes = waited_for.as_secs() / 60;
                    format!("{running} This update waited {minutes} minutes for it.")
                } else if pending.worked {
                    "\n  Its background work has ended, and it did not go on by itself.".to_owned()
                } else {
                    String::new()
                };
                self.deliver_turn_update(&pending.finished, &facts, &pending.git);
                changed = true;
                continue;
            }
            if pending.lookup.is_none() && now >= pending.next_check {
                let work = self.work_lookup(child);
                let lookup = self.child_updates.look(work, None, true, false);
                self.child_updates.pending[index].lookup = Some(lookup);
            }
            index += 1;
        }
        changed
    }

    /// Takes in what a child still runs. Returns whether its parent was told.
    fn apply_child_work(&mut self, index: usize, found: Found, now: Instant) -> bool {
        let work = found.work;
        let check_every = self.child_updates.check_every;
        let pending = &mut self.child_updates.pending[index];
        let child = pending.finished.child;
        pending.lookup = None;
        if let Some(git) = found.git {
            pending.git = git;
        }
        pending.next_check = now + check_every;
        pending.checked = true;
        let outlasted = self.child_updates.outlasted.get(&child);
        let waits = work
            .iter()
            .any(|process| outlasted.is_none_or(|known| !known.contains(&process.pid)));
        let by_itself = self
            .chat
            .thread(child)
            .is_some_and(|thread| thread.began_by_itself(pending.finished.turn));
        if pending.held || pending.unfinished && (waits || by_itself) {
            pending.held = true;
            pending.worked |= waits;
            if waits {
                pending.quiet_since = None;
            } else {
                pending.quiet_since.get_or_insert(now);
            }
            pending.work = work;
            return false;
        }
        let pending = self.child_updates.pending.remove(index);
        self.deliver_turn_update(&pending.finished, &running_line(&work), &pending.git);
        true
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::child_processes::CHAT_MARKER;
    use super::*;
    use crate::domain::ToolUpdate;

    struct Family {
        controller: Controller,
        parent: ThreadId,
        child: ThreadId,
    }

    impl Drop for Family {
        fn drop(&mut self) {
            for process in self.controller.started_processes(self.child) {
                let _ = std::process::Command::new("kill").arg(process.pid.to_string()).status();
            }
        }
    }

    impl Family {
        /// A paused parent, so updates stay readable in its queue, and a child
        /// that has run a tool.
        fn new() -> Self {
            let workspace = std::env::temp_dir();
            let mut controller = Controller::load(None, Arc::new(|_| Err(LaunchError::MissingCommand)));
            let parent = controller.create_thread(AgentId::OpenCode, workspace.clone());
            let child = controller.chat.create_thread("Child", workspace, AgentId::Codex);
            controller.chat.thread_mut(parent).unwrap().dispatch_paused = true;
            let ChatState { threads, ids, .. } = &mut controller.chat;
            let thread = threads.iter_mut().find(|thread| thread.id == child).unwrap();
            thread.subagent = Some(crate::domain::Subagent {
                parent,
                model: None,
                effort: None,
                stopped_by: None,
            });
            let segment = thread.prepare_segment(ids, AgentId::Codex);
            thread.activate_segment(segment);
            thread.bind_session(segment, "session");
            controller.first_tools.insert(segment, Instant::now());
            controller.child_updates.check_every = Duration::from_millis(20);
            Self { controller, parent, child }
        }

        fn start_command(&mut self, script: &str) -> std::process::Child {
            let marker = self.controller.chat_marker(self.child);
            let command = std::process::Command::new("setsid")
                .args(["sh", "-c", script])
                .env(CHAT_MARKER, marker)
                .spawn()
                .expect("spawn");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !self
                .controller
                .started_processes(self.child)
                .iter()
                .any(|process| process.name == "sleep")
            {
                assert!(Instant::now() < deadline, "the command did not start");
                thread::sleep(Duration::from_millis(10));
            }
            command
        }

        /// Adds a background job that has existed for `age`.
        fn add_job(&mut self, age: Duration) {
            let request = crate::jobs::Request {
                chat: Some(self.child),
                command: "cargo test",
                folder: &std::env::temp_dir(),
                unless_running: Vec::new(),
                background: true,
                queued: true,
                log: None,
                client: 1,
                process: None,
                inside: None,
                ancestors: &[],
            };
            let added = Instant::now().checked_sub(age).unwrap();
            self.controller.jobs_mut().join(request, "token".into(), added).expect("job");
        }

        /// Finishes a turn with one tool call and an optional reply.
        fn turn(&mut self, by_itself: bool, reply: &str) {
            let ChatState { threads, ids, .. } = &mut self.controller.chat;
            let thread = threads.iter_mut().find(|thread| thread.id == self.child).unwrap();
            let ticket = if by_itself {
                thread.start_agent_turn(ids, thread.active_segment.unwrap()).unwrap()
            } else {
                thread.send(ids, "work");
                thread.active_ticket().unwrap()
            };
            let update = ToolUpdate {
                title: Some("Run the tests".into()),
                status: None,
                text: Some("started".into()),
                raw_input: None,
                raw_output: None,
            };
            let tool = thread.apply_tool(ids, ticket, &format!("tool-{}", ticket.turn.get()), update);
            if by_itself {
                assert!(thread.adopt_agent_turn_prompt(ticket, tool.unwrap()));
            }
            thread.append_stream(ids, ticket, MessageKind::Agent, None, reply);
            thread.finish_turn(ids, ticket, TurnOutcome::Completed);
            self.controller.report_child_turn(ChildTurn {
                child: self.child,
                turn: ticket.turn,
                outcome: SubagentOutcome::Completed,
                reason: None,
                issuer: None,
                user_started: false,
            });
        }

        fn updates(&self) -> String {
            let queue = &self.controller.thread(self.parent).unwrap().queue;
            queue.iter().map(|entry| entry.text.as_str()).collect::<Vec<_>>().join("\n")
        }

        fn poll_for(&mut self, time: Duration) {
            let deadline = Instant::now() + time;
            while Instant::now() < deadline {
                self.controller.poll_child_updates();
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn next_update(&mut self) -> String {
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.updates().is_empty() {
                assert!(Instant::now() < deadline, "no update");
                self.poll_for(Duration::from_millis(10));
            }
            self.updates()
        }
    }

    #[test]
    fn a_silent_turn_waits_for_its_background_work() {
        let mut family = Family::new();
        let mut command = family.start_command("sleep 300 & wait");
        family.turn(false, "");
        family.poll_for(Duration::from_millis(400));
        assert_eq!(family.updates(), "", "nothing to tell yet");
        assert!(family.controller.waits_for_background_work(family.child));

        family.turn(true, "");
        family.poll_for(Duration::from_millis(400));
        assert_eq!(family.updates(), "", "another silent turn changes nothing");

        family.turn(true, "All tests pass");
        let text = family.next_update();
        assert_eq!(text.matches("turn completed").count(), 1, "{text}");
        assert!(text.contains("  > All tests pass"), "{text}");
        assert!(text.contains("Still running in the background: sleep ("), "{text}");
        assert!(!family.controller.waits_for_background_work(family.child));
        let _ = command.kill();
        let _ = command.wait();
    }

    #[test]
    fn a_child_that_does_not_go_on_is_reported_after_its_work_ends() {
        let mut family = Family::new();
        family.controller.child_updates.settle = Duration::from_millis(300);
        let mut command = family.start_command("sleep 1");
        family.turn(false, "");
        family.poll_for(Duration::from_millis(200));
        assert_eq!(family.updates(), "");
        command.wait().expect("the command ends");
        let text = family.next_update();
        assert!(text.contains("turn completed without a reply"), "{text}");
        assert!(text.contains("Its background work has ended"), "{text}");
    }

    #[test]
    fn a_process_that_never_ends_holds_one_update_for_a_limited_time() {
        let mut family = Family::new();
        family.controller.child_updates.limit = Duration::from_millis(300);
        let mut server = family.start_command("sleep 300 & wait");
        family.turn(false, "");
        let text = family.next_update();
        assert!(text.contains("Still running in the background: sleep ("), "{text}");

        family.controller.chat.thread_mut(family.parent).unwrap().queue.clear();
        family.controller.child_updates.limit = Duration::from_secs(600);
        family.turn(false, "");
        let text = family.next_update();
        assert!(text.contains("Still running in the background: sleep ("), "{text}");
        let _ = server.kill();
        let _ = server.wait();
    }

    #[test]
    fn without_background_work_only_a_pause_is_waited_out() {
        let mut family = Family::new();
        family.turn(false, "");
        let text = family.next_update();
        assert!(text.contains("turn completed without a reply\n"), "{text}");

        family.controller.chat.thread_mut(family.parent).unwrap().queue.clear();
        family.turn(true, "");
        family.poll_for(Duration::from_millis(300));
        assert_eq!(family.updates(), "", "the child may only be thinking");
        family.controller.child_updates.settle = Duration::ZERO;
        family.next_update();
    }

    #[test]
    fn a_job_holds_the_update_also_after_a_reply() {
        let mut family = Family::new();
        family.controller.child_updates.settle = Duration::from_millis(300);
        family.controller.child_updates.limit = Duration::ZERO;
        family.add_job(Duration::ZERO);
        family.turn(false, "The tests run now");
        family.poll_for(Duration::from_millis(400));
        assert_eq!(family.updates(), "", "the result of the job wakes the child");
        assert!(family.controller.waits_for_background_work(family.child));

        family.controller.child_updates.limit = HOLD_LIMIT;
        family.controller.stop_jobs(family.child);
        let text = family.next_update();
        assert!(text.contains("Its background work has ended"), "{text}");
        assert!(text.contains("  > The tests run now"), "{text}");
        assert!(!family.controller.waits_for_background_work(family.child));

        // A development server holds one update for a limited time.
        family.controller.chat.thread_mut(family.parent).unwrap().queue.clear();
        family.controller.child_updates.limit = Duration::ZERO;
        family.add_job(Duration::from_secs(30 * 60 - 1));
        family.turn(false, "The page is ready");
        family.poll_for(Duration::from_millis(300));
        assert_eq!(family.updates(), "");
        let text = family.next_update();
        assert!(text.contains("Still running in the background: job 2 `cargo test`."), "{text}");
    }

    #[test]
    fn acknowledging_a_finished_job_preserves_the_original_subagent_report() {
        use super::super::tests::attach_worker;

        for (reply, read_earlier, expected) in [
            ("NO_UPDATE", false, Some("The patch is ready.")),
            ("NO_UPDATE", true, None),
            ("The job found a test failure.", true, Some("The job found a test failure.")),
        ] {
            let mut family = Family::new();
            family.controller.child_updates.settle = Duration::ZERO;
            family.add_job(Duration::ZERO);
            family.turn(false, "The patch is ready.");
            family.poll_for(Duration::from_millis(100));
            assert!(family.updates().is_empty(), "the job holds the initial report");
            if read_earlier {
                family.controller.note_child_read(family.parent, family.child, None);
            }

            let segment = family.controller.thread(family.child).unwrap().active_segment.unwrap();
            let _worker = attach_worker(&mut family.controller, segment);
            family.controller.finish_job(1, "exit code 0", "done");
            assert!(family.controller.advance_jobs(None));
            let ChatState { threads, ids, .. } = &mut family.controller.chat;
            let child = threads.iter_mut().find(|thread| thread.id == family.child).unwrap();
            let ticket = child.active_ticket().expect("the job woke the child");
            child.append_stream(ids, ticket, MessageKind::Agent, None, reply);
            assert!(family.controller.finish_prompt(segment, ticket, Ok(StopReason::EndTurn)));

            if let Some(expected) = expected {
                let update = family.next_update();
                assert!(update.contains(expected), "{update}");
                assert!(!update.contains("NO_UPDATE"), "{update}");
                assert_eq!(update.matches("turn completed").count(), 1, "{update}");
            } else {
                assert!(!family.controller.waits_for_background_work(family.child));
                assert!(family.updates().is_empty());
            }
        }
    }

    #[test]
    fn a_question_does_not_wait_for_a_job() {
        let mut family = Family::new();
        family.add_job(Duration::ZERO);
        family.turn(false, "Which one?");
        let text = family.next_update();
        assert!(text.contains("waiting for a decision"), "{text}");
        assert!(!family.controller.waits_for_background_work(family.child));
    }

    #[test]
    fn reading_or_stopping_the_child_drops_its_waiting_update() {
        let mut family = Family::new();
        family.turn(false, "Done");
        family.controller.note_child_read(family.parent, family.child, None);
        family.poll_for(Duration::from_millis(300));
        assert_eq!(family.updates(), "", "the parent has read the reply");

        let mut command = family.start_command("sleep 300 & wait");
        family.turn(false, "");
        family.poll_for(Duration::from_millis(300));
        family.controller.note_child_read(family.parent, family.child, None);
        assert!(family.controller.waits_for_background_work(family.child));
        family.controller.stop_subagent(family.child, family.parent).expect("stop");
        assert!(!family.controller.waits_for_background_work(family.child));
        let _ = command.wait();
    }

    #[test]
    fn a_native_approval_notifies_the_parent_and_pauses_the_stall_clock() {
        use super::super::tests::attach_worker;
        use crate::api::approvals::{AdapterPermissionChoice, AdapterPermissionKind};

        let mut family = Family::new();
        family.controller.require_approvals();
        let child = family.child;
        let ChatState { threads, ids, .. } = &mut family.controller.chat;
        let thread = threads.iter_mut().find(|thread| thread.id == child).unwrap();
        let segment = thread.active_segment.unwrap();
        thread.send(ids, "work");
        let ticket = thread.active_ticket().unwrap();
        let generation = thread.segment(segment).unwrap().generation;
        let worker = attach_worker(&mut family.controller, segment);
        let request = || WorkerEvent {
            worker: 1,
            segment,
            generation,
            kind: WorkerEventKind::Permission {
                session: "session".into(),
                ticket: Some(ticket),
                local_id: 1,
                title: "Private command".into(),
                needs_user_input: false,
                options: vec![AdapterPermissionChoice {
                    option_id: "allow".into(),
                    name: "Allow once".into(),
                    kind: AdapterPermissionKind::AllowOnce,
                }],
            },
        };

        assert!(family.controller.apply(request()));
        assert_eq!(family.controller.thread_state(child), "waiting_for_approval");
        assert!(family.updates().contains("requested approval from the user"));
        assert!(!family.updates().contains("Private command"));
        assert!(!family.controller.apply(request()), "ignore duplicate requests");
        assert!(!family.controller.report_stalled_children(Instant::now() + STALLED_IN_COMMAND * 2));
        assert_eq!(family.updates().matches("requested approval").count(), 1);
        assert!(worker.try_recv().is_err(), "only the user can answer");

        let permission = family.controller.permission_for(child).unwrap();
        assert!(family.controller.resolve_permission(permission.id, Some(0)));
        assert_eq!(family.controller.thread_state(child), "running");
        assert!(matches!(worker.try_recv(), Ok(WorkerCommand::Permission { local_id: 1, .. })));
    }

    #[test]
    fn a_silent_running_child_is_reported_once_for_each_silence() {
        use super::super::tests::attach_worker;

        let mut family = Family::new();
        let child = family.child;
        let ChatState { threads, ids, .. } = &mut family.controller.chat;
        let thread = threads.iter_mut().find(|thread| thread.id == child).unwrap();
        let segment = thread.active_segment.unwrap();
        thread.send(ids, "work");
        let ticket = thread.active_ticket().unwrap();
        let _worker = attach_worker(&mut family.controller, segment);
        // The clock moves instead of the last sign of life.
        let start = Instant::now();
        let at = |family: &mut Family, minutes: u64| {
            let now = start + Duration::from_secs(minutes * 60);
            family.controller.report_stalled_children(now);
            let updates = family.updates();
            family.controller.chat.thread_mut(family.parent).unwrap().queue.clear();
            updates
        };
        family.controller.workers.get_mut(&segment).unwrap().last_active = start;
        assert_eq!(at(&mut family, 14), "");
        let text = at(&mut family, 16);
        assert!(text.contains("no output for 16 minutes, and its turn still runs"), "{text}");
        assert_eq!(at(&mut family, 60), "", "one notice is enough");

        let ChatState { threads, ids, .. } = &mut family.controller.chat;
        let thread = threads.iter_mut().find(|thread| thread.id == child).unwrap();
        let update = ToolUpdate {
            title: Some("Run the tests".into()),
            status: Some(crate::domain::ToolStatus::Running),
            text: None,
            raw_input: None,
            raw_output: None,
        };
        thread.apply_tool(ids, ticket, "tool", update);
        family.controller.workers.get_mut(&segment).unwrap().last_active =
            start + Duration::from_secs(60 * 60);
        assert_eq!(at(&mut family, 100), "", "a command may take longer");
        let text = at(&mut family, 106);
        assert!(text.contains("no output for 46 minutes while it runs a command"), "{text}");
        assert_eq!(family.controller.thread_state(child), "running", "nothing is stopped");

        family.controller.workers.get_mut(&segment).unwrap().last_active =
            start + Duration::from_secs(110 * 60);
        let ChatState { threads, ids, .. } = &mut family.controller.chat;
        let thread = threads.iter_mut().find(|thread| thread.id == child).unwrap();
        thread.finish_turn(ids, ticket, TurnOutcome::Completed);
        assert_eq!(at(&mut family, 300), "", "an idle child is not stalled");
    }
}
