use super::{AppWindow, ChatPermissionsModel, Shared};
use crate::{api::ApiServer, app::Controller};
use slint::ComponentHandle;

pub(super) fn sync_selection(ui: &AppWindow, controller: &Controller) {
    let model = ui.global::<ChatPermissionsModel>();
    if model.get_open()
        && controller
            .selection()
            .is_none_or(|id| id.to_string() != model.get_chat_id().as_str())
    {
        model.set_open(false);
    }
}

mod desktop {
    use super::super::approvals::safe_label;
    use super::*;
    use crate::api::approvals::{ApprovalGrant, ApprovalGrantStatus};
    use crate::api::catalog::{self, OperationSpec};
    use crate::domain::ThreadId;
    use crate::desktop_sync::{Call, ChatPermissionsView, call_as};
    use crate::store::{PermissionPreset, PermissionPresets, PermissionRule, PermissionRules};
    use crate::ui::{ChatCapabilityAction, ChatCapabilityGrant, ChatCapabilityGroup, NativePicker};
    use slint::{Model, ModelRc, VecModel};
    use std::{cell::RefCell, collections::HashSet, path::Path, rc::Rc};

    /// What the dialog shows: from the API server of this process, or from
    /// the window's server.
    /// The shared presets: in the profile of the window's own API server, as
    /// on main, or on the server of a window.
    fn load_presets(server: Option<&ApiServer>, control: &Controller) -> Result<PermissionPresets, String> {
        match server {
            Some(server) => PermissionPresets::load(&presets_file(server)),
            None => control.permission_presets(),
        }
    }

    fn save_presets(server: Option<&ApiServer>, control: &Controller, presets: &PermissionPresets) -> Result<(), String> {
        match server {
            Some(server) => presets.save(&presets_file(server)),
            None => control.save_permission_presets(presets),
        }
    }

    fn presets_file(server: &ApiServer) -> std::path::PathBuf {
        server.profile().configuration_dir().join(crate::store::PERMISSION_PRESETS_FILE)
    }

    fn view(server: Option<&ApiServer>, control: &Controller, id: ThreadId) -> Result<ChatPermissionsView, String> {
        let Some(server) = server else {
            let calls = control.server_calls().ok_or("Chat permissions need a server.")?;
            return call_as(&*calls, Call::ChatPermissions { thread: id });
        };
        let effective = catalog::grantable_operations()
            .iter()
            .map(|operation| {
                let rule = server.chat_rule(control, id, operation.id);
                let standing = server.chat_action_standing(control, id, operation.id);
                (operation.id.to_owned(), (rule, standing))
            })
            .collect();
        Ok(ChatPermissionsView {
            rules: server.chat_rules(control, id),
            effective,
            grants: grants_for_chat(server, control, id),
        })
    }

    fn set_rule(
        server: Option<&mut ApiServer>,
        control: &mut Controller,
        id: ThreadId,
        operation: &str,
        rule: PermissionRule,
    ) -> Result<(), String> {
        match server {
            Some(server) => server.set_chat_rule(control, id, operation, rule),
            None => {
                let calls = control.server_calls().ok_or("Chat permissions need a server.")?;
                call_as(&*calls, Call::SetChatRule { thread: id, operation: operation.to_owned(), rule })
            }
        }
    }

    fn apply_rules(
        server: Option<&mut ApiServer>,
        control: &mut Controller,
        id: ThreadId,
        rules: &PermissionRules,
    ) -> Result<(), String> {
        match server {
            Some(server) => server.apply_chat_rules(control, id, rules),
            None => {
                let calls = control.server_calls().ok_or("Chat permissions need a server.")?;
                call_as(&*calls, Call::ApplyChatRules { thread: id, rules: rules.clone() })
            }
        }
    }

    fn grants_for_chat(
        server: &ApiServer,
        control: &Controller,
        id: ThreadId,
    ) -> Vec<ApprovalGrant> {
        let Some(thread) = control.thread(id) else {
            return Vec::new();
        };
        let requester = thread.agent.as_str();
        let requests = server
            .approvals()
            .requests_for_identity(Some(id), &requester);
        let requests = requests
            .iter()
            .map(|request| request.id.as_str())
            .collect::<HashSet<_>>();
        server
            .approvals()
            .grants()
            .into_iter()
            .filter(|grant| {
                grant.status == ApprovalGrantStatus::Active
                    && grant.requester == requester
                    && requests.contains(grant.request_id.as_str())
            })
            .collect()
    }

    fn group(operation: &OperationSpec) -> &'static str {
        if operation.id.starts_with("subagents.") {
            "subagents"
        } else {
            operation.group
        }
    }

    fn refresh(
        ui: &AppWindow,
        server: Option<&ApiServer>,
        control: &Controller,
        id: ThreadId,
        draft: Option<&PermissionRules>,
    ) {
        let model = ui.global::<ChatPermissionsModel>();
        let shown = match view(server, control, id) {
            Ok(shown) => shown,
            Err(error) => {
                model.set_error(error.into());
                ChatPermissionsView::default()
            }
        };
        let Some(thread) = control
            .thread(id)
            .filter(|_| control.selection() == Some(id))
        else {
            model.set_open(false);
            return;
        };
        let expanded = model
            .get_groups()
            .iter()
            .filter(|group| group.expanded)
            .map(|group| group.id)
            .collect::<HashSet<_>>();
        let operations = catalog::grantable_operations();
        let local_rules = shown.rules.clone();
        let grants = shown.grants.clone();
        let mut group_ids = Vec::new();
        for operation in &operations {
            let group_id = group(operation);
            if !group_ids.contains(&group_id) {
                group_ids.push(group_id);
            }
        }
        let groups = group_ids
            .into_iter()
            .map(|group_id| {
                let actions = operations
                    .iter()
                    .filter(|operation| group(operation) == group_id)
                    .map(|operation| {
                        let rule = draft.unwrap_or(&local_rules).get(operation.id).copied().unwrap_or_default();
                        let (inherited, standing) =
                            shown.effective.get(operation.id).copied().unwrap_or_default();
                        let effective = if draft.is_some() { rule } else { inherited };
                        let state = match effective {
                            PermissionRule::Block => "Blocked",
                            PermissionRule::Ask => "Ask",
                            PermissionRule::Allow => "Allowed",
                            PermissionRule::Default if standing => "Allowed",
                            PermissionRule::Default => "Ask",
                        };
                        ChatCapabilityAction {
                            id: operation.id.into(),
                            summary: operation.summary.into(),
                            state: state.into(),
                            rule: rule_index(rule),
                        }
                    })
                    .collect::<Vec<_>>();
                let grants = grants
                    .iter()
                    .filter(|grant| {
                        catalog::operation(&grant.capability)
                            .map_or(group_id == "permissions", |entry| group(&entry) == group_id)
                    })
                    .map(|grant| {
                        let label = if grant.scope == "thread" || grant.scope == "live_session" {
                            grant.target.parse::<u64>().ok().map_or_else(
                                || safe_label(&grant.target, 120),
                                |target| {
                                    control.thread(ThreadId::new(target)).map_or_else(
                                        || format!("Deleted chat #{target}"),
                                        |thread| {
                                            format!(
                                                "{} · #{}",
                                                safe_label(&thread.title, 120),
                                                target
                                            )
                                        },
                                    )
                                },
                            )
                        } else {
                            safe_label(&grant.target, 120)
                        };
                        ChatCapabilityGrant {
                            id: grant.id.clone().into(),
                            label: format!("{} · {label}", safe_label(&grant.capability, 120))
                                .into(),
                        }
                    })
                    .collect::<Vec<_>>();
                ChatCapabilityGroup {
                    id: group_id.into(),
                    title: if group_id == "subagents" {
                        "Subagents"
                    } else {
                        catalog::group_label(group_id)
                    }
                    .into(),
                    expanded: draft.is_some()
                        || expanded.contains(group_id)
                        || (model.get_groups().row_count() == 0 && group_id == "threads"),
                    actions: ModelRc::new(VecModel::from(actions)),
                    grants: ModelRc::new(VecModel::from(grants)),
                }
            })
            .collect::<Vec<_>>();
        model.set_chat_id(id.to_string().into());
        model.set_chat_title(thread.title.clone().into());
        model.set_context(
            format!(
                "{} · {}",
                control.agent_settings().name(thread.agent),
                thread.workspace.display()
            )
            .into(),
        );
        model.set_groups(ModelRc::new(VecModel::from(groups)));
    }

    fn rule_index(rule: PermissionRule) -> i32 {
        match rule {
            PermissionRule::Default => 0,
            PermissionRule::Ask => 1,
            PermissionRule::Block => 2,
            PermissionRule::Allow => 3,
        }
    }

    #[derive(Default)]
    struct PresetEditor {
        library: Option<PermissionPresets>,
        draft: Option<(Option<usize>, PermissionRules)>,
    }

    impl PresetEditor {
        fn sync_options(&self, ui: &AppWindow) {
            let mut options = Vec::new();
            if let Some(library) = &self.library {
                options.extend(
                    library
                        .presets
                        .iter()
                        .map(|preset| safe_label(&preset.name, 32).into()),
                );
                options.push("New preset…".into());
            }
            ui.global::<ChatPermissionsModel>()
                .set_preset_options(ModelRc::new(VecModel::from(options)));
        }

        fn edit(&mut self, ui: &AppWindow, index: Option<usize>, preset: PermissionPreset) {
            self.draft = Some((index, preset.rules));
            let model = ui.global::<ChatPermissionsModel>();
            model.set_preset_name(preset.name.into());
            model.set_editing_preset(true);
        }

        fn action(
            &mut self,
            ui: &AppWindow,
            mut server: Option<&mut ApiServer>,
            control: &mut Controller,
            id: ThreadId,
            action: &str,
            picked: Option<&Path>,
        ) -> Result<(), String> {
            let model = ui.global::<ChatPermissionsModel>();
            if action == "cancel" {
                self.draft = None;
                model.set_editing_preset(false);
                model.set_confirming_delete(false);
                return Ok(());
            }
            let library = self
                .library
                .as_ref()
                .ok_or("The preset file could not be loaded.")?;
            let index = usize::try_from(model.get_preset_index()).ok();
            let selected =
                index.and_then(|index| library.presets.get(index).map(|preset| (index, preset)));
            let message = match action {
                "apply" => {
                    let (_, preset) = selected.ok_or("Choose a preset first.")?;
                    apply_rules(server.as_deref_mut(), control, id, &preset.rules)?;
                    format!("{} applied.", preset.name)
                }
                "edit" => {
                    let (index, preset) = selected.ok_or("Choose a preset first.")?;
                    self.edit(ui, Some(index), preset.clone());
                    return Ok(());
                }
                "confirm-delete" => {
                    let (_, preset) = selected.ok_or("Choose a preset first.")?;
                    model.set_confirming_delete(true);
                    format!("Delete {} from the shared presets?", preset.name)
                }
                "delete" => {
                    let (index, preset) = selected
                        .filter(|_| model.get_confirming_delete())
                        .ok_or("Confirm which preset to delete.")?;
                    let mut updated = library.clone();
                    updated.presets.remove(index);
                    save_presets(server.as_deref(), control, &updated)?;
                    let message = format!("{} deleted.", preset.name);
                    self.library = Some(updated);
                    model.set_preset_index(-1);
                    model.set_confirming_delete(false);
                    message
                }
                "save" => {
                    let (index, rules) = self.draft.as_ref().ok_or("Open a preset to edit it.")?;
                    let mut updated = library.clone();
                    let index = index.unwrap_or(updated.presets.len());
                    let preset = PermissionPreset {
                        name: model.get_preset_name().trim().to_owned(),
                        rules: rules.clone(),
                    };
                    let message = format!("{} saved.", preset.name);
                    if let Some(existing) = updated.presets.get_mut(index) {
                        *existing = preset;
                    } else {
                        updated.presets.push(preset);
                    }
                    save_presets(server.as_deref(), control, &updated)?;
                    self.library = Some(updated);
                    self.draft = None;
                    model.set_editing_preset(false);
                    model.set_preset_index(index as i32);
                    message
                }
                "import" => {
                    let Some(picked) = picked else { return Ok(()) };
                    let mut updated = library.clone();
                    let (added, skipped) = updated.import(picked)?;
                    save_presets(server.as_deref(), control, &updated)?;
                    self.library = Some(updated);
                    format!("Imported {added}. Skipped {skipped} with names already in use.")
                }
                "export" => {
                    let Some(picked) = picked else { return Ok(()) };
                    library.save(picked)?;
                    "Presets exported.".into()
                }
                _ => return Ok(()),
            };
            model.set_message(message.into());
            self.sync_options(ui);
            Ok(())
        }
    }

    pub(super) fn bind(
        ui: &AppWindow,
        controller: &Shared<Controller>,
        api: &Shared<Option<ApiServer>>,
    ) {
        let model = ui.global::<ChatPermissionsModel>();
        // A window that is a client of a server asks that server.
        model.set_available(api.borrow().is_some() || controller.borrow().is_remote());
        let editor = Rc::new(RefCell::new(PresetEditor::default()));
        let scope = || {
            (
                ui.as_weak(),
                controller.clone(),
                Rc::downgrade(api),
                editor.clone(),
            )
        };
        {
            let (weak, controller, api, editor) = scope();
            model.on_open_dialog(move || {
                let (Some(ui), Some(api)) = (weak.upgrade(), api.upgrade()) else {
                    return;
                };
                let (control, api) = (controller.borrow(), api.borrow());
                let Some(id) = control.selection() else {
                    return;
                };
                let model = ui.global::<ChatPermissionsModel>();
                let mut editor = editor.borrow_mut();
                editor.draft = None;
                model.set_error("".into());
                editor.library = match load_presets(api.as_ref(), &control) {
                    Ok(library) => Some(library),
                    Err(error) => {
                        model.set_error(error.into());
                        None
                    }
                };
                model.set_groups(ModelRc::default());
                model.set_editing_preset(false);
                model.set_confirming_delete(false);
                model.set_preset_index(-1);
                model.set_message("".into());
                editor.sync_options(&ui);
                refresh(&ui, api.as_ref(), &control, id, None);
                model.set_open(true);
            });
        }
        {
            let (weak, controller, api, editor) = scope();
            model.on_select_preset(move |index| {
                let (Some(ui), Some(api)) = (weak.upgrade(), api.upgrade()) else {
                    return;
                };
                let (control, host) = (controller.borrow(), api.borrow());
                let Some(id) = selected_chat(&ui, &control) else {
                    return;
                };
                let mut editor = editor.borrow_mut();
                let Some(library) = &editor.library else {
                    return;
                };
                let model = ui.global::<ChatPermissionsModel>();
                model.set_confirming_delete(false);
                model.set_error("".into());
                if index == library.presets.len() as i32 {
                    let rules = view(host.as_ref(), &control, id).map(|shown| shown.rules).unwrap_or_default();
                    editor.edit(&ui, None, PermissionPreset { name: String::new(), rules });
                    refresh(
                        &ui,
                        host.as_ref(),
                        &control,
                        id,
                        editor.draft.as_ref().map(|(_, rules)| rules),
                    );
                } else if index >= 0 && (index as usize) < library.presets.len() {
                    model.set_preset_index(index);
                }
            });
        }
        {
            let (weak, controller, api, editor) = scope();
            model.on_preset_action(move |action| {
                let (Some(ui), Some(api)) = (weak.upgrade(), api.upgrade()) else {
                    return;
                };
                let picking = matches!(action.as_str(), "import" | "export");
                let file = if picking {
                    // The picker shows this machine's files, so a window over
                    // SSH starts in the home folder.
                    let initial = api
                        .borrow()
                        .as_ref()
                        .map(|server| server.profile().configuration_dir());
                    let initial = initial
                        .as_deref()
                        .map_or_else(String::new, |path| path.display().to_string());
                    let picker = ui.global::<NativePicker>();
                    if action == "import" {
                        picker.invoke_import_permission_presets(initial.into())
                    } else {
                        picker.invoke_export_permission_presets(initial.into())
                    }
                } else {
                    "".into()
                };
                if picking && file.is_empty() {
                    return;
                }
                let (mut control, mut host) = (controller.borrow_mut(), api.borrow_mut());
                let Some(id) = selected_chat(&ui, &control) else {
                    return;
                };
                let mut editor = editor.borrow_mut();
                let result = editor.action(
                    &ui,
                    host.as_mut(),
                    &mut control,
                    id,
                    action.as_str(),
                    (!file.is_empty()).then(|| Path::new(file.as_str())),
                );
                ui.global::<ChatPermissionsModel>()
                    .set_error(result.err().unwrap_or_default().into());
                refresh(
                    &ui,
                    host.as_ref(),
                    &control,
                    id,
                    editor.draft.as_ref().map(|(_, rules)| rules),
                );
            });
        }
        {
            let weak = ui.as_weak();
            model.on_expand(move |id, expanded| {
                let Some(ui) = weak.upgrade() else { return };
                let groups = ui.global::<ChatPermissionsModel>().get_groups();
                if let Some((index, mut group)) =
                    groups.iter().enumerate().find(|(_, group)| group.id == id)
                {
                    group.expanded = expanded;
                    groups.set_row_data(index, group);
                }
            });
        }
        {
            let (weak, controller, api, editor) = scope();
            model.on_set_rule(move |action, index| {
                let rule = match index {
                    0 => PermissionRule::Default,
                    1 => PermissionRule::Ask,
                    2 => PermissionRule::Block,
                    3 => PermissionRule::Allow,
                    _ => return,
                };
                let (Some(ui), Some(api)) = (weak.upgrade(), api.upgrade()) else {
                    return;
                };
                let (mut control, mut host) = (controller.borrow_mut(), api.borrow_mut());
                let Some(id) = selected_chat(&ui, &control) else {
                    return;
                };
                let mut editor = editor.borrow_mut();
                if let Some((_, rules)) = &mut editor.draft {
                    if rule == PermissionRule::Default {
                        rules.remove(action.as_str());
                    } else {
                        rules.insert(action.to_string(), rule);
                    }
                } else {
                    let error = set_rule(host.as_mut(), &mut control, id, action.as_str(), rule).err();
                    ui.global::<ChatPermissionsModel>()
                        .set_error(error.unwrap_or_default().into());
                }
                refresh(
                    &ui,
                    host.as_ref(),
                    &control,
                    id,
                    editor.draft.as_ref().map(|(_, rules)| rules),
                );
            });
        }
        {
            let (weak, controller, api, _) = scope();
            model.on_revoke(move |grant| {
                let (Some(ui), Some(api)) = (weak.upgrade(), api.upgrade()) else {
                    return;
                };
                let (mut control, mut host) = (controller.borrow_mut(), api.borrow_mut());
                let Some(id) = selected_chat(&ui, &control) else {
                    return;
                };
                let known = view(host.as_ref(), &control, id)
                    .is_ok_and(|shown| shown.grants.iter().any(|entry| entry.id == grant.as_str()));
                if !known {
                    return;
                }
                let error = match host.as_mut() {
                    Some(server) => server
                        .desktop_approval_revoke(grant.as_str(), &mut control)
                        .err()
                        .map(|error| error.message),
                    None => control
                        .forward_server_action(crate::desktop_sync::Command::ApprovalRevoke { id: grant.to_string() })
                        .err(),
                };
                ui.global::<ChatPermissionsModel>()
                    .set_error(error.unwrap_or_default().into());
                refresh(&ui, host.as_ref(), &control, id, None);
            });
        }
    }

    fn selected_chat(ui: &AppWindow, control: &Controller) -> Option<ThreadId> {
        let model = ui.global::<ChatPermissionsModel>();
        control
            .selection()
            .filter(|id| model.get_open() && id.to_string() == model.get_chat_id().as_str())
    }
}

pub(super) fn bind(
    ui: &AppWindow,
    controller: &Shared<Controller>,
    api: &Shared<Option<ApiServer>>,
) {
    desktop::bind(ui, controller, api);
}
