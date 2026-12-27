use super::{AppWindow, ThreadChildren, ThreadDrag, ThreadGroup};
use crate::agents::AgentId;
use crate::app::Controller;
use crate::domain::{Thread, ThreadId};
use crate::store::{ProjectSettings, ThreadListSettings, ThreadSortBy};
use chrono::{DateTime, Utc};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The folder name of a project, capitalized.
pub(super) fn project_title(folder: &Path) -> String {
    let title = folder.file_name().map_or_else(
        || folder.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    title.chars().next().map_or_else(String::new, |initial| {
        initial.to_uppercase().chain(title.chars().skip(1)).collect()
    })
}

#[derive(PartialEq, Eq)]
struct Entry {
    id: ThreadId,
    title: String,
    folder: PathBuf,
    agent: AgentId,
    agent_name: String,
    updated_at: Option<DateTime<Utc>>,
    parent: Option<ThreadId>,
}

impl From<&Thread> for Entry {
    fn from(thread: &Thread) -> Self {
        Self {
            id: thread.id,
            title: thread.title.clone(),
            folder: thread.workspace.clone(),
            agent: thread.agent,
            agent_name: thread.agent.display_name().to_owned(),
            updated_at: thread.updated_at,
            parent: thread.subagent.as_ref().map(|child| child.parent),
        }
    }
}

#[derive(Default)]
pub(super) struct ThreadList {
    entries: Vec<Entry>,
    settings: ThreadListSettings,
    collapsed: BTreeSet<String>,
    query: String,
}

impl ThreadList {
    pub(super) fn sync(&mut self, ui: &AppWindow, controller: &Controller) {
        // New rows would replace the one that holds the pointer.
        if ui.global::<ThreadDrag>().get_active() {
            return;
        }
        let ui_settings = controller.ui_settings();
        let settings = ui_settings.thread_list;
        let collapsed = &ui_settings.collapsed_thread_groups;
        let entries = controller
            .threads()
            .iter()
            .map(|thread| {
                let mut entry = Entry::from(thread);
                entry.agent_name = controller.agent_settings().name(thread.agent).to_owned();
                entry
            })
            .collect::<Vec<_>>();
        let query = ui.get_thread_query().trim().to_lowercase();
        if self.entries == entries
            && self.settings == settings
            && self.query == query
            && &self.collapsed == collapsed
        {
            return;
        }
        let matching = |entry: &Entry| {
            query.is_empty()
                || format!(
                    "{} {} {}",
                    entry.title,
                    entry.agent_name,
                    entry.agent.display_name()
                )
                .to_lowercase()
                .contains(&query)
        };
        let mut children = BTreeMap::<ThreadId, Vec<i32>>::new();
        for (index, entry) in entries.iter().enumerate().rev() {
            if let Some(parent) = entry.parent {
                children.entry(parent).or_default().push(index as i32);
            }
        }
        if settings.sort_by != ThreadSortBy::Custom {
            // Subagents keep the order they were created in.
            for rows in children.values_mut() {
                rows.sort_by_key(|index| entries[*index as usize].id);
            }
        }
        let mut children_model = Vec::with_capacity(entries.len());
        let mut groups = BTreeMap::<PathBuf, Vec<(usize, String)>>::new();
        for (index, entry) in entries.iter().enumerate() {
            let matches = matching(entry);
            let rows = children
                .remove(&entry.id)
                .unwrap_or_default()
                .into_iter()
                .filter(|child| matches || matching(&entries[*child as usize]))
                .collect::<Vec<_>>();
            let has_matching_children = !rows.is_empty();
            children_model.push(ThreadChildren {
                rows: ModelRc::new(VecModel::from(rows)),
            });
            if entry.parent.is_some() || !matches && !has_matching_children {
                continue;
            }
            let title = entry.title.to_lowercase();
            let group = ProjectSettings::workspace_key(&entry.folder);
            groups.entry(group).or_default().push((index, title));
        }
        let groups = groups
            .into_iter()
            .map(|(group, mut rows)| {
                rows.sort_by(|(left, left_title), (right, right_title)| {
                    let order = match settings.sort_by {
                        ThreadSortBy::Custom => return left.cmp(right),
                        ThreadSortBy::ChatName => left_title.cmp(right_title),
                        ThreadSortBy::Date => {
                            match (entries[*left].updated_at, entries[*right].updated_at) {
                                (Some(left), Some(right)) => left.cmp(&right),
                                (None, Some(_)) => return Ordering::Greater,
                                (Some(_), None) => return Ordering::Less,
                                (None, None) => Ordering::Equal,
                            }
                        }
                    };
                    let order = if settings.ascending {
                        order
                    } else {
                        order.reverse()
                    };
                    order.then_with(|| left.cmp(right))
                });
                let path = group.display().to_string();
                let key = format!("folder:{path}");
                ThreadGroup {
                    collapsed: collapsed.contains(&key),
                    key: key.into(),
                    title: project_title(&group).into(),
                    path: path.into(),
                    rows: ModelRc::new(VecModel::from(
                        rows.into_iter()
                            .map(|(index, _)| index as i32)
                            .collect::<Vec<_>>(),
                    )),
                }
            })
            .collect::<Vec<_>>();
        ui.set_thread_groups(ModelRc::new(VecModel::from(groups)));
        ui.set_thread_children(ModelRc::new(VecModel::from(children_model)));
        self.entries = entries;
        self.settings = settings;
        self.collapsed.clone_from(collapsed);
        self.query = query;
    }
}
