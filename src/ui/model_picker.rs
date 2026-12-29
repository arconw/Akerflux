//! The dialog that adds or edits a model of a role or group, with the choices
//! of the model catalog, and the rows of models in the role and group editors.

use super::{AppWindow, ModelPickerModel, ProjectSettingsModel, SetupRow, Shared};
use crate::app::Controller;
use crate::model_catalog::{Listing, Model};
use crate::project_storage::{MAX_SETUPS, ModelSetup};
use chrono::Utc;
use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// What the dialog shows and what is chosen. `None` stands for Default, or
/// for All providers.
#[derive(Default)]
struct State {
    listings: Vec<Listing>,
    error: Option<String>,
    connector: usize,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// The row being edited, or `None` to add one.
    editing: Option<usize>,
}

/// The index of the listing that a role's connector word names: its ID, then
/// its template or name, then the beginning of its ID or name.
fn find(listings: &[Listing], word: &str) -> Option<usize> {
    let wanted = word.trim().to_lowercase();
    let tests: [&dyn Fn(&Listing) -> bool; 3] = [
        &|listing| listing.connector.as_str().to_lowercase() == wanted,
        &|listing| listing.template == wanted || listing.name.to_lowercase() == wanted,
        &|listing| {
            listing.connector.as_str().to_lowercase().starts_with(&wanted)
                || listing.name.to_lowercase().starts_with(&wanted)
        },
    ];
    tests.iter().find_map(|test| match listings.iter().filter(|listing| test(listing)).count() {
        1 => listings.iter().position(|listing| test(listing)),
        _ => None,
    })
}

fn model_name(model: &Model) -> String {
    match &model.provider_name {
        Some(provider) => format!("{provider} / {}", model.name),
        None => model.name.clone(),
    }
}

/// A row of the editor, labelled with the names of the catalog.
pub(super) fn setup_row(setup: &ModelSetup, listings: &[Listing]) -> SetupRow {
    let listing = find(listings, &setup.connector).map(|index| &listings[index]);
    let found = listing.zip(setup.model.as_deref()).and_then(|(listing, id)| listing.model(id));
    let mut parts = vec![listing.map_or_else(|| setup.connector.clone(), |listing| listing.name.clone())];
    parts.push(match (&setup.model, found) {
        (_, Some(model)) => model_name(model),
        (Some(id), None) => id.clone(),
        (None, None) => "Default model".into(),
    });
    if let Some(effort) = &setup.effort {
        let named = found.and_then(|model| model.efforts.iter().find(|choice| choice.id == *effort));
        parts.push(named.map_or_else(|| effort.clone(), |choice| choice.name.clone()));
    }
    let missing = setup.model.is_some() && found.is_none() && listing.is_some_and(Listing::known);
    SetupRow {
        connector: setup.connector.as_str().into(),
        model: setup.model.clone().unwrap_or_default().into(),
        effort: setup.effort.clone().unwrap_or_default().into(),
        label: parts.join(" · ").into(),
        missing,
    }
}

pub(super) fn setup_of(row: &SetupRow) -> ModelSetup {
    let optional = |text: &SharedString| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    ModelSetup { connector: row.connector.trim().to_owned(), model: optional(&row.model), effort: optional(&row.effort) }
}

pub(super) fn rows(ui: &ProjectSettingsModel) -> Vec<SetupRow> {
    ui.get_setups().iter().collect()
}

pub(super) fn set_rows(ui: &ProjectSettingsModel, rows: Vec<SetupRow>) {
    ui.set_setups(ModelRc::new(VecModel::from(rows)));
}

fn strings(values: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(values.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

fn ago(at: chrono::DateTime<Utc>) -> String {
    let minutes = (Utc::now() - at).num_minutes();
    if minutes < 1 { "just now".into() } else { format!("{} ago", crate::limits::span(minutes)) }
}

impl State {
    fn listing(&self) -> Option<&Listing> {
        self.listings.get(self.connector)
    }

    /// The models of the chosen connector and provider.
    fn models(&self) -> Vec<&Model> {
        let Some(listing) = self.listing() else { return Vec::new() };
        let provider = self.provider.as_deref();
        listing.models.iter().filter(|model| provider.is_none_or(|id| model.provider.as_deref() == Some(id))).collect()
    }

    fn chosen_model(&self) -> Option<&Model> {
        self.listing().zip(self.model.as_deref()).and_then(|(listing, id)| listing.model(id))
    }

    fn status(&self) -> (String, bool) {
        if let Some(error) = &self.error {
            return (error.clone(), true);
        }
        let refreshing = self.listings.iter().filter(|listing| listing.refreshing).count();
        if refreshing > 0 {
            let total = self.listings.len();
            return (format!("Refreshing {refreshing} of {total} connectors…"), false);
        }
        let Some(listing) = self.listing() else {
            return ("No connector is enabled. Enable one in Settings → Agents.".into(), true);
        };
        if let Some(failure) = &listing.failure {
            let age = listing.read_at.map(|at| format!(" This list is from {}.", ago(at))).unwrap_or_default();
            return (format!("{}: {}{age}", listing.name, failure.message), true);
        }
        if listing.models.is_empty() {
            return (format!("{} has not reported any models.", listing.name), false);
        }
        let oldest = self.listings.iter().filter_map(|listing| listing.read_at).min();
        let age = oldest.map(|at| format!(" · updated {}", ago(at))).unwrap_or_default();
        (format!("Models of all connectors{age}"), false)
    }

    fn show(&self, ui: &ModelPickerModel) {
        ui.set_connectors(strings(self.listings.iter().map(|listing| listing.name.clone())));
        ui.set_connector_index(i32::try_from(self.connector).unwrap_or(-1));
        let providers = self.listing().map(Listing::providers).unwrap_or_default();
        let provider_index = self
            .provider
            .as_ref()
            .and_then(|id| providers.iter().position(|(known, ..)| known == id))
            .map_or(0, |index| index + 1);
        let provider_names = providers.iter().map(|(_, name, _)| name.clone());
        let providers_shown = if providers.is_empty() {
            Vec::new()
        } else {
            std::iter::once("All providers".to_owned()).chain(provider_names).collect()
        };
        ui.set_providers(strings(providers_shown));
        ui.set_provider_index(i32::try_from(provider_index).unwrap_or(0));

        let models = self.models();
        let all = self.provider.is_none() && !providers.is_empty();
        let group = |model: &Model| match (all, &model.provider) {
            (true, Some(id)) => model.provider_name.clone().unwrap_or_else(|| id.clone()),
            _ => String::new(),
        };
        // The provider is the group label, or chosen above.
        ui.set_models(strings(std::iter::once("Default".to_owned()).chain(models.iter().map(|model| model.name.clone()))));
        let groups = std::iter::once(String::new()).chain(models.iter().map(|model| group(model))).collect::<Vec<_>>();
        let mut distinct = groups.iter().filter(|group| !group.is_empty()).collect::<Vec<_>>();
        distinct.dedup();
        ui.set_model_group_count(i32::try_from(distinct.len()).unwrap_or(0));
        ui.set_model_groups(strings(groups));
        ui.set_model_ids(strings(std::iter::once(String::new()).chain(models.iter().map(|model| model.id.clone()))));
        let position = self.model.as_ref().and_then(|id| models.iter().position(|model| model.id == *id));
        let (index, kept) = match (&self.model, position) {
            (None, _) => (0, String::new()),
            (Some(_), Some(position)) => (position + 1, String::new()),
            (Some(id), None) => (usize::MAX, id.clone()),
        };
        ui.set_model_index(i32::try_from(index).unwrap_or(-1));
        ui.set_model_label(kept.as_str().into());
        let missing = !kept.is_empty() && self.listing().is_some_and(Listing::known) && self.chosen_model().is_none();
        ui.set_warning(if missing { "This model is not in the catalog any more.".into() } else { "".into() });

        let efforts = self.chosen_model().map(|model| model.efforts.clone()).unwrap_or_default();
        let effort_index = match &self.effort {
            None => 0,
            Some(id) => efforts.iter().position(|choice| choice.id == *id).map_or(usize::MAX, |index| index + 1),
        };
        ui.set_efforts(strings(std::iter::once("Default".to_owned()).chain(efforts.iter().map(|choice| choice.name.clone()))));
        ui.set_effort_index(i32::try_from(effort_index).unwrap_or(-1));
        let (status, failed) = self.status();
        ui.set_status(status.into());
        ui.set_status_failed(failed);
        ui.set_refreshing(self.listings.iter().any(|listing| listing.refreshing));
    }
}

/// Opens the dialog from the role and group editors.
#[derive(Clone)]
pub(super) struct Picker {
    ui: slint::Weak<AppWindow>,
    control: Shared<Controller>,
    state: Rc<RefCell<State>>,
}

impl Picker {
    /// Adds a row, or edits row `editing`.
    pub(super) fn open(&self, editing: Option<usize>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let settings = ui.global::<ProjectSettingsModel>();
        let current = editing.and_then(|index| settings.get_setups().row_data(index));
        let mut state = self.state.borrow_mut();
        *state = State { editing, ..State::default() };
        match self.control.borrow().model_listings(true) {
            Ok(listings) => state.listings = listings,
            Err(error) => state.error = Some(error),
        }
        if let Some(row) = current {
            let setup = setup_of(&row);
            state.connector = find(&state.listings, &setup.connector).unwrap_or_default();
            state.model = setup.model;
            state.effort = setup.effort;
            state.provider = state.chosen_model().and_then(|model| model.provider.clone());
        }
        let picker = ui.global::<ModelPickerModel>();
        let name = settings.get_name();
        let kind = if settings.get_group_editor() { "group" } else { "role" };
        let subtitle = if name.trim().is_empty() { format!("For a new {kind}") } else { format!("For the {kind} {}", name.trim()) };
        picker.set_subtitle(subtitle.into());
        picker.set_editing(editing.is_some());
        state.show(&picker);
        picker.set_open(true);
    }

    fn update(&self, change: impl FnOnce(&mut State, &Controller)) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut state = self.state.borrow_mut();
        change(&mut state, &self.control.borrow());
        state.show(&ui.global::<ModelPickerModel>());
    }

    fn confirm(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = self.state.borrow();
        let Some(listing) = state.listing() else { return };
        let setup = ModelSetup { connector: listing.connector.as_str().into_owned(), model: state.model.clone(), effort: state.effort.clone() };
        let settings = ui.global::<ProjectSettingsModel>();
        let mut rows = rows(&settings);
        let row = setup_row(&setup, &state.listings);
        match state.editing {
            Some(index) if index < rows.len() => rows[index] = row,
            _ if rows.len() < MAX_SETUPS => rows.push(row),
            _ => {}
        }
        set_rows(&settings, rows);
        ui.global::<ModelPickerModel>().set_open(false);
    }
}

pub(super) fn bind(ui: &AppWindow, control: &Shared<Controller>) -> Picker {
    let picker = Picker { ui: ui.as_weak(), control: control.clone(), state: Rc::default() };
    let model = ui.global::<ModelPickerModel>();
    model.on_choose_connector({
        let picker = picker.clone();
        move |index| {
            picker.update(|state, _| {
                *state = State {
                    listings: std::mem::take(&mut state.listings),
                    editing: state.editing,
                    connector: usize::try_from(index).unwrap_or_default(),
                    ..State::default()
                };
            });
        }
    });
    model.on_choose_provider({
        let picker = picker.clone();
        move |index| {
            picker.update(|state, _| {
                let providers = state.listing().map(Listing::providers).unwrap_or_default();
                let index = usize::try_from(index).unwrap_or_default();
                state.provider = index.checked_sub(1).and_then(|index| providers.get(index)).map(|(id, ..)| id.clone());
                state.model = None;
                state.effort = None;
            });
        }
    });
    model.on_choose_model({
        let picker = picker.clone();
        move |index| {
            picker.update(|state, _| {
                let index = usize::try_from(index).unwrap_or_default();
                state.model = index.checked_sub(1).and_then(|index| state.models().get(index).map(|model| model.id.clone()));
                state.effort = None;
            });
        }
    });
    model.on_choose_effort({
        let picker = picker.clone();
        move |index| {
            picker.update(|state, _| {
                let efforts = state.chosen_model().map(|model| model.efforts.clone()).unwrap_or_default();
                let index = usize::try_from(index).unwrap_or_default();
                state.effort = index.checked_sub(1).and_then(|index| efforts.get(index)).map(|choice| choice.id.clone());
            });
        }
    });
    model.on_refresh({
        let picker = picker.clone();
        move || {
            picker.update(|state, control| {
                state.error = control.refresh_models(&[]).err();
                reload(state, control);
            });
        }
    });
    model.on_poll({
        let picker = picker.clone();
        move || picker.update(reload)
    });
    model.on_confirm({
        let picker = picker.clone();
        move || picker.confirm()
    });
    picker
}

/// Reads the lists again without a new reading, keeping the choices.
fn reload(state: &mut State, control: &Controller) {
    let connector = state.listing().map(|listing| listing.connector);
    match control.model_listings(false) {
        Ok(listings) => {
            state.connector = connector
                .and_then(|id| listings.iter().position(|listing| listing.connector == id))
                .unwrap_or_default();
            state.listings = listings;
        }
        Err(error) => state.error = Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentId;
    use crate::model_catalog::Choice;

    fn listing(id: AgentId, models: Vec<Model>) -> Listing {
        Listing {
            connector: id,
            name: id.display_name().into(),
            template: id.template_key().into(),
            state: "ready".into(),
            refreshing: false,
            read_at: Some(Utc::now()),
            failure: None,
            models,
        }
    }

    #[test]
    fn a_row_names_connector_model_and_effort_and_marks_a_model_that_is_gone() {
        let sol = Model {
            id: "gpt-6.2-sol".into(),
            name: "6.2 Sol".into(),
            efforts: vec![Choice { id: "high".into(), name: "High".into() }],
            ..Model::default()
        };
        let listings = [listing(AgentId::Codex, vec![sol])];
        let setup = |model: Option<&str>, effort: Option<&str>| ModelSetup {
            connector: "codex".into(),
            model: model.map(Into::into),
            effort: effort.map(Into::into),
        };
        let row = setup_row(&setup(Some("gpt-6.2-sol"), Some("high")), &listings);
        assert_eq!((row.label.as_str(), row.missing), ("Codex · 6.2 Sol · High", false));
        let gone = setup_row(&setup(Some("gpt-5"), None), &listings);
        assert_eq!((gone.label.as_str(), gone.missing), ("Codex · gpt-5", true));
        assert_eq!(setup_row(&setup(None, None), &listings).label, "Codex · Default model");
        let unknown = setup_row(&ModelSetup { connector: "mine".into(), model: Some("x".into()), effort: None }, &listings);
        assert_eq!((unknown.label.as_str(), unknown.missing), ("mine · x", false), "no list to check against");
        assert_eq!(setup_of(&row), setup(Some("gpt-6.2-sol"), Some("high")));
    }
}
