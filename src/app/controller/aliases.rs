//! Connects the shared aliases to the chats that see them.

use super::*;
use crate::aliases::{Alias, AliasStore, ChatPlace, install_command};
use crate::store::ProjectSettings;

/// The aliases and the chats they were last linked for.
#[derive(Default)]
pub(super) struct SharedAliases {
    store: AliasStore,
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
        }
        match install_command(&commands, executable) {
            Ok(()) => self.aliases.command = Some(commands),
            Err(error) => eprintln!("[aliases] could not install af: {error}"),
        }
    }

    pub(super) fn alias_command_dir(&self) -> Option<&Path> {
        self.aliases.command.as_deref()
    }

    #[must_use]
    pub fn aliases(&self) -> &AliasStore {
        &self.aliases.store
    }

    fn chat_place(thread: &Thread) -> ChatPlace {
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
        self.aliases.store.set(alias, &chats)
    }

    /// Removes the chosen aliases of a project and returns how many there were.
    pub fn remove_aliases(
        &mut self,
        project: &Path,
        chosen: impl Fn(&Alias) -> bool,
    ) -> Result<usize, String> {
        let chats = self.chat_places();
        self.aliases.store.remove(project, chosen, &chats)
    }

    /// Follows chats that were added, deleted or moved since the last call.
    pub fn refresh_aliases(&mut self) {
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
