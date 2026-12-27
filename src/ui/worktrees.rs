//! The Worktrees tab in the settings of a folder.

use super::project_storage::project;
use super::{ProjectItem, ProjectSettingsModel};
use crate::app::{Controller, SettingsScope};
use crate::worktrees::{CLEAN_AFTER_DAYS, size_text};

pub(super) const WORKTREES: i32 = 7;

fn last_used(updated_at: Option<chrono::DateTime<chrono::Utc>>) -> String {
    let Some(at) = updated_at else { return String::new() };
    match (chrono::Utc::now() - at).num_days() {
        ..=0 => " · last used today".into(),
        1 => " · last used yesterday".into(),
        days => format!(" · last used {days} days ago"),
    }
}

pub(super) fn rows(
    ui: &ProjectSettingsModel,
    control: &Controller,
    scope: &SettingsScope,
) -> Result<Vec<ProjectItem>, String> {
    let project = project(scope)?;
    show_build_folders(ui, control, &project)?;
    ui.set_main_read_only(control.project_contents(&project).main_writable == Some(false));
    let rows = control.project_worktrees(&project).into_iter().map(|(row, chat)| {
        let origin = chat.map_or_else(
            || "chat deleted".into(),
            |chat| format!("#{} {}", chat.id.get(), chat.title),
        );
        let used = last_used(chat.and_then(|chat| chat.updated_at));
        ProjectItem {
            id: row.name.as_str().into(),
            name: row.name.as_str().into(),
            description: format!("{}{used}", row.status()).into(),
            origin: origin.into(),
            enabled: !row.is_busy(),
            local: false,
        }
    });
    Ok(rows.collect())
}

fn show_build_folders(
    ui: &ProjectSettingsModel,
    control: &Controller,
    project: &std::path::Path,
) -> Result<(), String> {
    let cleaning = control.worktrees()?.cleaning(project);
    let size = size_text(cleaning.folders.iter().map(|folder| folder.bytes).sum());
    let waits = !cleaning.busy && !cleaning.removed && !cleaning.folders.is_empty();
    ui.set_builds_size(if waits { size.as_str().into() } else { "".into() });
    let text = match (cleaning.busy, cleaning.days, cleaning.folders.is_empty()) {
        (true, ..) => "Looking for old build folders…".into(),
        (_, 0, _) => format!(
            "Build folders use most of the space. Akerflux can list those that are unused for {CLEAN_AFTER_DAYS} days. They can be built again."
        ),
        (_, days, true) => format!("No build folder is unused for {days} days."),
        _ if cleaning.removed => format!("{size} deleted."),
        _ => {
            let folders = cleaning.folders.iter().map(|folder| {
                format!(
                    "{} · {} · unused for {} days",
                    folder.path.display(),
                    size_text(folder.bytes),
                    folder.unused_days
                )
            });
            folders.collect::<Vec<_>>().join("\n")
        }
    };
    let problem = cleaning.problem.map(|problem| format!("\n{problem}")).unwrap_or_default();
    ui.set_builds_text(format!("{text}{problem}").into());
    Ok(())
}

/// Asks before a removal. The answer counts for the state shown here only.
pub(super) fn ask(
    ui: &ProjectSettingsModel,
    control: &Controller,
    scope: &SettingsScope,
    name: &str,
) -> Result<(), String> {
    let rows = control.worktrees()?.in_project(&project(scope)?);
    let row = rows.iter().find(|row| row.name == name).ok_or("The worktree is gone.")?;
    ui.set_review_hash(row.risk().into());
    ui.set_content(
        if row.risk().is_empty() {
            format!("Remove {name}?")
        } else {
            format!("Remove {name} and lose {}?", row.status())
        }
        .into(),
    );
    ui.set_delete_id(name.into());
    Ok(())
}

pub(super) fn remove(
    ui: &ProjectSettingsModel,
    control: &mut Controller,
    scope: &SettingsScope,
    name: &str,
) -> Result<(), String> {
    let accepted = ui.get_review_hash().to_string();
    ui.set_delete_id("".into());
    ui.set_content("".into());
    let accepted = (!accepted.is_empty()).then_some(accepted);
    control.remove_worktree(&project(scope)?, name, accepted)
}

pub(super) fn protect(
    control: &mut Controller,
    scope: &SettingsScope,
    on: bool,
) -> Result<(), String> {
    control.project_storage().set_main_writable(&project(scope)?, !on)
}

pub(super) fn clean(
    control: &Controller,
    scope: &SettingsScope,
    remove: bool,
) -> Result<(), String> {
    control.worktrees()?.clean(&project(scope)?, CLEAN_AFTER_DAYS, remove);
    Ok(())
}
