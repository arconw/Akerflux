//! Subscription admission uses the connector's quota check before replying.

use super::aliases::caller_project;
use super::storage::ProjectCall;
use super::*;
use crate::acp::Launch;
use crate::limits::Reading;

pub(super) struct Probe {
    peer: u64,
    id: Value,
    caller: Caller,
    project: PathBuf,
    threshold: u8,
    reading: Receiver<Result<(Launch, Reading), String>>,
}

impl ApiServer {
    pub(super) fn change_limit_subscription(
        &mut self,
        index: usize,
        id: Value,
        caller: &Caller,
        method: &str,
        params: Value,
        controller: &mut Controller,
    ) {
        let result = (|| {
            let spec = self.authorize(caller, method, controller)?;
            let Caller::Parent { thread, .. } = caller else {
                return Err(ApiError::invalid_state("Usage subscriptions require a caller bound to a chat."));
            };
            let params = Params::new(params)?;
            params.validate(&spec)?;
            let (project, _) = caller_project(caller, &params, controller)?;
            let connector = AgentId::parse(params.required_str("connector")?)
                .ok_or_else(|| ApiError::invalid_params("Specify a connector ID."))?;
            let threshold = if method == "limits.subscribe" {
                let percent = params.required_u64("threshold")?;
                if !(1..=100).contains(&percent) {
                    return Err(ApiError::invalid_params("The threshold must be between 1 and 100 percent used."));
                }
                Some(percent as u8)
            } else {
                None
            };
            let target = format!("project:{}", json!(["limits", connector, threshold]));
            let name = controller.agent_settings().name(connector).to_owned();
            let reason = match threshold {
                Some(percent) => format!("Wake this chat when {name} reaches {percent}% used or its limits reset."),
                None => format!("Stop {name} usage updates for this chat."),
            };
            let prepared = Prepared::Project(ProjectCall::new(project.clone(), target, reason));
            self.require_operation_authority(caller, &spec, &params, &prepared, controller)?;
            let key = (*thread, connector);
            let Some(threshold) = threshold else {
                controller.set_limit_subscription(*thread, &project, connector, None).map_err(ApiError::store)?;
                if let Some(probe) = self.limit_probes.remove(&key) {
                    self.reply_to_limit_probe(probe, Err(ApiError::conflict("The usage subscription was cancelled.")));
                }
                return Ok(Some(json!({ "subscribed": false, "name": name })));
            };
            if !controller.agent_settings().available_for_new(connector) {
                return Err(ApiError::invalid_state(format!("{name} is unavailable.")));
            }
            let (tx, rx) = mpsc::channel();
            let cache = controller.usage_limits();
            let launch = controller.agent_launch_provider();
            let folder = project.clone();
            thread::Builder::new().name("akerflux-limit-probe".into()).spawn(move || {
                let reading = launch(connector).map_err(|error| error.to_string()).map(|launch| {
                    let reading = cache.read(connector, launch.clone(), &folder);
                    (launch, reading)
                });
                let _ = tx.send(reading);
            }).map_err(|error| ApiError::internal(error.to_string()))?;
            let probe = Probe { peer: self.peers[index].id, id: id.clone(), caller: caller.clone(), project, threshold, reading: rx };
            if let Some(old) = self.limit_probes.insert(key, probe) {
                self.reply_to_limit_probe(old, Err(ApiError::conflict("A newer usage subscription request replaced this one.")));
            }
            Ok(None)
        })();
        match result {
            Ok(Some(value)) => self.peers[index].queue_result(id, value),
            Ok(None) => {}
            Err(error) => self.peers[index].queue_error(id, &error),
        }
    }

    pub(super) fn finish_limit_probes(&mut self, controller: &mut Controller) -> bool {
        let before = controller.revision();
        let mut probes = std::mem::take(&mut self.limit_probes);
        for (key @ (chat, connector), probe) in probes.drain() {
            if !self.peers.iter().any(|peer| peer.id == probe.peer && !peer.closed) {
                continue;
            }
            let result = match probe.reading.try_recv() {
                Ok(result) => result.map_err(ApiError::invalid_state),
                Err(mpsc::TryRecvError::Disconnected) => Err(ApiError::internal("The quota check stopped.")),
                Err(mpsc::TryRecvError::Empty) => {
                    self.limit_probes.insert(key, probe);
                    continue;
                }
            };
            let result = result.and_then(|(launch, reading)| {
                self.authorize(&probe.caller, "limits.subscribe", controller)?;
                if controller.project_of(chat).as_deref() != Some(&probe.project)
                    || !(controller.agent_launch_provider())(connector).is_ok_and(|current| current == launch)
                {
                    return Err(ApiError::conflict("The chat's project or the connector changed during the quota check."));
                }
                let name = controller.agent_settings().name(connector).to_owned();
                match reading {
                    Reading::Failed { message } => return Err(ApiError::invalid_state(format!("Could not read {name} usage limits. {message}"))),
                    Reading::NotReported { message } => {
                        let message = format!("{name} {}.", message.trim_end_matches('.'));
                        return Ok(json!({ "subscribed": false, "name": name, "message": message }));
                    }
                    _ if !reading.has_measurable_limits() => {
                        let message = format!("{name} does not report measurable usage limits.");
                        return Ok(json!({ "subscribed": false, "name": name, "message": message }));
                    }
                    _ => {}
                }
                controller.set_limit_subscription(chat, &probe.project, connector, Some((probe.threshold, &reading)))
                    .map_err(ApiError::store)?;
                Ok(json!({ "subscribed": true, "name": name, "threshold": probe.threshold }))
            });
            self.reply_to_limit_probe(probe, result);
        }
        controller.revision() != before
    }

    fn reply_to_limit_probe(&mut self, probe: Probe, result: Result<Value, ApiError>) {
        if let Some(peer) = self.peers.iter_mut().find(|peer| peer.id == probe.peer && !peer.closed) {
            match result {
                Ok(result) => peer.queue_result(probe.id, result),
                Err(error) => peer.queue_error(probe.id, &error),
            }
        }
    }
}
