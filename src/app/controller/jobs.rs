//! Connects the queue for heavy commands to the chats that wait in it.

use super::idle::Process;
use super::*;
use crate::desktop_sync::Command;
use crate::domain::REPLY_QUOTE;
use crate::jobs::{ChatState as Presence, Job, JobQueue, JobState, OFFER};

const MAX_TAIL_LINES: usize = 20;
const MAX_TAIL: usize = 2000;
const JOB_REPORT_HEADER: &str = "[Akerflux] Background job";
const NO_UPDATE: &str = "NO_UPDATE";
const ACKNOWLEDGE: &str = "If you already handled these results and have nothing new to report, reply with only NO_UPDATE.";

/// What background jobs still have to tell.
#[derive(Default)]
pub(super) struct JobReports {
    /// Results that wait until their chats can be woken.
    pub(super) finished: Vec<(ThreadId, String)>,
}

impl Controller {
    /// Keeps the limits of the queue and the unfinished work in the profile from
    /// now on.
    pub(crate) fn open_jobs(&mut self, profile: &crate::api::Profile) {
        self.jobs.open(&profile.jobs_path());
        self.open_interrupted_work(profile.background_work_path());
    }

    /// Chats that work or will dispatch queued work, and running commands. The
    /// server keeps the machine awake and the update dialog names this count.
    #[must_use]
    pub fn work_in_progress(&self) -> usize {
        let chats = self
            .chat
            .threads
            .iter()
            .filter(|thread| {
                thread.status != ThreadStatus::Idle
                    || (!thread.queue.is_empty() && !thread.dispatch_paused)
            })
            .count();
        let commands = self
            .jobs
            .jobs()
            .iter()
            .filter(|job| job.state == JobState::Running)
            .count();
        let scripts = self.script_runs.running_in().count();
        chats + commands + scripts
    }

    pub(crate) fn jobs(&self) -> &JobQueue {
        &self.jobs
    }

    /// The caller changes the queue, so its rows are shown again.
    pub(crate) fn jobs_mut(&mut self) -> &mut JobQueue {
        self.touch();
        &mut self.jobs
    }

    pub(crate) fn release_jobs(&mut self, open: impl Fn(u64) -> bool) -> bool {
        let (changed, lost) = self.jobs.retain_clients(open, Instant::now());
        for job in lost {
            self.report_job(&job, "ended without a result. Its sandbox may not allow background jobs", "");
        }
        if changed {
            self.touch();
        }
        changed
    }

    /// Whether a poll of the queue has anything to do.
    pub(crate) fn has_job_work(&self) -> bool {
        !self.jobs.jobs().is_empty() || !self.job_reports.finished.is_empty()
    }

    /// Ends a background job and keeps its result for the chat.
    pub(crate) fn finish_job(&mut self, id: u64, result: &str, tail: &str) {
        if let Some(job) = self.jobs.finish(id) {
            self.report_job(&job, result, tail);
            self.touch();
        }
    }

    fn report_job(&mut self, job: &Job, result: &str, tail: &str) {
        let Some(chat) = job.chat else {
            return;
        };
        let time = job.started.map(|started| format!(" after {}", duration(started.elapsed())));
        let mut text =
            format!("- Job {} `{}`: {result}{}", job.id, job.label(), time.unwrap_or_default());
        if let Some(log) = &job.log {
            text.push_str(&format!("\n  Log: {log}"));
        }
        for line in last_lines(tail) {
            text.push('\n');
            text.push_str(format!("{REPLY_QUOTE}{line}").trim_end());
        }
        self.job_reports.finished.push((chat, text));
    }

    /// Wakes the chats whose jobs have finished, once for all results.
    fn deliver_job_reports(&mut self) -> bool {
        const FOOTER: &str = "If you already handled this result, continue without repeating work.";
        let mut finished = std::mem::take(&mut self.job_reports.finished);
        let count = finished.len();
        let ready = self.take_ready(&mut finished);
        let changed = finished.len() != count;
        self.job_reports.finished = finished;
        for (chat, own) in ready {
            let plural = if own.len() == 1 { "" } else { "s" };
            let lines = own.join("\n");
            let footer = if self.chat.thread(chat).is_some_and(|thread| thread.subagent.is_some()) {
                ACKNOWLEDGE
            } else {
                FOOTER
            };
            let text = format!("{JOB_REPORT_HEADER}{plural} finished:\n{lines}\n{footer}");
            self.deliver_peer_update(chat, text);
        }
        changed
    }

    /// The subagent explicitly acknowledged a job result without adding work.
    pub(crate) fn is_job_acknowledgement(thread: &Thread, message: &Message) -> bool {
        if message.kind != MessageKind::Agent || message.text.trim() != NO_UPDATE
            || !message.screenshots.is_empty() || !message.attachments.is_empty()
        {
            return false;
        }
        let Some(turn) = thread.completed_turns.iter().rev().find(|turn| Some(turn.id) == message.turn) else {
            return false;
        };
        turn.outcome == TurnOutcome::Completed
            && thread.messages.iter().any(|prompt| {
                prompt.id == turn.prompt
                    && prompt.is_host_prompt()
                    && prompt.text.starts_with(JOB_REPORT_HEADER)
                    && prompt.text.ends_with(ACKNOWLEDGE)
            })
            && !thread.messages.iter().any(|other| {
                other.turn == message.turn && other.id != message.id
                    && match other.kind {
                        MessageKind::Agent => other.has_content(),
                        MessageKind::Tool | MessageKind::Error | MessageKind::Notice => true,
                        _ => false,
                    }
            })
    }

    /// Takes the texts for idle chats out of `waiting`, and drops those for
    /// deleted ones. The texts for busy chats stay.
    pub(super) fn take_ready(
        &self,
        waiting: &mut Vec<(ThreadId, String)>,
    ) -> BTreeMap<ThreadId, Vec<String>> {
        let mut ready = BTreeMap::<_, Vec<_>>::new();
        for (chat, text) in std::mem::take(waiting) {
            match self.presence(chat) {
                Presence::Busy => waiting.push((chat, text)),
                Presence::Idle => ready.entry(chat).or_default().push(text),
                Presence::Gone => {}
            }
        }
        ready
    }

    /// Whether a job of the chat goes on and will wake it.
    pub(super) fn will_report_again(&self, chat: ThreadId, now: Instant) -> bool {
        self.jobs.holds_report(chat, now)
            || self.job_reports.finished.iter().any(|(id, _)| *id == chat)
    }

    /// Names the unfinished jobs of a chat for its parent.
    pub(super) fn jobs_line(&self, chat: ThreadId) -> String {
        let jobs = self
            .jobs
            .unfinished(chat)
            .filter(|job| job.background)
            .map(|job| format!("job {} `{}`", job.id, job.label()))
            .collect::<Vec<_>>()
            .join(", ");
        if jobs.is_empty() { jobs } else { format!("\n  Still running in the background: {jobs}.") }
    }

    /// Stops the background jobs of a chat and gives up its places.
    pub fn stop_jobs(&mut self, id: ThreadId) {
        if self.is_remote() {
            return self.fwd_unit(Command::StopJobs { thread: id });
        }
        self.leave_job_queue(id);
    }

    /// A stopped chat is not woken for the places it kept or for its jobs.
    pub(super) fn leave_job_queue(&mut self, id: ThreadId) {
        self.job_reports.finished.retain(|(chat, _)| *chat != id);
        if self.jobs.leave(id) {
            self.touch();
        }
    }

    /// Hands out the free turns and wakes the chats that left the queue.
    pub(crate) fn advance_jobs(&mut self, processes: Option<(Instant, &[Process])>) -> bool {
        let mut jobs = std::mem::take(&mut self.jobs);
        let (changed, offers) = jobs.advance(Instant::now(), processes, |id| self.presence(id));
        self.jobs = jobs;
        for id in offers {
            let Some(job) = self.jobs.get(id) else {
                continue;
            };
            let Some(chat) = job.chat else {
                continue;
            };
            let text = format!(
                "[Akerflux] It is your turn in the queue for heavy commands:\n- `af run {}` in {}\nRun it again within {} minutes. After that others go first, but you keep your place.",
                job.label(),
                job.folder.display(),
                OFFER.as_secs() / 60
            );
            self.deliver_peer_update(chat, text);
        }
        if changed {
            self.touch();
        }
        self.deliver_job_reports() || changed
    }

    fn presence(&self, id: ThreadId) -> Presence {
        match self.chat.thread(id) {
            None => Presence::Gone,
            Some(_) if self.can_deliver_peer_update(id) => Presence::Idle,
            Some(_) => Presence::Busy,
        }
    }

    /// Who runs a job, as others see it.
    pub(crate) fn job_owner(&self, job: &Job) -> String {
        let Some(chat) = job.chat else {
            return "a terminal".into();
        };
        let title = self.chat.thread(chat).map(|thread| thread.title.as_str()).unwrap_or_default();
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("#{} “{}”", chat.get(), title.chars().take(40).collect::<String>())
    }

    /// What the chat shows while its command waits, or nothing. Between turns
    /// also its background jobs.
    #[must_use]
    pub fn job_note(&self, id: ThreadId) -> String {
        if let Some(view) = self.remote_view(id) { return view.job_note.clone(); }
        let idle =
            self.chat.thread(id).is_some_and(|thread| thread.status == ThreadStatus::Idle);
        let waiting = |job: &&Job| {
            job.chat == Some(id) && job.state == JobState::Waiting && (idle || !job.background)
        };
        let Some(job) = self.jobs.jobs().iter().find(waiting) else {
            let mut jobs = self.jobs.unfinished(id).filter(|job| job.background && idle);
            return match (jobs.next(), jobs.count()) {
                (None, _) => String::new(),
                (Some(job), 0) => format!("In the background: {}", job.label()),
                (Some(job), more) => {
                    format!("In the background: {} and {more} more", job.label())
                }
            };
        };
        let ahead = self.jobs.waits_for(job);
        let owners = ahead.iter().map(|job| self.job_owner(job)).collect::<Vec<_>>();
        match wait_text(&owners, &job.blocked) {
            Some(text) => format!("{text}: {}", job.label()),
            None => String::new(),
        }
    }
}

/// Names what a command waits for, the first of `ahead` in full.
pub(crate) fn wait_text(ahead: &[String], blocked: &[String]) -> Option<String> {
    let ahead = ahead.split_first().map(|(first, more)| match more.len() {
        0 => first.clone(),
        more => format!("{first} and {more} more"),
    });
    let blocked = (!blocked.is_empty()).then(|| format!("{} to stop", blocked.join(", ")));
    let parts = [ahead, blocked].into_iter().flatten().collect::<Vec<_>>();
    (!parts.is_empty()).then(|| format!("Waiting for {}", parts.join(" and for ")))
}

fn duration(time: Duration) -> String {
    match (time.as_secs() / 60, time.as_secs() % 60) {
        (0, seconds) => format!("{seconds} s"),
        (minutes, seconds) => format!("{minutes} min {seconds} s"),
    }
}

/// The end of a log without escape sequences.
fn last_lines(log: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut size = 0;
    for line in log.lines().rev() {
        // A progress bar draws over its line.
        let line = line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default();
        let mut plain = String::new();
        let mut characters = line.chars().peekable();
        while let Some(character) = characters.next() {
            if character == '\u{1b}' {
                if characters.next_if_eq(&'[').is_some() {
                    let _ = characters.by_ref().find(|end| ('@'..='~').contains(end));
                }
            } else if character == '\t' || !character.is_control() {
                plain.push(character);
            }
        }
        size += plain.len();
        if lines.len() == MAX_TAIL_LINES || (size > MAX_TAIL && !lines.is_empty()) {
            break;
        }
        lines.push(plain.chars().take(MAX_TAIL).collect());
    }
    lines.reverse();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_log_is_plain_and_short() {
        assert_eq!(last_lines("a\n\u{1b}[31mred\u{1b}[0m\n10%\r100%\n"), ["a", "red", "100%"]);
        assert_eq!(last_lines(&"x\n".repeat(99)).len(), MAX_TAIL_LINES);
        assert_eq!(last_lines(&format!("old\n{}", "y".repeat(9000))), ["y".repeat(MAX_TAIL)]);
        assert!(last_lines("").is_empty());
        assert_eq!(duration(Duration::from_secs(252)), "4 min 12 s");
    }

    #[test]
    fn a_wait_names_the_first_command_and_the_programs() {
        let text = |ahead: &[&str], blocked: &[&str]| {
            let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
            wait_text(&owned(ahead), &owned(blocked)).unwrap_or_default()
        };
        assert_eq!(text(&["#4 “A”"], &[]), "Waiting for #4 “A”");
        assert_eq!(text(&["#4 “A”", "b", "c"], &[]), "Waiting for #4 “A” and 2 more");
        assert_eq!(text(&[], &["blender (7)"]), "Waiting for blender (7) to stop");
        assert_eq!(text(&["#4"], &["x (7)"]), "Waiting for #4 and for x (7) to stop");
        assert_eq!(text(&[], &[]), "");
    }
}
