//! Connects the queue for heavy commands to the chats that wait in it.

use super::idle::Process;
use super::*;
use crate::jobs::{ChatState as Presence, Job, JobQueue, JobState, OFFER};

impl Controller {
    /// Keeps the limits of the queue in the profile from now on.
    pub(crate) fn open_jobs(&mut self, profile: &crate::api::Profile) {
        self.jobs.open(&profile.jobs_path());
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
        let changed = self.jobs.retain_clients(open, Instant::now());
        if changed {
            self.touch();
        }
        changed
    }

    /// A stopped chat is not woken for the places it kept.
    pub(super) fn leave_job_queue(&mut self, id: ThreadId) {
        if self.jobs.leave(id) {
            self.touch();
        }
    }

    /// Hands out the free turns and wakes the chats that left the queue.
    pub(crate) fn advance_jobs(&mut self, processes: Option<(Instant, &[Process])>) -> bool {
        if self.jobs.jobs().is_empty() {
            return false;
        }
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
        changed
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

    /// What the chat shows while its command waits, or nothing.
    #[must_use]
    pub fn job_wait(&self, id: ThreadId) -> String {
        let waiting = |job: &&Job| job.chat == Some(id) && job.state == JobState::Waiting;
        let Some(job) = self.jobs.jobs().iter().find(waiting) else {
            return String::new();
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

#[cfg(test)]
mod tests {
    use super::*;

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
