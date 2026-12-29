//! Quota readings for subscribed chats. The host refreshes the connector's
//! quota report on workers and delivers accumulated changes like issue news.

use super::*;
use crate::limits::Reading;
use crate::store::{LimitSubscription, LimitSubscriptions, MeterWindow, PermissionRule};
use chrono::{DateTime, Utc};

const INTERVAL: Duration = Duration::from_secs(60);
const MAX_READS: usize = 4;
type Source = (PathBuf, AgentId);
type Sample = (Launch, Reading);

#[derive(Default)]
pub(super) struct Watch {
    pub saved: LimitSubscriptions,
    next: HashMap<Source, Instant>,
    running: HashMap<Source, Receiver<Option<Sample>>>,
}

impl Watch {
    pub(super) fn new(saved: LimitSubscriptions) -> Self {
        Self { saved, ..Self::default() }
    }

    pub(super) fn drop_outside(&mut self, chat: ThreadId, project: Option<&Path>) {
        if let Some(subscriptions) = self.saved.get_mut(&chat) {
            subscriptions.retain(|entry| Some(entry.project.as_path()) == project);
            if subscriptions.is_empty() {
                self.saved.remove(&chat);
            }
        }
    }
}

impl Controller {
    pub(crate) fn set_limit_subscription(
        &mut self,
        chat: ThreadId,
        project: &Path,
        connector: AgentId,
        update: Option<(u8, &Reading)>,
    ) -> Result<bool, String> {
        if self.project_of(chat).as_deref() != Some(project) {
            return Err("The chat's project changed.".into());
        }
        let saved = &mut self.limit_subscriptions.saved;
        let before = saved.get(&chat).cloned().unwrap_or_default();
        let mut after = before.clone();
        let index = after.iter().position(|entry| entry.connector == connector);
        if let Some((threshold, reading)) = update {
            let name = self.agents.name(connector);
            if let Some(index) = index.filter(|&index| after[index].threshold == threshold) {
                after[index].observe(name, reading);
            } else {
                let mut entry = LimitSubscription {
                    project: project.to_owned(),
                    connector,
                    threshold,
                    meters: Vec::new(),
                    pending: Vec::new(),
                };
                entry.observe(name, reading);
                if let Some(index) = index {
                    after[index] = entry;
                } else {
                    after.push(entry);
                }
            }
        } else if let Some(index) = index {
            after.remove(index);
        }
        if before == after {
            return Ok(update.is_some());
        }
        replace(saved, chat, after);
        if let Err(error) = self.persist_now() {
            replace(&mut self.limit_subscriptions.saved, chat, before);
            return Err(error);
        }
        self.touch();
        Ok(update.is_some())
    }

    pub(super) fn poll_limit_subscriptions(&mut self) -> bool {
        if self.limit_subscriptions.saved.is_empty() && self.limit_subscriptions.running.is_empty() {
            return false;
        }
        let mut watch = std::mem::take(&mut self.limit_subscriptions);
        let original = watch.saved.len();
        watch.saved.retain(|chat, _| self.chat.thread(*chat).is_some());
        let mut changed = original != watch.saved.len();
        let mut completed = Vec::new();
        watch.running.retain(|source, receiver| match receiver.try_recv() {
            Ok(sample) => {
                if let Some(sample) = sample {
                    completed.push((source.clone(), sample));
                }
                false
            }
            Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => true,
        });
        for ((project, connector), (launch, reading)) in completed {
            if !(self.launch)(connector).is_ok_and(|current| current == launch) {
                continue;
            }
            let name = self.agents.name(connector);
            for entry in watch.saved.values_mut().flatten()
                .filter(|entry| entry.project == project && entry.connector == connector)
            {
                changed |= entry.observe(name, &reading);
            }
        }
        let sources = watch.saved.values().flatten()
            .map(|entry| (entry.project.clone(), entry.connector)).collect::<HashSet<_>>();
        watch.next.retain(|source, _| sources.contains(source));
        let now = Instant::now();
        for source in sources {
            if watch.running.len() == MAX_READS {
                break;
            }
            if !self.agents.available_for_new(source.1)
                || watch.running.contains_key(&source)
                || watch.next.get(&source).is_some_and(|due| *due > now)
            {
                continue;
            }
            let (project, connector) = source.clone();
            watch.next.insert(source.clone(), now + INTERVAL);
            let (tx, rx) = mpsc::channel();
            let launch = Arc::clone(&self.launch);
            let cache = self.usage_limits();
            if thread::Builder::new().name("akerflux-limit-subscription".into()).spawn(move || {
                let sample = launch(connector).ok().map(|settings| {
                    let reading = cache.read(connector, settings.clone(), &project);
                    (settings, reading)
                });
                let _ = tx.send(sample);
            }).is_ok() {
                watch.running.insert(source, rx);
            }
        }
        let mut ready = Vec::new();
        watch.saved.retain(|chat, subscriptions| {
            if !self.can_deliver_peer_update(*chat) || subscriptions.iter().all(|entry| entry.pending.is_empty()) {
                return true;
            }
            let project = self.project_of(*chat);
            if subscriptions.iter().any(|entry| project.as_ref() != Some(&entry.project))
                || self.inherited_access_rule(*chat, "limits.subscribe") == PermissionRule::Block
            {
                changed = true;
                return false;
            }
            let lines = subscriptions.iter_mut().flat_map(|entry| std::mem::take(&mut entry.pending))
                .collect::<Vec<_>>().join("\n");
            ready.push((*chat, format!("[Akerflux] Connector usage changed:\n{lines}")));
            true
        });
        self.limit_subscriptions = watch;
        for (chat, text) in ready {
            self.deliver_peer_update(chat, text);
            changed = true;
        }
        changed
    }
}

fn replace(saved: &mut LimitSubscriptions, chat: ThreadId, entries: Vec<LimitSubscription>) {
    if entries.is_empty() {
        saved.remove(&chat);
    } else {
        saved.insert(chat, entries);
    }
}

impl LimitSubscription {
    fn observe(&mut self, name: &str, reading: &Reading) -> bool {
        let Reading::Reported { read_at, pools } = reading else { return false };
        let now = parse_time(read_at).unwrap_or_else(Utc::now);
        let mut changed = false;
        for pool in pools {
            for limit in &pool.limits {
                let Some(used) = limit.percentage_used() else { continue };
                let reset = limit.resets_at.as_deref().and_then(parse_time);
                let known = self.meters.iter_mut().find(|entry| entry.pool == pool.id && entry.meter == limit.id);
                let reset_seen = known.as_ref().and_then(|entry| entry.reset).is_some_and(|previous| {
                    previous <= now && reset.is_some_and(|next| next > previous)
                });
                let threshold = f64::from(self.threshold);
                let was_reached = known.as_ref().is_some_and(|entry| entry.used >= threshold);
                let label = limit.name.as_deref().unwrap_or(&limit.id);
                if reset_seen {
                    self.pending.push(format!("- {name}, {label} reset."));
                }
                if used >= threshold && (reset_seen || !was_reached) {
                    self.pending.push(format!("- {name}, {label} reached {used:.1}% used (threshold {}%).", self.threshold));
                }
                if let Some(known) = known {
                    let reset = reset.or(known.reset);
                    changed |= known.used != used || known.reset != reset;
                    known.used = used;
                    known.reset = reset;
                } else {
                    self.meters.push(MeterWindow { pool: pool.id.clone(), meter: limit.id.clone(), used, reset });
                    changed = true;
                }
            }
        }
        changed
    }
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value).ok().map(|at| at.to_utc())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{Limit, Pool};

    #[test]
    fn thresholds_cross_once_per_rise_and_reset_when_the_window_advances() {
        let mut subscription = LimitSubscription {
            project: PathBuf::new(),
            connector: AgentId::Codex,
            threshold: 80,
            meters: Vec::new(),
            pending: Vec::new(),
        };
        let reading = |day, reset, used| Reading::Reported {
            read_at: format!("2030-01-{day:02}T01:00:00Z"),
            pools: vec![Pool { id: "plan".into(), name: None, state: None, limits: vec![Limit {
                id: "daily".into(), name: Some("daily limit".into()), used: Some(used), limit: Some(10.0),
                resets_at: Some(format!("2030-01-{reset:02}T00:00:00Z")), ..Default::default()
            }] }],
        };
        assert!(subscription.observe("Codex", &reading(1, 2, 7.0)));
        assert!(subscription.pending.is_empty());
        assert!(subscription.observe("Codex", &reading(1, 2, 8.0)));
        assert!(!subscription.observe("Codex", &reading(1, 2, 8.0)));
        assert!(subscription.observe("Codex", &reading(1, 2, 9.0)));
        assert_eq!(subscription.pending.len(), 1);
        assert!(subscription.observe("Codex", &reading(2, 3, 8.5)));
        assert!(!subscription.observe("Codex", &reading(2, 3, 8.5)));
        assert_eq!(subscription.pending, [
            "- Codex, daily limit reached 80.0% used (threshold 80%).",
            "- Codex, daily limit reset.",
            "- Codex, daily limit reached 85.0% used (threshold 80%).",
        ]);
    }
}
