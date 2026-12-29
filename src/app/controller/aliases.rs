//! Connects the shared aliases to the chats that see them.

use super::*;
use crate::aliases::{Alias, AliasStore, AliasValue, Audience, ChatPlace, install_command};
use crate::project_storage::{Origin, Role};
use crate::store::ProjectSettings;

/// The aliases and the chats they were last linked for.
#[derive(Default)]
pub(super) struct SharedAliases {
    pub(super) store: AliasStore,
    /// Folder of the `af` command, for the PATH of the adapters.
    command: Option<PathBuf>,
    revision: Option<u64>,
    linked: Vec<(ThreadId, Option<ThreadId>, PathBuf)>,
}

impl Controller {
    /// Keeps aliases in the profile from now on and offers `executable` to
    /// agents as `af`.
    pub fn open_aliases(&mut self, profile: &crate::api::Profile, executable: &Path) {
        let (root, commands) = (&*profile.projects_dir(), profile.command_dir());
        if self.aliases.store.root() != Some(root) {
            match AliasStore::open(root) {
                Ok(store) => self.aliases.store = store,
                Err(error) => {
                    eprintln!("[aliases] {error}");
                    return;
                }
            }
            self.aliases.revision = None;
            self.open_storage(root);
            self.roles_from_aliases();
        }
        match install_command(&commands, executable) {
            Ok(()) => self.aliases.command = Some(commands),
            Err(error) => eprintln!("[aliases] could not install af: {error}"),
        }
    }

    /// Roles replaced the aliases for agents. Those from before become roles
    /// without rules, unless a role had the name already.
    fn roles_from_aliases(&mut self) {
        let mut found = self.aliases.store.agents().into_iter().cloned().collect::<Vec<_>>();
        // The one that most chats saw keeps its name, then the newest.
        found.sort_by_key(|alias| {
            (alias.audience != Audience::Project, std::cmp::Reverse(alias.set_at))
        });
        let mut made = Vec::<(PathBuf, String)>::new();
        for alias in found {
            let AliasValue::Agent { connector, model, effort } = &alias.value else { continue };
            // A role name has no dots.
            let name = alias.name.replace('.', "-");
            let contents = self.project_contents(&alias.project);
            let is_ours = |name: &str| {
                made.iter().any(|(project, made)| *project == alias.project && made == name)
            };
            let mut role = Role {
                name: name.clone(),
                setups: vec![crate::project_storage::ModelSetup {
                    connector: connector.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                }],
                rules: String::new(),
                origin: Origin::Profile,
            };
            let mut result = Ok(());
            if contents.role(&name).is_none_or(|_| is_ours(&name)) {
                // Chats could have different setups under one name.
                let names = (1..).map(|number| match number {
                    1 => name.clone(),
                    _ => format!("{name}-{number}"),
                });
                let free = |name: &String| match contents.role(name) {
                    Some(known) => is_ours(name) && known.setup() == role.setup(),
                    None => contents.group(name).is_none(),
                };
                role.name = names.into_iter().find(free).unwrap_or_default();
                result = self.storage.set_role(&alias.project, &role);
            }
            let result = result.and_then(|()| {
                made.push((alias.project.clone(), role.name));
                self.remove_aliases(&alias.project, |other| *other == alias)
            });
            if let Err(error) = result {
                // It stays in the file for the next start.
                eprintln!("[aliases] `{}` did not become a role: {error}", alias.name);
            }
        }
    }

    pub(crate) fn ensure_agent_scripts_dir(&mut self, project: &Path) -> Result<Option<PathBuf>, String> {
        self.aliases.store.ensure_agent_scripts_dir(project)
    }

    pub(super) fn alias_command_dir(&self) -> Option<&Path> {
        self.aliases.command.as_deref()
    }

    #[must_use]
    pub fn aliases(&self) -> &AliasStore {
        &self.aliases.store
    }

    pub(super) fn chat_place(thread: &Thread) -> ChatPlace {
        ChatPlace {
            id: thread.id,
            parent: thread.subagent.as_ref().map(|child| child.parent),
            project: ProjectSettings::workspace_key(&thread.workspace),
        }
    }

    #[must_use]
    pub fn chat_place_of(&self, id: ThreadId) -> Option<ChatPlace> {
        self.chat.thread(id).map(Self::chat_place)
    }

    fn chat_places(&self) -> Vec<ChatPlace> {
        self.chat.threads.iter().map(Self::chat_place).collect()
    }

    pub fn set_alias(&mut self, alias: Alias) -> Result<(), String> {
        let chats = self.chat_places();
        self.aliases.store.refresh(&chats)?;
        self.aliases.store.set(alias, &chats)?;
        // Aliases travel to windows with the settings, sent after a touch.
        self.touch();
        Ok(())
    }

    pub(crate) fn replace_suggested_alias(
        &mut self,
        previous: &Alias,
        value: AliasValue,
        set_at: u64,
        changed_by: ThreadId,
    ) -> Result<Alias, String> {
        let chats = self.chat_places();
        let alias = self
            .aliases
            .store
            .replace_value(previous, value, set_at, &chats)?;
        if let Some(owner) = previous.owner.filter(|owner| *owner != changed_by)
            && self
                .chat_place_of(owner)
                .is_some_and(|place| place.project == previous.project)
        {
            self.notify_alias_owner(owner, changed_by, previous, &alias);
        }
        self.touch();
        Ok(alias)
    }

    fn notify_alias_owner(
        &mut self,
        owner: ThreadId,
        changed_by: ThreadId,
        previous: &Alias,
        current: &Alias,
    ) {
        let start = self.can_deliver_peer_update(owner);
        let ChatState { threads, ids, .. } = &mut self.chat;
        let Some(chat) = threads.iter_mut().find(|chat| chat.id == owner) else {
            return;
        };
        let body = |value: &AliasValue| {
            let prefix = if matches!(value, AliasValue::Command { .. }) {
                "$ "
            } else {
                ""
            };
            format!("{prefix}{}", value.text())
        };
        let text = format!(
            "[Akerflux] Chat #{} changed your shared alias `{}`.\nPrevious {}\n{}\nCurrent {}\n{}",
            changed_by.get(),
            previous.name,
            previous.value.kind(),
            body(&previous.value),
            current.value.kind(),
            body(&current.value)
        );
        if let HostPromptOutcome::Started(effect) =
            chat.deliver_host_prompt(ids, text, "", "", start)
        {
            self.dispatch(effect);
        }
    }

    /// Removes the chosen aliases of a project and returns how many there were.
    pub fn remove_aliases(
        &mut self,
        project: &Path,
        chosen: impl Fn(&Alias) -> bool,
    ) -> Result<usize, String> {
        if self.is_remote() {
            let names = self.aliases.store.in_project(project).into_iter()
                .filter(|alias| chosen(alias)).map(|alias| alias.name.clone()).collect();
            let command = crate::desktop_sync::Command::RemoveAliases { project: project.to_owned(), names };
            return self.fwd(command);
        }
        let chats = self.chat_places();
        let removed = self.aliases.store.remove(project, chosen, &chats)?;
        if removed > 0 {
            self.touch();
        }
        Ok(removed)
    }

    /// Follows chats that were added, deleted or moved since the last call.
    pub fn refresh_aliases(&mut self) {
        if self.is_remote() {
            return self.fwd_unit(crate::desktop_sync::Command::RefreshAliases);
        }
        let chats = self.chat_places();
        if let Err(error) = self.aliases.store.refresh(&chats) {
            eprintln!("[aliases] {error}");
        }
    }

    pub(super) fn poll_aliases(&mut self) {
        if self.aliases.store.root().is_none() || self.aliases.revision == Some(self.revision) {
            return;
        }
        self.aliases.revision = Some(self.revision);
        // The revision moves with every streamed word, the places rarely.
        let place = |thread: &Thread| {
            let parent = thread.subagent.as_ref().map(|child| child.parent);
            (thread.id, parent, thread.workspace.clone())
        };
        let same = self.aliases.linked.len() == self.chat.threads.len()
            && self.aliases.linked.iter().zip(&self.chat.threads).all(|(old, thread)| {
                old.0 == thread.id
                    && old.1 == thread.subagent.as_ref().map(|child| child.parent)
                    && old.2 == thread.workspace
            });
        if !same {
            self.aliases.linked = self.chat.threads.iter().map(place).collect();
            self.refresh_aliases();
        }
    }
}
