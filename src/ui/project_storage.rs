//! The Roles, Notes and `.akerflux` tabs in the settings of a folder.

use super::{ProjectItem, ProjectSettingsModel};
use crate::app::{Controller, SettingsScope, Setup};
use crate::project_storage::{Group, Origin, Review, Role, split_roles};
use crate::store::ProjectSettings;
use std::path::PathBuf;

pub(super) const ROLES: i32 = 4;
pub(super) const NOTES: i32 = 5;
pub(super) const SHARED: i32 = 6;

pub(super) fn project(scope: &SettingsScope) -> Result<PathBuf, String> {
    match scope {
        SettingsScope::Folder(folder) => Ok(ProjectSettings::workspace_key(folder)),
        _ => Err("Only a folder has roles and notes.".into()),
    }
}

pub(super) fn rows(
    ui: &ProjectSettingsModel,
    control: &Controller,
    scope: &SettingsScope,
) -> Result<Vec<ProjectItem>, String> {
    let contents = control.project_contents(&project(scope)?);
    ui.set_shared_allowed(contents.allowed);
    let item = |id: &str, description: String, origin: Origin| ProjectItem {
        id: id.into(),
        name: id.into(),
        description: description.into(),
        origin: origin.label().into(),
        enabled: true,
        local: origin == Origin::Profile,
    };
    let first_line = |text: &str| match text.lines().next() {
        Some(line) => format!(" · {line}"),
        None => String::new(),
    };
    let groups = contents.groups.iter().map(|group| {
        let description = format!("{}{}", group.roles.join(", "), first_line(&group.text));
        item(&group.name, description, group.origin)
    });
    ui.set_role_groups(slint::ModelRc::new(slint::VecModel::from(groups.collect::<Vec<_>>())));
    Ok(match ui.get_tab() {
        ROLES => contents
            .roles
            .iter()
            .map(|role| {
                let description = format!("{}{}", role.setup(), first_line(&role.rules));
                item(&role.name, description, role.origin)
            })
            .collect(),
        NOTES => {
            contents.notes.iter().map(|note| item(&note.text, String::new(), note.origin)).collect()
        }
        _ => contents
            .files
            .iter()
            .map(|file| {
                let state = match file.review {
                    Review::InUse => "In use".into(),
                    Review::New => "New. Not used until you approve it.".into(),
                    Review::Changed => {
                        "Changed since you approved it. Not used until you approve it again.".into()
                    }
                    Review::Unusable => {
                        format!("Not usable: {}.", file.problem.as_deref().unwrap_or_default())
                    }
                };
                ProjectItem {
                    enabled: file.review != Review::Unusable,
                    local: false,
                    ..item(&file.file, state, Origin::Project)
                }
            })
            .collect(),
    })
}

/// Opens the editor, or the review of a shared file.
pub(super) fn edit(
    ui: &ProjectSettingsModel,
    control: &Controller,
    scope: &SettingsScope,
    id: &str,
) -> Result<(), String> {
    let contents = control.project_contents(&project(scope)?);
    ui.set_edit_id(id.into());
    match ui.get_tab() {
        SHARED => {
            let file = contents.files.iter().find(|file| file.file == id);
            let file = file.ok_or("The file does not exist any more.")?;
            ui.set_content(file.text.as_str().into());
            ui.set_review_hash(file.hash.as_str().into());
            ui.set_enabled(matches!(file.review, Review::New | Review::Changed));
        }
        ROLES if contents.group(id).is_some() => {
            let group = contents.group(id).ok_or("The group does not exist any more.")?;
            ui.set_group_editor(true);
            ui.set_name(id.into());
            ui.set_members(group.roles.join(", ").into());
            ui.set_content(group.text.as_str().into());
        }
        ROLES => {
            let role = contents.role(id);
            ui.set_group_editor(false);
            let text = |value: Option<&String>| value.map(String::as_str).unwrap_or_default().into();
            ui.set_name(id.into());
            ui.set_connector(text(role.map(|role| &role.connector)));
            ui.set_model(text(role.and_then(|role| role.model.as_ref())));
            ui.set_effort(text(role.and_then(|role| role.effort.as_ref())));
            ui.set_content(text(role.map(|role| &role.rules)));
        }
        _ => ui.set_content("".into()),
    }
    ui.set_editor(true);
    Ok(())
}

pub(super) fn add_group(ui: &ProjectSettingsModel) {
    ui.set_edit_id("".into());
    ui.set_name("".into());
    ui.set_members("".into());
    ui.set_content("".into());
    ui.set_group_editor(true);
    ui.set_editor(true);
}

/// Asks before a role or group goes away. What names it then has a gap.
pub(super) fn ask_remove(
    ui: &ProjectSettingsModel,
    control: &Controller,
    scope: &SettingsScope,
    id: &str,
) -> Result<(), String> {
    ui.set_delete_text(match control.setup_uses(&project(scope)?, id)? {
        Some(uses) => format!("{id} is in {uses}. Delete it?").into(),
        None => format!("Delete {id}?").into(),
    });
    ui.set_delete_id(id.into());
    Ok(())
}

/// Saves the role or note in the editor, or approves the text on screen.
pub(super) fn save(
    ui: &ProjectSettingsModel,
    control: &mut Controller,
    scope: &SettingsScope,
) -> Result<(), String> {
    let project = project(scope)?;
    let old = ui.get_edit_id();
    match ui.get_tab() {
        SHARED => {
            control.project_storage().approve(&project, &old, &ui.get_review_hash())?;
        }
        ROLES => {
            let optional = |text: slint::SharedString| {
                Some(text.trim().to_owned()).filter(|text| !text.is_empty())
            };
            let name = ui.get_name().trim().to_owned();
            let setup = if ui.get_group_editor() {
                Setup::Group(Group {
                    name,
                    roles: split_roles(&ui.get_members()),
                    text: ui.get_content().trim().to_owned(),
                    origin: Origin::Profile,
                })
            } else {
                Setup::Role(Role {
                    name,
                    connector: ui.get_connector().trim().to_owned(),
                    model: optional(ui.get_model()),
                    effort: optional(ui.get_effort()),
                    rules: ui.get_content().trim().to_owned(),
                    origin: Origin::Profile,
                })
            };
            control.save_setup(&project, &setup, &old)?;
        }
        _ => control.project_storage().add_note(&project, &ui.get_content())?,
    }
    ui.set_editor(false);
    ui.set_content("".into());
    Ok(())
}

pub(super) fn remove(
    ui: &ProjectSettingsModel,
    control: &mut Controller,
    scope: &SettingsScope,
    id: &str,
) -> Result<(), String> {
    let project = project(scope)?;
    if ui.get_tab() == ROLES {
        control.remove_setup(&project, id)?;
    } else {
        control.project_storage().remove_note(&project, id)?;
    }
    ui.set_editor(false);
    ui.set_delete_id("".into());
    Ok(())
}

pub(super) fn allow(
    control: &mut Controller,
    scope: &SettingsScope,
    allowed: bool,
) -> Result<(), String> {
    control.project_storage().allow(&project(scope)?, allowed)
}
