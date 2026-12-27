//! Dragging a chat in the sidebar to another place, parent or project.

use super::thread_list::project_title;
use super::{AppWindow, Shared, ThreadDrag, ThreadDrop, ThreadDropKind, ThreadDropPlan, ViewState, refresh};
use crate::app::{Controller, DropSpot, MovePlan};
use crate::domain::ThreadId;
use slint::ComponentHandle;
use std::path::PathBuf;
use std::time::Instant;

/// Translates a place reported by a row into chats and folders.
fn spot(ids: &[ThreadId], drop: &ThreadDrop) -> Option<DropSpot> {
    let target = || ids.get(usize::try_from(drop.row).ok()?).copied();
    match drop.kind {
        ThreadDropKind::None => None,
        ThreadDropKind::Before => target().map(DropSpot::Before),
        ThreadDropKind::After => target().map(DropSpot::After),
        ThreadDropKind::Under => target().map(DropSpot::Under),
        ThreadDropKind::Project => Some(DropSpot::Project(PathBuf::from(drop.path.as_str()))),
    }
}

fn landing(ids: &[ThreadId], spot: &DropSpot) -> ThreadDrop {
    let (kind, target) = match spot {
        DropSpot::Before(target) => (ThreadDropKind::Before, target),
        DropSpot::After(target) => (ThreadDropKind::After, target),
        DropSpot::Under(target) => (ThreadDropKind::Under, target),
        DropSpot::Project(folder) => {
            let path = crate::store::ProjectSettings::workspace_key(folder);
            return ThreadDrop {
                kind: ThreadDropKind::Project,
                row: 0,
                path: path.display().to_string().into(),
            };
        }
    };
    ThreadDrop {
        kind,
        row: ids.iter().position(|id| id == target).map_or(-1, |row| row as i32),
        path: "".into(),
    }
}

/// What the label under the pointer says about a drop. Changing only the order
/// needs no words.
fn note(controller: &Controller, id: ThreadId, plan: &MovePlan) -> String {
    let parent = plan
        .parent
        .filter(|_| plan.new_parent)
        .and_then(|parent| controller.thread(parent));
    let place = match (parent, &plan.project) {
        (Some(parent), _) => format!("Subagent of {}", parent.title),
        (None, Some(folder)) => format!("To {}", project_title(folder)),
        (None, None) if plan.new_parent => controller.thread(id).map_or_else(String::new, |thread| {
            format!("Top level in {}", project_title(&thread.workspace))
        }),
        (None, None) => String::new(),
    };
    if plan.new_session { format!("{place}, new session") } else { place }
}

fn confirm_text(controller: &Controller, id: ThreadId, folder: &std::path::Path) -> String {
    let title = controller.thread(id).map_or("", |thread| thread.title.as_str());
    let subagents = match controller.subagent_count(id) {
        0 => "",
        1 => " Its subagent moves too.",
        _ => " Its subagents move too.",
    };
    format!(
        "“{title}” continues in a new agent session in {}. Its transcript stays here and goes \
         to the agent with your next message.{subagents} No files are moved.",
        folder.display()
    )
}

fn carry_out(
    ui: &AppWindow,
    controller: &Shared<Controller>,
    view: &Shared<ViewState>,
    id: ThreadId,
    spot: DropSpot,
) -> Result<(), String> {
    let mut controller = controller.borrow_mut();
    controller.move_thread(id, spot)?;
    let mut view = view.borrow_mut();
    // A top-level chat keeps its session open while it is shown.
    if controller.selection() == Some(id)
        && controller.thread(id).is_some_and(|thread| thread.subagent.is_none())
    {
        view.pending_connection = Some((id, Instant::now()));
    }
    refresh(ui, &controller, &mut view);
    Ok(())
}

pub(super) fn attach(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<ViewState>) {
    let drag = ui.global::<ThreadDrag>();
    {
        let (controller, view) = (controller.clone(), view.clone());
        drag.on_plan_drop(move |row, drop| {
            let controller = controller.borrow();
            let view = view.borrow();
            let (Some(id), Some(spot)) = (
                view.ids.get(row.max(0) as usize).copied(),
                spot(&view.ids, &drop),
            ) else {
                return ThreadDropPlan::default();
            };
            match controller.plan_move(id, spot) {
                Ok(None) => ThreadDropPlan::default(),
                Ok(Some(plan)) => ThreadDropPlan {
                    landing: landing(&view.ids, &plan.spot),
                    note: note(&controller, id, &plan).into(),
                    refused: false,
                },
                Err(reason) => ThreadDropPlan {
                    note: reason.into(),
                    refused: true,
                    ..Default::default()
                },
            }
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        drag.on_finished(move |row, drop| {
            let Some(ui) = weak.upgrade() else { return };
            let target = {
                let view = view.borrow();
                let id = view.ids.get(row.max(0) as usize).copied();
                id.zip(spot(&view.ids, &drop))
            };
            if let Some((id, spot)) = target {
                let plan = controller.borrow().plan_move(id, spot.clone());
                match plan {
                    Ok(Some(MovePlan { project: Some(folder), new_session: true, .. })) => {
                        let drag = ui.global::<ThreadDrag>();
                        drag.set_confirm_text(confirm_text(&controller.borrow(), id, &folder).into());
                        drag.set_confirm_title(format!("Move to {}?", project_title(&folder)).into());
                        view.borrow_mut().pending_move = Some((id, spot));
                    }
                    Ok(Some(_)) if carry_out(&ui, &controller, &view, id, spot).is_ok() => return,
                    // The label already said why a refused drop cannot work.
                    _ => {}
                }
            }
            // The list stood still during the drag.
            refresh(&ui, &controller.borrow(), &mut view.borrow_mut());
        });
    }
    let close = |ui: &AppWindow| {
        let drag = ui.global::<ThreadDrag>();
        drag.set_confirm_title("".into());
        drag.set_confirm_error("".into());
    };
    {
        let (weak, view) = (ui.as_weak(), view.clone());
        drag.on_cancel(move || {
            let Some(ui) = weak.upgrade() else { return };
            view.borrow_mut().pending_move = None;
            close(&ui);
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        drag.on_confirm(move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some((id, spot)) = view.borrow().pending_move.clone() else { return };
            match carry_out(&ui, &controller, &view, id, spot) {
                Ok(()) => {
                    view.borrow_mut().pending_move = None;
                    close(&ui);
                }
                Err(error) => ui.global::<ThreadDrag>().set_confirm_error(error.into()),
            }
        });
    }
}
