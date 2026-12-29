//! The server's answers to a window's [`Call`]s about stores, files and
//! repositories. Calls that need approvals or the profile are answered by the
//! API server.

use super::*;
use crate::desktop_sync::Call;
use serde_json::Value;

impl Controller {
    pub(crate) fn execute_call(&mut self, call: Call) -> Result<Value, String> {
        fn json<T: Serialize>(value: T) -> Result<Value, String> {
            serde_json::to_value(value).map_err(|error| error.to_string())
        }
        match call {
            Call::IssueList { project } => json(self.issues.list(&project, &mut crate::issues::Cache::new())?),
            Call::IssueRead { project, id } => json(self.issues.read(&project, id)?),
            Call::IssueBoard { project } => json(self.issues.board(&project)?),
            Call::IssueCreate { project, change } => {
                json(self.create_issue_for_user(&project, &change)?)
            }
            Call::IssueRemove { project, id } => json(self.remove_issue_for_user(&project, id)?),
            Call::IssueSetBoard { project, board, by_user } => {
                json(self.set_issue_board(&project, board, by_user, None)?)
            }
            Call::IssueConfigure { project, enabled, folder, by_user } => json(
                self.change_issues(|store| store.configure(&project, enabled, folder.as_deref(), by_user))?,
            ),
            Call::IssueSetCategoryExecutors { project, category, list, by_user } => json(
                self.change_issues(|store| store.set_category_executors(&project, &category, list, by_user))?,
            ),
            Call::Contents { project } => json(self.project_contents(&project)),
            Call::Models { refresh } => json(self.model_listings(refresh)?),
            Call::RefreshModels { connectors } => json(self.refresh_models(&connectors)?),
            Call::StorageApprove { project, file, hash } => {
                self.changed_storage(|storage| storage.approve(&project, &file, &hash))
            }
            Call::StorageAddNote { project, note } => self.changed_storage(|storage| storage.add_note(&project, &note)),
            Call::StorageRemoveNote { project, beginning } => {
                self.changed_storage(|storage| storage.remove_note(&project, &beginning))
            }
            Call::StorageAllow { project, allowed } => {
                self.changed_storage(|storage| storage.allow(&project, allowed))
            }
            Call::StorageSetMainWritable { project, writable } => {
                self.changed_storage(|storage| storage.set_main_writable(&project, writable))
            }
            Call::SetupUses { project, name } => json(self.setup_uses(&project, &name)?),
            Call::Resolve { program } => json(crate::agents::resolve(&program)),
            Call::Folder { path } => json(std::fs::canonicalize(&path).ok().filter(|path| path.is_dir())),
            Call::Folders { path } => json(crate::server_files::list_folders(&path)?),
            Call::Locate { workspace, path } => json(crate::server_files::locate(&workspace, &path)?),
            Call::FileLink { workspace, git_root, path, line } => json(crate::server_files::linked_file_wire(
                &workspace,
                git_root.as_deref(),
                &path,
                line,
            )?),
            Call::ReadFile { path, offset, limit } => json(crate::server_files::read_file(&path, offset, limit)?),
            Call::ReadTail { path, end, limit } => json(crate::server_files::read_tail(&path, end, limit)?),
            Call::Git { workspace, op: crate::git_panel::RemoteOp::Execute { action } } => {
                let repository = crate::git_panel::Repository::open(&workspace)?;
                let (message, receipt) = repository.execute_reporting_push(action)?;
                if let Some(receipt) = receipt {
                    self.record_main_push(repository.root(), &receipt, None)
                        .map_err(|error| format!("{message} Could not record the push: {error}"))?;
                }
                json(message)
            }
            Call::Git { workspace, op } => crate::git_panel::Repository::serve(&workspace, op),
            Call::Scripts { op } => {
                let profile = self.profile_dir().ok_or("The profile store is not configured for scripts.")?;
                let result = crate::scripts::ScriptStore::new(profile).serve(op);
                self.script_revision = self.script_revision.wrapping_add(1);
                self.touch();
                json(result)
            }
            Call::Upload { .. }
            | Call::UploadMore { .. }
            | Call::ServerStartup
            | Call::ChooseServerStartup { .. }
            | Call::ChatPermissions { .. }
            | Call::SetChatRule { .. }
            | Call::ApplyChatRules { .. }
            | Call::PermissionPresets
            | Call::SavePermissionPresets { .. }
            | Call::UsageLimits { .. }
            | Call::SuggestCommit { .. }
            | Call::ConnectorCheck { .. }
            | Call::ConnectorCandidates { .. } => Err("the API server answers this call".into()),
        }
    }

    /// Changes the project storage for a window and lets every window follow.
    fn changed_storage<T: Serialize>(
        &mut self,
        change: impl FnOnce(&mut crate::project_storage::ProjectStorage) -> Result<T, String>,
    ) -> Result<Value, String> {
        let value = change(&mut self.storage)?;
        self.storage_changed();
        serde_json::to_value(value).map_err(|error| error.to_string())
    }

    /// Lets every window read the project storage again.
    pub(super) fn storage_changed(&mut self) {
        self.storage_revision = self.storage_revision.wrapping_add(1);
        self.touch();
    }
}
