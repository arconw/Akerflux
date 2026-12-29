//! Moves a chat in the sidebar: its place, its parent chat and its project.

use super::*;
use crate::desktop_sync::Command;
use crate::domain::Subagent;
use crate::store::{ProjectSettings, ThreadSortBy};

/// Where the user drops a dragged chat.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DropSpot {
    Before(ThreadId),
    After(ThreadId),
    Under(ThreadId),
    /// The top level of a project folder.
    Project(PathBuf),
}

/// What an accepted drop changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovePlan {
    /// Where the chat lands. A sort by name or date picks the position itself,
    /// so there a place between chats becomes their parent or project.
    pub spot: DropSpot,
    pub parent: Option<ThreadId>,
    pub new_parent: bool,
    /// The new workspace of a chat that changes project.
    pub project: Option<PathBuf>,
    /// The conversation continues in a new agent session.
    pub new_session: bool,
}

impl Controller {
    fn parent_of(&self, id: ThreadId) -> Option<ThreadId> {
        let thread = self.chat.thread(id)?;
        thread.subagent.as_ref().map(|child| child.parent)
    }

    #[must_use]
    pub fn subagent_count(&self, id: ThreadId) -> usize {
        let threads = self.chat.threads.iter();
        threads
            .filter(|thread| thread.subagent.as_ref().is_some_and(|child| child.parent == id))
            .count()
    }

    /// Checks a drop without changing anything. `None` means that the chat
    /// already is there. An error says why the chat cannot go there.
    pub fn plan_move(&self, id: ThreadId, spot: DropSpot) -> Result<Option<MovePlan>, String> {
        let find = |id| self.chat.thread(id).ok_or("This chat no longer exists");
        let thread = find(id)?;
        let custom = self.ui.thread_list.sort_by == ThreadSortBy::Custom;
        let spot = match spot {
            DropSpot::Before(target) | DropSpot::After(target) if target == id => return Ok(None),
            DropSpot::Before(target) | DropSpot::After(target) if !custom => {
                match self.parent_of(target) {
                    Some(parent) => DropSpot::Under(parent),
                    None => DropSpot::Project(find(target)?.workspace.clone()),
                }
            }
            // Subagents have one level, so a subagent stands for its parent.
            DropSpot::Under(target) => DropSpot::Under(self.parent_of(target).unwrap_or(target)),
            spot => spot,
        };
        let (parent, folder) = match &spot {
            DropSpot::Under(parent) => (Some(*parent), find(*parent)?.workspace.clone()),
            DropSpot::Before(target) | DropSpot::After(target) => {
                let parent = self.parent_of(*target);
                (parent, find(parent.unwrap_or(*target))?.workspace.clone())
            }
            DropSpot::Project(folder) => (None, folder.clone()),
        };
        if parent == Some(id) {
            return Ok(None);
        }
        let new_parent = parent != self.parent_of(id);
        let key = ProjectSettings::workspace_key;
        let project = ((new_parent || parent.is_none()) && key(&folder) != key(&thread.workspace))
            .then_some(folder);
        if !custom && !new_parent && project.is_none() {
            return Ok(None);
        }

        if let Some(parent) = parent.filter(|_| new_parent) {
            if self.subagent_count(id) > 0 {
                return Err("Move its subagents out first".into());
            }
            if find(parent)?.agent_created {
                return Err("Created by an agent, so it cannot have subagents".into());
            }
            let (count, limit) = (self.subagent_count(parent), self.policy.max_subagents);
            if count >= limit {
                return Err(format!("Already has {count} subagents (limit {limit})"));
            }
        }
        let mut new_session = false;
        if let Some(folder) = &project {
            // The folder is where the chats run, on an SSH server too.
            if self.server_folder(folder).is_none() {
                return Err(workspace_missing_message(folder));
            }
            for moved in self.deletion_subtree(id) {
                let thread = find(moved)?;
                if thread.status != ThreadStatus::Idle || thread.active_turn().is_some() {
                    return Err(if moved == id {
                        "Stop the running turn first".into()
                    } else {
                        "Stop its running subagents first".into()
                    });
                }
                if !thread.queue.is_empty() {
                    return Err("Send or remove queued messages first".into());
                }
                if let Some(worktree) = &thread.worktree {
                    return Err(format!("Works in the worktree {} of its project", worktree.name));
                }
                if self.pending_cli.contains_key(&moved) {
                    return Err("A CLI change is in progress".into());
                }
                new_session |= thread.active_segment.is_some() && thread.own_handoff().is_some();
            }
        }
        Ok(Some(MovePlan {
            spot,
            parent,
            new_parent,
            project,
            new_session,
        }))
    }

    /// Carries out a drop and tells the parents that lose or get the chat.
    /// Returns whether anything changed.
    pub fn move_thread(&mut self, id: ThreadId, spot: DropSpot) -> Result<bool, String> {
        if self.is_remote() {
            return self.fwd(Command::MoveThread { thread: id, spot });
        }
        let Some(plan) = self.plan_move(id, spot)? else {
            return Ok(false);
        };
        let old_parent = self.parent_of(id);
        if let Some(folder) = &plan.project {
            for moved in self.deletion_subtree(id) {
                self.change_project(moved, folder)?;
            }
        }
        if plan.new_parent {
            // The model of a subagent may be known only from its creation.
            self.remember_settings(id);
            if let Some(thread) = self.chat.thread_mut(id) {
                match (plan.parent, thread.subagent.as_mut()) {
                    (Some(parent), Some(child)) => child.parent = parent,
                    (Some(parent), None) => {
                        thread.subagent = Some(Subagent {
                            parent,
                            model: None,
                            effort: None,
                            stopped_by: None,
                        });
                    }
                    (None, _) => {
                        // The user made it a chat of their own.
                        thread.subagent = None;
                        thread.agent_created = false;
                    }
                }
            }
        }
        // Subagents are stored from the bottom up, see `ChatState`.
        let child = plan.parent.is_some();
        match plan.spot {
            DropSpot::Before(target) => self.chat.place_thread(id, Some(target), child),
            DropSpot::After(target) => self.chat.place_thread(id, Some(target), !child),
            DropSpot::Under(_) | DropSpot::Project(_) => self.chat.place_thread(id, None, false),
        }
        if plan.new_parent {
            self.notify_parents_moved(id, old_parent, plan.parent);
        }
        self.touch();
        Ok(true)
    }

    /// Points a chat at another folder. An agent session is tied to the folder
    /// it was created in, so the chat gets a new one there. The transcript goes
    /// to it with the next prompt, and the chosen model and mode are put back.
    fn change_project(&mut self, id: ThreadId, folder: &Path) -> Result<(), String> {
        self.remember_settings(id);
        let ChatState { threads, ids, .. } = &mut self.chat;
        let Some(thread) = threads.iter_mut().find(|thread| thread.id == id) else {
            return Ok(());
        };
        thread.set_workspace(folder)?;
        thread.relocated_from = None;
        if let Some(previous) = thread.active_segment {
            if let Some(handoff) = thread.own_handoff() {
                if let Some(file) = thread.clear_handoff() {
                    handoff::remove(&file);
                }
                thread.handoff = Some(handoff);
            }
            let settings = thread.segment(previous).map(|segment| segment.settings.clone());
            let segment = thread.add_segment(ids, thread.agent);
            if let (Some(segment), Some(settings)) = (thread.segment_mut(segment), settings) {
                segment.settings = settings;
            }
            thread.discard_segment(previous);
            self.stop_worker(previous);
            self.released.remove(&previous);
        }
        self.drop_issue_subscription_outside_project(id);
        self.refresh_diff(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ThreadListSettings;

    /// Two projects. Alpha shows `lead` with subagents `one` and `two`, then
    /// `solo`; beta shows `far`.
    struct Fixture {
        dir: tempfile::TempDir,
        controller: Controller,
        lead: ThreadId,
        one: ThreadId,
        two: ThreadId,
        solo: ThreadId,
        far: ThreadId,
    }

    fn launch() -> LaunchProvider {
        Arc::new(|_| Err(LaunchError::MissingCommand))
    }

    fn fixture() -> Fixture {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        for project in ["alpha", "beta"] {
            std::fs::create_dir(dir.path().join(project)).unwrap();
        }
        let store = Store::new(dir.path().join("state.json"));
        let mut controller = Controller::load(Some(store), launch());
        let mut chat = |title: &str, project: &str, parent: Option<ThreadId>| {
            let id = controller.create_thread(AgentId::Codex, dir.path().join(project));
            controller.rename(id, title);
            let thread = controller.chat.thread_mut(id).unwrap();
            thread.agent_created = parent.is_some();
            thread.subagent = parent.map(|parent| Subagent {
                parent,
                model: Some("small".into()),
                effort: None,
                stopped_by: None,
            });
            id
        };
        let far = chat("far", "beta", None);
        let solo = chat("solo", "alpha", None);
        let lead = chat("lead", "alpha", None);
        let one = chat("one", "alpha", Some(lead));
        let two = chat("two", "alpha", Some(lead));
        Fixture { dir, controller, lead, one, two, solo, far }
    }

    impl Fixture {
        /// The list from top to bottom, with subagents in parentheses.
        fn list(&self) -> String {
            let threads = self.controller.threads();
            let title = |thread: &Thread| {
                let children = threads
                    .iter()
                    .rev()
                    .filter(|child| self.controller.parent_of(child.id) == Some(thread.id))
                    .map(|child| child.title.as_str())
                    .collect::<Vec<_>>();
                if children.is_empty() {
                    thread.title.clone()
                } else {
                    format!("{}({})", thread.title, children.join(" "))
                }
            };
            let chats = threads.iter().filter(|thread| thread.subagent.is_none());
            chats.map(title).collect::<Vec<_>>().join(" ")
        }

        fn sort(&mut self, sort_by: ThreadSortBy) {
            let mut settings = self.controller.ui_settings().clone();
            settings.thread_list = ThreadListSettings { sort_by, ascending: true };
            self.controller.set_ui_settings(settings);
        }

        fn drop(&mut self, id: ThreadId, spot: DropSpot) -> Result<bool, String> {
            self.controller.move_thread(id, spot)
        }
    }

    #[test]
    fn a_custom_order_covers_chats_and_subagents_and_survives_a_restart() {
        let mut f = fixture();
        assert_eq!(f.list(), "lead(one two) solo far");
        assert!(f.drop(f.lead, DropSpot::After(f.solo)).unwrap());
        assert_eq!(f.list(), "solo lead(one two) far");
        assert!(f.drop(f.lead, DropSpot::Before(f.solo)).unwrap());
        assert!(f.drop(f.two, DropSpot::Before(f.one)).unwrap());
        assert_eq!(f.list(), "lead(two one) solo far");
        assert!(f.drop(f.two, DropSpot::After(f.one)).unwrap());
        assert_eq!(f.list(), "lead(one two) solo far");
        assert!(f.drop(f.solo, DropSpot::After(f.one)).unwrap());
        assert_eq!(f.list(), "lead(one solo two) far");
        assert!(f.drop(f.one, DropSpot::Before(f.lead)).unwrap());
        assert_eq!(f.list(), "one lead(solo two) far");
        assert!(!f.controller.thread(f.one).unwrap().agent_created, "the user owns it now");
        assert!(f.drop(f.two, DropSpot::Under(f.one)).unwrap());
        assert_eq!(f.list(), "one(two) lead(solo) far");
        // A subagent keeps its own model when it changes parents.
        let two = f.controller.thread(f.two).unwrap().subagent.as_ref().unwrap();
        assert_eq!(two.model.as_deref(), Some("small"));

        assert!(f.controller.save().unwrap());
        f.controller = Controller::load(f.controller.store.clone(), launch());
        assert_eq!(f.list(), "one(two) lead(solo) far");

        // A deleted chat leaves no place behind, and neither do its subagents.
        assert!(f.controller.delete(f.one));
        assert!(f.controller.save().unwrap());
        let saved = std::fs::read_to_string(f.dir.path().join("state.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let ids = saved["threads"].as_array().unwrap().iter();
        let ids = ids.map(|thread| thread["id"].as_u64().unwrap()).collect::<HashSet<_>>();
        assert_eq!(ids, HashSet::from([f.lead, f.solo, f.far].map(ThreadId::get)));
    }

    #[test]
    fn a_sorted_list_changes_the_parent_but_not_the_order() {
        let mut f = fixture();
        for sort in [ThreadSortBy::ChatName, ThreadSortBy::Date] {
            f.sort(sort);
            let same = [
                (f.lead, DropSpot::After(f.solo)),
                (f.one, DropSpot::After(f.two)),
                (f.one, DropSpot::Under(f.lead)),
                (f.solo, DropSpot::Project(f.dir.path().join("alpha"))),
            ];
            for (id, spot) in same {
                assert_eq!(f.controller.plan_move(id, spot), Ok(None));
            }
            // A place between chats stands for their parent or project.
            let plan = f.controller.plan_move(f.solo, DropSpot::Before(f.two)).unwrap().unwrap();
            assert_eq!((plan.spot, plan.new_parent), (DropSpot::Under(f.lead), true));
            let plan = f.controller.plan_move(f.one, DropSpot::After(f.solo)).unwrap().unwrap();
            assert_eq!(plan.spot, DropSpot::Project(f.dir.path().join("alpha")));
            assert_eq!((plan.parent, plan.project), (None, None));
        }
        assert!(f.drop(f.one, DropSpot::After(f.solo)).unwrap());
        assert!(f.controller.thread(f.one).unwrap().subagent.is_none());
        assert!(f.controller.persisted().validate().is_ok());
    }

    #[test]
    fn drops_that_would_break_the_hierarchy_are_refused_without_a_change() {
        let mut f = fixture();
        let before = f.controller.threads().to_vec();
        let refused = |f: &mut Fixture, id, spot: DropSpot, reason: &str| {
            assert_eq!(f.controller.plan_move(id, spot.clone()), Err(reason.into()));
            assert_eq!(f.drop(id, spot), Err(reason.into()));
        };
        let (lead, one, solo) = (f.lead, f.one, f.solo);
        refused(&mut f, lead, DropSpot::Under(solo), "Move its subagents out first");
        for spot in [DropSpot::Before(lead), DropSpot::After(one), DropSpot::Under(one)] {
            assert_eq!(f.drop(lead, spot), Ok(false), "a chat cannot go into its own family");
        }
        f.controller.set_max_subagents(2).unwrap();
        refused(&mut f, solo, DropSpot::Under(lead), "Already has 2 subagents (limit 2)");
        assert!(f.drop(one, DropSpot::After(f.two)).unwrap(), "a full family can be reordered");
        assert!(f.drop(one, DropSpot::Before(f.two)).unwrap());
        assert_eq!(f.controller.threads(), before);

        f.controller.mark_agent_created(solo);
        refused(
            &mut f,
            one,
            DropSpot::Under(solo),
            "Created by an agent, so it cannot have subagents",
        );
        let gone = f.dir.path().join("gone");
        let missing = workspace_missing_message(&gone);
        refused(&mut f, solo, DropSpot::Project(gone), &missing);
    }

    #[test]
    fn a_running_chat_changes_parent_but_not_project() {
        let mut f = fixture();
        let beta = f.dir.path().join("beta");
        f.controller.test_mark_running(f.one);
        let reason = |f: &Fixture, id| {
            f.controller.plan_move(id, DropSpot::Project(beta.clone())).unwrap_err()
        };
        assert_eq!(reason(&f, f.one), "Stop the running turn first");
        assert_eq!(reason(&f, f.lead), "Stop its running subagents first");
        assert!(f.drop(f.one, DropSpot::Under(f.solo)).unwrap());
        assert_eq!(f.list(), "lead(two) solo(one) far");
        assert_eq!(f.controller.thread(f.one).unwrap().status, ThreadStatus::Running);
    }

    #[test]
    fn a_family_changes_project_together() {
        let mut f = fixture();
        let beta = f.dir.path().join("beta");
        assert!(f.drop(f.lead, DropSpot::Before(f.far)).unwrap());
        assert_eq!(f.list(), "solo lead(one two) far");
        for id in [f.lead, f.one, f.two] {
            let thread = f.controller.thread(id).unwrap();
            assert_eq!(thread.workspace, beta);
            assert!(thread.handoff.is_none(), "there is no conversation to carry");
        }
        // Under a chat of another project the workspace follows the parent.
        assert!(f.drop(f.two, DropSpot::Under(f.solo)).unwrap());
        assert_eq!(f.controller.thread(f.two).unwrap().workspace, f.dir.path().join("alpha"));
    }

    #[test]
    fn a_new_parent_is_reported_to_the_old_and_the_new_parent() {
        let mut f = fixture();
        // Paused parents keep their updates readable in the queue.
        for id in [f.lead, f.solo, f.far] {
            f.controller.chat.thread_mut(id).unwrap().dispatch_paused = true;
        }
        let one = f.one.get();
        let take = |f: &mut Fixture| {
            [f.lead, f.solo, f.far].map(|id| {
                let queue = std::mem::take(&mut f.controller.chat.thread_mut(id).unwrap().queue);
                assert!(queue.iter().all(|entry| entry.host) && queue.len() <= 1);
                let text = queue.into_iter().map(|entry| entry.text).collect::<String>();
                assert!(text.is_empty() || text.starts_with("[Akerflux] Subagent update:\n- #"));
                let mut line = text.lines().nth(1).unwrap_or_default().to_owned();
                line.truncate(line.find(", and you get").unwrap_or(line.len()));
                line
            })
        };
        let left = |place: &str| {
            format!(
                "- #{one} \"one\" (codex): the user moved it out of this chat to {place}. \
                 It is no longer your subagent"
            )
        };
        let joined = |place: &str| {
            format!(
                "- #{one} \"one\" (codex): the user moved it into this chat from {place}. \
                 It is now your subagent"
            )
        };
        let none = String::new;

        // Another place in the same family, and a family that changes project.
        assert!(f.drop(f.one, DropSpot::After(f.two)).unwrap());
        assert!(f.drop(f.lead, DropSpot::Before(f.far)).unwrap());
        assert!(f.drop(f.lead, DropSpot::Before(f.solo)).unwrap());
        assert_eq!(take(&mut f), [none(), none(), none()]);

        assert!(f.drop(f.one, DropSpot::Under(f.solo)).unwrap());
        assert_eq!(
            take(&mut f),
            [left("another parent chat"), joined("another parent chat"), none()]
        );
        assert!(f.drop(f.one, DropSpot::After(f.lead)).unwrap());
        assert_eq!(take(&mut f), [none(), left("the top level"), none()]);
        // Under a parent of another project.
        assert!(f.drop(f.one, DropSpot::Under(f.far)).unwrap());
        assert_eq!(take(&mut f), [none(), none(), joined("the top level")]);
        f.controller.set_max_subagents(1).unwrap();
        assert!(f.drop(f.one, DropSpot::Under(f.lead)).is_err());
        assert_eq!(take(&mut f), [none(), none(), none()], "a refused drop is not reported");

        // Moves that wait together arrive as one update.
        f.controller.set_max_subagents(5).unwrap();
        assert!(f.drop(f.one, DropSpot::Under(f.lead)).unwrap());
        assert!(f.drop(f.two, DropSpot::Before(f.lead)).unwrap());
        let queue = &f.controller.thread(f.lead).unwrap().queue;
        assert_eq!((queue.len(), queue[0].text.matches("the user moved it").count()), (1, 2));
    }

    #[test]
    fn an_older_store_starts_its_custom_order_from_the_date_order() {
        let mut f = fixture();
        for (id, day) in [(f.far, 3), (f.solo, 9), (f.lead, 5), (f.one, 1), (f.two, 8)] {
            let date = format!("2026-12-0{day}T10:00:00Z").parse().unwrap();
            f.controller.chat.thread_mut(id).unwrap().updated_at = Some(date);
        }
        f.controller.touch();
        assert!(f.controller.save().unwrap());
        let path = f.dir.path().join("state.json");
        let open = |sort: &str, ascending: bool| {
            let mut state: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let ui = state["ui"].as_object_mut().unwrap();
            ui.remove("thread_sort_version");
            let list = serde_json::json!({ "sort_by": sort, "ascending": ascending });
            ui.insert("thread_list".into(), list);
            std::fs::write(&path, state.to_string()).unwrap();
            Controller::load(Some(Store::new(&path)), launch())
        };
        let sort = |controller: &Controller| controller.ui_settings().thread_list.sort_by;
        assert_eq!(sort(&open("chat_name", false)), ThreadSortBy::ChatName);
        assert_eq!(sort(&open("date", true)), ThreadSortBy::Date);
        f.controller = open("date", false);
        assert_eq!(sort(&f.controller), ThreadSortBy::Custom);
        assert_eq!(f.list(), "solo lead(one two) far");

        // Date chosen after the update stays.
        f.sort(ThreadSortBy::Date);
        let mut settings = f.controller.ui_settings().clone();
        settings.thread_list.ascending = false;
        f.controller.set_ui_settings(settings);
        assert!(f.controller.save().unwrap());
        let reopened = Controller::load(Some(Store::new(&path)), launch());
        assert_eq!(sort(&reopened), ThreadSortBy::Date);
    }
}
