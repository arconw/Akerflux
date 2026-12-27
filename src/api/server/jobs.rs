//! The queue for heavy commands: who may use it, and which connection holds
//! which turn.

use super::*;
use crate::app::{Process, processes, wait_text};
use crate::jobs::{Job, JobState, Limits, MAX_RUNNING, MAX_THREADS, Request, one_line};

/// How old the process list may be while a command waits for a program.
const RECHECK: Duration = Duration::from_secs(2);

/// Reads the running programs on a thread, because it takes a while.
pub(super) struct Programs {
    tx: Sender<Option<(Instant, Vec<Process>)>>,
    rx: Receiver<Option<(Instant, Vec<Process>)>>,
    asked: Option<Instant>,
    pending: bool,
    latest: Option<(Instant, Vec<Process>)>,
}

impl Default for Programs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            asked: None,
            pending: false,
            latest: None,
        }
    }
}

impl Programs {
    fn refresh(&mut self, now: Instant) {
        while let Ok(read) = self.rx.try_recv() {
            self.pending = false;
            self.latest = read;
        }
        if self.pending || self.asked.is_some_and(|asked| now.duration_since(asked) < RECHECK) {
            return;
        }
        self.asked = Some(now);
        let tx = self.tx.clone();
        let read = move || {
            let _ = tx.send(processes().map(|processes| (now, processes)));
        };
        self.pending = thread::Builder::new().name("akerflux-programs".into()).spawn(read).is_ok();
    }

    /// A command that has just joined does not wait for the next round.
    fn ask_soon(&mut self) {
        self.asked = None;
    }
}

fn limits_json(limits: &Limits) -> Value {
    json!({
        "running": limits.running,
        "threads": limits.threads,
        "set_by": limits.set_by
    })
}

fn job_gone() -> ApiError {
    ApiError::not_found("This command is not in the queue any more. Somebody removed it.")
}

impl ApiServer {
    /// Ends the turns of closed connections and hands out the free ones.
    pub(super) fn poll_jobs(&mut self, controller: &mut Controller) -> bool {
        if !controller.has_job_work() {
            return false;
        }
        let peers = &self.peers;
        let open = |client| peers.iter().any(|peer| peer.id == client && !peer.closed);
        let released = controller.release_jobs(open);
        self.advance_jobs(controller) || released
    }

    fn advance_jobs(&mut self, controller: &mut Controller) -> bool {
        if controller.jobs().needs_processes() {
            self.programs.refresh(Instant::now());
        }
        let latest = self.programs.latest.as_ref();
        controller.advance_jobs(latest.map(|(read, processes)| (*read, processes.as_slice())))
    }

    /// Asks for a turn, or reports on it when `job` is given. The turn belongs
    /// to this connection and ends with it.
    pub(super) fn run_job(
        &mut self,
        index: usize,
        caller: &Caller,
        params: Value,
        controller: &mut Controller,
    ) -> Result<Value, ApiError> {
        let spec = self.authorize(caller, "jobs.run", controller)?;
        let params = Params::new(params)?;
        params.validate(&spec)?;
        self.require_operation_authority(caller, &spec, &params, &Prepared::None, controller)?;
        let peer = self.peers.get(index).ok_or_else(ApiError::permission_denied)?;
        let client = peer.id;
        let id = if let Some(id) = params.optional_u64("job")? {
            if let Some(result) = params.optional_str("result")? {
                if controller.jobs().of_client(client, id).is_none() {
                    return Err(job_gone());
                }
                let tail = params.optional_str("tail")?.unwrap_or_default();
                controller.finish_job(id, &one_line(result), tail);
                return Ok(json!({ "job": id, "state": "finished" }));
            }
            id
        } else {
            let command = params.required_str("command")?;
            if command.trim().is_empty() {
                return Err(ApiError::invalid_params("command must not be empty"));
            }
            let background = params.optional_bool("background")?.unwrap_or(false);
            if background && !matches!(caller, Caller::Parent { .. }) {
                return Err(ApiError::invalid_state(
                    "A background job wakes the chat that started it, and this terminal has none.",
                ));
            }
            let line = local_caller::process_line(&peer.stream);
            let request = Request {
                chat: match caller {
                    Caller::Parent { thread, .. } => Some(*thread),
                    _ => None,
                },
                command,
                folder: &absolute_workspace(params.required_str("folder")?)?,
                unless_running: params.optional_string_array("unless_running")?.unwrap_or_default(),
                background,
                queued: params.optional_bool("queued")?.unwrap_or(true),
                log: params.optional_str("log")?,
                client,
                process: line.first().copied(),
                inside: params.optional_str("inside")?,
                ancestors: line.get(1..).unwrap_or_default(),
            };
            let token = random_token(16, "job").map_err(ApiError::internal)?;
            self.programs.ask_soon();
            controller
                .jobs_mut()
                .join(request, token, Instant::now())
                .map_err(ApiError::invalid_state)?
        };
        self.advance_jobs(controller);
        let jobs = controller.jobs();
        let job = jobs.of_client(client, id).ok_or_else(job_gone)?;
        let ahead = jobs.waits_for(job);
        let first = ahead.first().filter(|job| self.job_visible(caller, controller, job));
        let owners =
            ahead.iter().map(|job| self.job_owner(caller, controller, job)).collect::<Vec<_>>();
        let waiting = wait_text(&owners, &job.blocked).map(|text| match first {
            Some(first) => format!("{text}: {}", first.label()),
            None => text,
        });
        let mut value = self.job_json(caller, controller, job);
        value["token"] = json!(job.token);
        value["threads"] = json!(jobs.limits().threads.filter(|_| job.is_heavy()));
        value["waiting"] = json!(waiting);
        // A script that a job runs cannot come back later.
        value["keeps_place"] = json!(job.chat.is_some() && !job.free);
        Ok(value)
    }

    pub(super) fn dispatch_jobs(
        &mut self,
        caller: &Caller,
        spec: &OperationSpec,
        params: &Params,
        controller: &mut Controller,
    ) -> Result<Value, ApiError> {
        match spec.id {
            "jobs.list" => {
                let jobs = controller.jobs();
                let rows = jobs
                    .jobs()
                    .iter()
                    .map(|job| self.job_json(caller, controller, job))
                    .collect::<Vec<_>>();
                Ok(json!({ "limits": limits_json(jobs.limits()), "jobs": rows }))
            }
            "jobs.limit" => {
                let set_by = match caller {
                    Caller::Parent { thread, .. } => {
                        if expect_thread(controller, *thread)?.subagent.is_some() {
                            return Err(ApiError::invalid_state(
                                "A subagent cannot change the limits. Ask your parent chat.",
                            ));
                        }
                        Some(*thread)
                    }
                    _ => None,
                };
                let mut limits = controller.jobs().limits().clone();
                let within = |key: &str, least: u64, most: u64| match params.optional_u64(key)? {
                    Some(value) if !(least..=most).contains(&value) => Err(ApiError::invalid_params(
                        format!("{key} must be a number from {least} to {most}"),
                    )),
                    value => Ok(value.map(|value| value as u32)),
                };
                let (running, threads) =
                    (within("running", 1, MAX_RUNNING)?, within("threads", 0, MAX_THREADS)?);
                if running.is_none() && threads.is_none() {
                    return Err(ApiError::invalid_params("pass running, threads or both"));
                }
                limits.running = running.unwrap_or(limits.running);
                if let Some(threads) = threads {
                    limits.threads = (threads > 0).then_some(threads);
                }
                limits.set_by = set_by;
                controller.jobs_mut().set_limits(limits).map_err(ApiError::store)?;
                Ok(json!({ "limits": limits_json(controller.jobs().limits()) }))
            }
            "jobs.remove" => {
                let id = params.required_u64("job")?;
                let job = controller
                    .jobs()
                    .get(id)
                    .filter(|job| self.job_visible(caller, controller, job))
                    .ok_or_else(|| ApiError::not_found("This command is not in the queue."))?;
                let own = match caller {
                    Caller::Parent { thread, .. } => job.chat.is_some_and(|chat| {
                        let parent = controller
                            .thread(chat)
                            .and_then(|chat| chat.subagent.as_ref())
                            .map(|child| child.parent);
                        chat == *thread || parent == Some(*thread)
                    }),
                    _ => true,
                };
                if !own {
                    return Err(ApiError::invalid_state(
                        "Only its chat, the parent of that chat or the user can remove this command.",
                    ));
                }
                if job.state == JobState::Running && !job.background {
                    return Err(ApiError::invalid_state(
                        "This command is running. Stop the command itself.",
                    ));
                }
                controller.jobs_mut().remove(id);
                Ok(json!({ "removed": true }))
            }
            _ => Err(ApiError::invalid_state(
                "A turn lasts as long as the connection that asked for it. Use `af run COMMAND`.",
            )),
        }
    }

    /// Chats see each other's commands inside one project, like its aliases.
    fn job_visible(&self, caller: &Caller, controller: &Controller, job: &Job) -> bool {
        let (Caller::Parent { thread, .. }, Some(chat)) = (caller, job.chat) else {
            return caller.profile_access();
        };
        let project = |id| controller.chat_place_of(id).map(|place| place.project);
        project(*thread) == project(chat) || self.caller_can_see_thread(caller, controller, chat)
    }

    fn job_owner(&self, caller: &Caller, controller: &Controller, job: &Job) -> String {
        if self.job_visible(caller, controller, job) {
            controller.job_owner(job)
        } else if job.chat.is_some() {
            "another project".into()
        } else {
            "a terminal".into()
        }
    }

    fn job_json(&self, caller: &Caller, controller: &Controller, job: &Job) -> Value {
        let visible = self.job_visible(caller, controller, job);
        let ahead = controller.jobs().waits_for(job);
        json!({
            "job": job.id,
            "state": match job.state {
                JobState::Waiting => "waiting",
                JobState::Offered(_) => "offered",
                JobState::Running => "running",
            },
            "chat": job.chat.filter(|_| visible),
            "owner": self.job_owner(caller, controller, job),
            "command": visible.then(|| job.label()),
            "waits_for": ahead.iter().map(|job| job.id).collect::<Vec<_>>(),
            "background": job.background,
            "needs_turn": !job.free,
            "programs": if visible { job.blocked.clone() } else { Vec::new() }
        })
    }
}
