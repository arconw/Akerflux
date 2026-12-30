//! The fields of a script: their editor rows, and the form that asks for their
//! values before a run. Both live in Slint models that are edited in place.

use super::{AppWindow, Shared, ViewState};
use crate::app::Controller;
use crate::script_fields::{FieldKind, FieldValues, ScriptField};
use crate::scripts::ScopedScript;
use crate::ui::{ScriptFieldRow, ScriptFieldsModel, ScriptValueRow};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::PathBuf;

/// The script whose form is open, and the folder it runs in.
pub(super) type Form = Option<(ScopedScript, PathBuf)>;

fn kind_index(kind: FieldKind) -> i32 {
    match kind {
        FieldKind::Text => 0,
        FieldKind::Select => 1,
        FieldKind::Checkbox => 2,
    }
}

fn kind_of(index: i32) -> FieldKind {
    match index {
        1 => FieldKind::Select,
        2 => FieldKind::Checkbox,
        _ => FieldKind::Text,
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

fn rows<T: Clone + 'static>(model: &ModelRc<T>) -> Option<&VecModel<T>> {
    model.as_any().downcast_ref()
}

fn update<T: Clone + 'static>(model: &ModelRc<T>, index: i32, change: impl FnOnce(&mut T)) {
    let Ok(index) = usize::try_from(index) else { return };
    if let Some(mut row) = model.row_data(index) {
        change(&mut row);
        model.set_row_data(index, row);
    }
}

fn value_row(text: &str, on: bool) -> ScriptValueRow {
    ScriptValueRow { text: text.into(), on }
}

/// Puts a script's fields into the editor.
pub(super) fn edit(ui: &AppWindow, fields: &[ScriptField]) {
    let rows = fields.iter().map(|field| ScriptFieldRow {
        id: field.id.as_str().into(),
        name: field.name.as_str().into(),
        kind: kind_index(field.kind),
        values: model(field.values.iter().map(|value| value_row(value, field.defaults.contains(value))).collect()),
        ..Default::default()
    });
    ui.global::<ScriptFieldsModel>().set_fields(model(rows.collect()));
}

/// The fields as the editor holds them.
pub(super) fn edited(ui: &AppWindow) -> Vec<ScriptField> {
    ui.global::<ScriptFieldsModel>()
        .get_fields()
        .iter()
        .map(|row| {
            let kind = kind_of(row.kind);
            // A text field keeps the values it had as another type only while the editor is open.
            let values = row.values.iter().filter(|_| kind != FieldKind::Text)
                .map(|value| (value.text.trim().to_owned(), value.on))
                .collect::<Vec<_>>();
            ScriptField {
                id: row.id.trim().to_owned(),
                name: row.name.trim().to_owned(),
                kind,
                defaults: values.iter().filter(|(_, on)| *on).map(|(value, _)| value.clone()).collect(),
                values: values.into_iter().map(|(value, _)| value).collect(),
            }
        })
        .collect()
}

pub(super) fn open(ui: &AppWindow, form: &mut Form, entry: ScopedScript, workspace: PathBuf) {
    let fields = entry.script.fields.iter().map(|field| {
        let checkbox = field.kind == FieldKind::Checkbox;
        let default = |value: &String| field.defaults.contains(value);
        ScriptFieldRow {
            id: field.id.as_str().into(),
            name: field.label().into(),
            kind: kind_index(field.kind),
            values: model(field.values.iter().filter(|_| checkbox).map(|value| value_row(value, default(value))).collect()),
            options: model(
                field.values.iter().filter(|_| !checkbox).map(SharedString::from).collect(),
            ),
            selected: field.values.iter().position(default).unwrap_or(0) as i32,
            ..Default::default()
        }
    });
    let global = ui.global::<ScriptFieldsModel>();
    global.set_run_fields(model(fields.collect()));
    global.set_run_title(format!("Run {}", entry.script.name).into());
    global.set_run_description(entry.script.description.as_str().into());
    global.set_run_in_terminal(entry.script.run_in_terminal);
    global.set_run_error("".into());
    global.set_run_open(true);
    *form = Some((entry, workspace));
}

pub(super) fn close(ui: &AppWindow, form: &mut Form) {
    *form = None;
    let global = ui.global::<ScriptFieldsModel>();
    global.set_run_open(false);
    global.set_run_fields(model(Vec::new()));
}

fn form_values(ui: &AppWindow) -> FieldValues {
    ui.global::<ScriptFieldsModel>()
        .get_run_fields()
        .iter()
        .map(|row| {
            let values = match kind_of(row.kind) {
                FieldKind::Text => vec![row.text.to_string()],
                FieldKind::Select => usize::try_from(row.selected).ok()
                    .and_then(|index| row.options.row_data(index))
                    .map(|value| vec![value.to_string()])
                    .unwrap_or_default(),
                FieldKind::Checkbox if row.values.row_count() == 0 => vec![row.on.to_string()],
                FieldKind::Checkbox => row.values.iter().filter(|value| value.on)
                    .map(|value| value.text.to_string())
                    .collect(),
            };
            (row.id.to_string(), values)
        })
        .collect()
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<ViewState>) {
    let global = ui.global::<ScriptFieldsModel>();
    // Each handler changes rows of the models that the dialogs show.
    macro_rules! on {
        ($callback:ident, |$fields:ident $(, $arg:ident)*| $change:expr) => {{
            let weak = ui.as_weak();
            global.$callback(move |$($arg),*| {
                let Some(ui) = weak.upgrade() else { return };
                let $fields = ui.global::<ScriptFieldsModel>();
                $change
            });
        }};
    }
    on!(on_add, |global| {
        if let Some(fields) = rows(&global.get_fields()) {
            fields.push(ScriptFieldRow { values: model(Vec::new()), ..Default::default() });
        }
    });
    on!(on_remove, |global, index| {
        let fields = global.get_fields();
        if let Some(fields) = rows(&fields)
            && (0..fields.row_count() as i32).contains(&index)
        {
            fields.remove(index as usize);
        }
    });
    on!(on_add_value, |global, index| {
        update(&global.get_fields(), index, |field| {
            if let Some(values) = rows(&field.values) {
                values.push(value_row("", false));
            }
        });
    });
    on!(on_remove_value, |global, index, at| {
        update(&global.get_fields(), index, |field| {
            if let Some(values) = rows(&field.values)
                && (0..values.row_count() as i32).contains(&at)
            {
                values.remove(at as usize);
            }
        });
    });
    on!(on_set_id, |global, index, id| update(&global.get_fields(), index, |field| field.id = id));
    on!(on_set_name, |global, index, name| update(&global.get_fields(), index, |field| field.name = name));
    on!(on_set_kind, |global, index, kind| {
        update(&global.get_fields(), index, |field| {
            field.kind = kind;
            // A select has one default at most.
            if kind == 1 {
                let defaults = field.values.iter().enumerate().filter(|(_, value)| value.on).skip(1);
                for (at, mut value) in defaults.collect::<Vec<_>>() {
                    value.on = false;
                    field.values.set_row_data(at, value);
                }
            }
        });
    });
    on!(on_set_value, |global, index, at, text| {
        update(&global.get_fields(), index, |field| update(&field.values, at, |value| value.text = text));
    });
    on!(on_set_default, |global, index, at, on| {
        update(&global.get_fields(), index, |field| {
            if on && field.kind == 1 {
                for other in 0..field.values.row_count() as i32 {
                    update(&field.values, other, |value| value.on = false);
                }
            }
            update(&field.values, at, |value| value.on = on);
        });
    });
    on!(on_run_text, |global, index, text| update(&global.get_run_fields(), index, |field| field.text = text));
    on!(on_run_select, |global, index, option| {
        update(&global.get_run_fields(), index, |field| field.selected = option);
    });
    on!(on_run_switch, |global, index, at, on| {
        update(&global.get_run_fields(), index, |field| {
            if at < 0 {
                field.on = on;
            } else {
                update(&field.values, at, |value| value.on = on);
            }
        });
    });
    {
        let (weak, view) = (ui.as_weak(), view.clone());
        global.on_run_cancel(move || {
            let Some(ui) = weak.upgrade() else { return };
            close(&ui, &mut view.borrow_mut().scripts.form);
        });
    }
    {
        let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
        global.on_run_submit(move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some((entry, workspace)) = view.borrow().scripts.form.clone() else { return };
            let values = form_values(&ui);
            let result = controller.borrow_mut().run_script(&workspace, &entry, &values);
            let mut view = view.borrow_mut();
            let state = &mut view.scripts;
            match result {
                // The form keeps what was entered.
                Err(error) => ui.global::<ScriptFieldsModel>().set_run_error(error.into()),
                Ok(_) => {
                    close(&ui, &mut state.form);
                    super::finish_run(&ui, state, Ok(()));
                }
            }
        });
    }
}
