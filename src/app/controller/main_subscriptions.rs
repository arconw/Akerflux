//! Observes the project’s local origin/main ref and delivers its moves to idle chats.

use super::*;
use crate::main_push::{self, Cursor, FileStamp, Movement, Receipt, Snapshot};
use crate::store::{MainAttribution, MainObservation, MainSubscription, PermissionRule};
use chrono::{TimeDelta, Utc};

const CHECK_EVERY: Duration = Duration::from_secs(1);
// A tracked push reports its actor after Git updates the tracking ref.
const ATTRIBUTION_GRACE: TimeDelta = TimeDelta::seconds(2);
const REMEMBER_PUSHES: usize = 64;

#[derive(Default)]
pub(super) struct Watch {
    next: Option<Instant>,
    running: Option<Receiver<Scan>>,
    stable: HashMap<PathBuf, (FileStamp, Cursor)>,
}

struct Scan {
    samples: Vec<Sample>,
    stable: HashMap<PathBuf, (FileStamp, Cursor)>,
}

struct Sample {
    chat: ThreadId,
    repository: PathBuf,
    previous: Option<Cursor>,
    cursor: Cursor,
    movements: Vec<Movement>,
}

impl Controller {
    pub(crate) fn set_main_subscription(&mut self, chat: ThreadId, subscribe: bool) -> Result<(), String> {
        let next = if subscribe {
            let project = self.project_of(chat).ok_or("The chat is unavailable.")?;
            let (_, repository) = crate::aliases::repository(&project).ok_or("The project is outside a Git working tree.")?;
            if self.main_subscriptions.get(&chat).is_some_and(|entry| entry.project == project && entry.repository == repository) {
                return Ok(());
            }
            let cursor = Some(Snapshot::read(&project)?.cursor());
            Some(MainSubscription {
                project, repository, cursor, observations: VecDeque::new(), attributions: Vec::new(), pending: Vec::new(),
            })
        } else {
            None
        };
        let previous = self.main_subscriptions.remove(&chat);
        if let Some(next) = next {
            self.main_subscriptions.insert(chat, next);
        } else if previous.is_none() {
            return Ok(());
        }
        if let Err(error) = self.persist_now() {
            self.main_subscriptions.remove(&chat);
            self.main_subscriptions.extend(previous.map(|entry| (chat, entry)));
            return Err(error);
        }
        self.touch();
        Ok(())
    }

    pub(crate) fn record_main_push(
        &mut self,
        workspace: &Path,
        receipt: &Receipt,
        author: Option<ThreadId>,
    ) -> Result<(), String> {
        let (_, repository) = crate::aliases::repository(workspace).ok_or("The Git working tree is unavailable.")?;
        if !self.main_subscriptions.values().any(|entry| entry.repository == repository) {
            return Ok(());
        }
        let receipt = main_push::verify_receipt(workspace, receipt)?;
        let Some(event) = Snapshot::read(workspace).ok().and_then(|snapshot| snapshot.confirms_push(&receipt.after)) else {
            return Ok(());
        };
        let attribution = MainAttribution { before: receipt.before, after: receipt.after, event: Some(event), author };
        for entry in self.main_subscriptions.values_mut().filter(|entry| entry.repository == repository) {
            if !entry.attributions.contains(&attribution) {
                entry.attributions.push(attribution.clone());
                if entry.attributions.len() > REMEMBER_PUSHES {
                    entry.attributions.remove(0);
                }
            }
        }
        self.touch();
        self.persist_now()
    }

    fn poll_origin_main(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self.main_watch.running.as_ref().map(Receiver::try_recv) {
            match result {
                Ok(scan) => {
                    self.main_watch.running = None;
                    self.main_watch.stable = scan.stable;
                    let seen = Utc::now();
                    for sample in scan.samples {
                        if let Some(entry) = self.main_subscriptions.get_mut(&sample.chat)
                            && entry.repository == sample.repository && entry.cursor == sample.previous
                            && entry.cursor.as_ref() != Some(&sample.cursor)
                        {
                            entry.cursor = Some(sample.cursor);
                            entry.observations.extend(sample.movements.into_iter().map(|movement| MainObservation { movement, seen }));
                            changed = true;
                        }
                    }
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => self.main_watch.running = None,
            }
        }
        let now = Instant::now();
        if self.main_subscriptions.is_empty() {
            self.main_watch.stable.clear();
            return changed;
        }
        if self.main_watch.next.is_some_and(|next| next > now) {
            return changed;
        }
        self.main_watch.next = Some(now + CHECK_EVERY);
        let requests = self.main_subscriptions.iter().map(|(chat, entry)| {
            (*chat, entry.project.clone(), entry.repository.clone(), entry.cursor.clone())
        }).collect::<Vec<_>>();
        let (tx, rx) = mpsc::channel();
        let cached = std::mem::take(&mut self.main_watch.stable);
        if thread::Builder::new().name("akerflux-main-subscriptions".into()).spawn(move || {
            let mut snapshots = HashMap::new();
            let mut stamps = HashMap::new();
            let mut stable = HashMap::new();
            let mut moves = HashMap::new();
            let mut results = Vec::new();
            for (chat, project, repository, previous) in requests {
                if crate::aliases::repository(&project).is_none_or(|(_, found)| found != repository) {
                    continue;
                }
                let stamp = stamps.entry(repository.clone()).or_insert_with(|| main_push::file_stamp(&repository));
                if let Some((known, cursor)) = cached.get(&repository)
                    && stamp.as_ref() == Some(known) && previous.as_ref() == Some(cursor)
                {
                    stable.entry(repository).or_insert_with(|| (known.clone(), cursor.clone()));
                    continue;
                }
                let snapshot = snapshots.entry(repository.clone()).or_insert_with(|| Snapshot::read(&project).ok());
                let Some(snapshot) = snapshot else { continue };
                if let Some(stamp) = stamp.as_ref()
                    && main_push::file_stamp(&repository).as_ref() == Some(stamp)
                {
                    stable.entry(repository.clone()).or_insert_with(|| (stamp.clone(), snapshot.cursor()));
                }
                let movements = previous.as_ref().map(|cursor| {
                    moves.entry((repository.clone(), cursor.clone()))
                        .or_insert_with(|| snapshot.movements(&project, cursor)).clone()
                }).unwrap_or_default();
                results.push(Sample { chat, repository, previous, cursor: snapshot.cursor(), movements });
            }
            let _ = tx.send(Scan { samples: results, stable });
        }).is_ok() {
            self.main_watch.running = Some(rx);
        }
        changed
    }

    pub(super) fn deliver_main_updates(&mut self) -> bool {
        let mut changed = self.poll_origin_main();
        if self.main_subscriptions.is_empty() {
            return changed;
        }
        let mut saved = std::mem::take(&mut self.main_subscriptions);
        let original = saved.len();
        let now = Utc::now();
        let mut ready = Vec::new();
        saved.retain(|chat, entry| {
            if self.thread(*chat).is_none() {
                return false;
            }
            if (entry.pending.is_empty() && entry.observations.is_empty()) || !self.can_deliver_peer_update(*chat) {
                return true;
            }
            if self.project_of(*chat).as_deref() != Some(&entry.project)
                || self.inherited_access_rule(*chat, "main.subscribe") == PermissionRule::Block
                || crate::aliases::repository(&entry.project).is_none_or(|(_, repository)| repository != entry.repository)
            {
                return false;
            }
            if entry.observations.iter().any(|observation| {
                observation.movement.event.as_ref().is_none_or(|event| event.push)
                    && now - observation.seen < ATTRIBUTION_GRACE
                    && attribution(&entry.attributions, &observation.movement).is_none()
            }) {
                return true;
            }
            let mut lines = std::mem::take(&mut entry.pending);
            for observation in entry.observations.drain(..) {
                let known = attribution(&entry.attributions, &observation.movement)
                    .map(|index| entry.attributions.remove(index));
                lines.extend(describe(&entry.project, *chat, observation.movement, known));
                changed = true;
            }
            if !lines.is_empty() {
                let lines = lines.join("\n");
                ready.push((*chat, format!("[Akerflux] Project main changed:\n{lines}")));
            }
            true
        });
        changed |= saved.len() != original || !ready.is_empty();
        self.main_subscriptions = saved;
        for (chat, text) in ready {
            self.deliver_peer_update(chat, text);
        }
        changed
    }
}

fn attribution(known: &[MainAttribution], movement: &Movement) -> Option<usize> {
    known.iter().position(|known| {
        known.event.is_some() && movement.after.as_ref() == Some(&known.after) && known.event == movement.event
    })
}

fn describe(workspace: &Path, chat: ThreadId, movement: Movement, known: Option<MainAttribution>) -> Vec<String> {
    let Some(known) = known else {
        let headline = match (&movement.before, &movement.after) {
            (Some(before), Some(after)) => format!("- origin/main moved from {} to {}. Pusher unknown.", short(before), short(after)),
            (None, Some(after)) => format!("- origin/main appeared at {}. Pusher unknown.", short(after)),
            (Some(before), None) => format!("- origin/main was removed from {}. Pusher unknown.", short(before)),
            (None, None) => return Vec::new(),
        };
        return [headline].into_iter().chain(movement.lines).collect();
    };
    let mut lines = Vec::new();
    let same_base = movement.before == known.before;
    if !same_base {
        let to = known.before.as_deref().map_or_else(|| "an absent branch".into(), |tip| short(tip).to_owned());
        let extra = main_push::describe(workspace, movement.before.as_deref(), known.before.as_deref());
        lines.push(format!("- origin/main also caught up to {to} before the attributed push. Pusher unknown."));
        lines.extend(extra);
    }
    if known.author != Some(chat) {
        let pusher = known.author.map_or_else(|| "The user".into(), |actor| format!("Chat #{}", actor.get()));
        lines.push(format!("- {pusher} pushed to origin/main."));
        if same_base {
            lines.extend(movement.lines);
        } else {
            lines.extend(main_push::describe(workspace, known.before.as_deref(), Some(&known.after)));
        }
    }
    lines
}

fn short(tip: &str) -> &str {
    tip.get(..12).unwrap_or(tip)
}
