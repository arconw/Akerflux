//! The model catalog for agents and the user, and the models of a role in
//! priority order for the chat that starts its subagents.

use super::*;
use crate::model_catalog::{Connector, Listing};
use crate::project_storage::ModelSetup;

/// Finds an enabled connector by its ID, template, name or the unique
/// beginning of its ID or name, as `af new` does.
pub(super) fn find_connector(connectors: &[Connector], word: &str) -> Result<AgentId, String> {
    let wanted = word.trim().to_lowercase();
    let id = |connector: &Connector| connector.id.as_str().to_lowercase();
    let name = |connector: &Connector| connector.name.to_lowercase();
    let tests: [&dyn Fn(&Connector) -> bool; 3] = [
        &|connector| id(connector) == wanted,
        &|connector| connector.id.template_key() == wanted || name(connector) == wanted,
        &|connector| id(connector).starts_with(&wanted) || name(connector).starts_with(&wanted),
    ];
    for test in tests {
        match connectors.iter().filter(|connector| test(connector)).collect::<Vec<_>>().as_slice() {
            [] => continue,
            [connector] => return Ok(connector.id),
            several => {
                let names = several.iter().map(|connector| format!("{} ({})", connector.id.as_str(), connector.name));
                return Err(format!("Several connectors match `{word}`: {}", names.collect::<Vec<_>>().join(", ")));
            }
        }
    }
    let names = connectors.iter().map(|connector| format!("{} ({})", connector.id.as_str(), connector.name));
    Err(format!("No enabled connector `{word}`. Choose from: {}", names.collect::<Vec<_>>().join(", ")))
}

fn chosen(connectors: Vec<Connector>, params: &Params) -> Result<Vec<Connector>, ApiError> {
    match params.optional_str("connector")? {
        None => Ok(connectors),
        Some(word) => {
            let id = find_connector(&connectors, word).map_err(ApiError::not_found)?;
            Ok(connectors.into_iter().filter(|connector| connector.id == id).collect())
        }
    }
}

fn narrowed(mut listing: Listing, params: &Params) -> Result<Listing, ApiError> {
    let lower = |text: &str| text.to_lowercase();
    if let Some(provider) = params.optional_str("provider")? {
        let provider = lower(provider);
        listing.models.retain(|model| {
            model.provider.as_deref().map(lower) == Some(provider.clone())
                || model.provider_name.as_deref().map(lower) == Some(provider.clone())
        });
    }
    if let Some(id) = params.optional_str("model")? {
        listing.models.retain(|model| model.id == id);
    }
    if let Some(search) = params.optional_str("search")? {
        let search = lower(search);
        listing.models.retain(|model| {
            [Some(&model.id), Some(&model.name), model.provider_name.as_ref()]
                .into_iter()
                .flatten()
                .any(|text| lower(text).contains(&search))
        });
    }
    Ok(listing)
}

pub(super) fn dispatch(controller: &Controller, operation: &str, params: &Params) -> Result<Value, ApiError> {
    let catalog = controller.model_catalog();
    let all = controller.catalog_connectors();
    // A connector that was removed or disabled leaves the catalog.
    catalog.forget_others(&all);
    let connectors = chosen(all, params)?;
    match operation {
        "models.list" => {
            // A stale list is shown while a new one is read.
            catalog.refresh_stale(connectors.clone());
            let listings = catalog
                .listing(&connectors)
                .into_iter()
                .map(|listing| narrowed(listing, params))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({ "connectors": listings }))
        }
        "models.refresh" => {
            catalog.refresh(connectors.clone());
            let rows = catalog
                .listing(&connectors)
                .into_iter()
                .map(|listing| json!({ "connector": listing.connector, "name": listing.name, "refreshing": listing.refreshing }))
                .collect::<Vec<_>>();
            Ok(json!({ "connectors": rows }))
        }
        _ => Err(ApiError::method_not_found()),
    }
}

/// One entry of a list with what the catalog says about it. Limits are added
/// later on a worker, because a connector has to start for them.
fn setup_row(index: usize, setup: &ModelSetup, connectors: &[Connector], listings: &[Listing]) -> Value {
    let mut row = json!({
        "index": index,
        "connector": setup.connector,
        "model": setup.model,
        "effort": setup.effort,
        "status": "unchecked",
    });
    let skip = |row: &mut Value, reason: String| {
        row["status"] = json!("skipped");
        row["reason"] = json!(reason);
    };
    let agent = match find_connector(connectors, &setup.connector) {
        Ok(agent) => agent,
        Err(_) => {
            skip(&mut row, format!("the connector `{}` is not enabled here", setup.connector));
            return row;
        }
    };
    row["agent"] = json!(agent);
    let Some(listing) = listings.iter().find(|listing| listing.connector == agent) else {
        return row;
    };
    if let Some(failure) = &listing.failure
        && failure.message.starts_with("Sign-in required")
    {
        skip(&mut row, format!("{} needs a sign-in", listing.name));
        return row;
    }
    if !listing.known() {
        row["note"] = json!("the model catalog has no list of this connector yet");
        return row;
    }
    let Some(model) = &setup.model else {
        return row;
    };
    match listing.model(model) {
        None => skip(&mut row, format!("the model {model} is not in the catalog of {}", listing.name)),
        Some(found) => {
            row["model_name"] = json!(found.name);
            if let Some(provider) = &found.provider {
                row["provider"] = json!(provider);
            }
            if let Some(effort) = &setup.effort
                && !found.offers_effort(effort)
            {
                let offered = found.efforts.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>();
                skip(&mut row, format!("{model} has no effort {effort}, only {}", offered.join(", ")));
            }
        }
    }
    row
}

/// The first part of `subagents.setups`: the list of the role or group, and
/// what the catalog says about each entry. The server then adds the limits.
pub(super) fn setups(controller: &Controller, parent: ThreadId, params: &Params) -> Result<Value, ApiError> {
    let place = controller.chat_place_of(parent).ok_or_else(|| ApiError::not_found("Chat unavailable"))?;
    let contents = controller.project_contents(&place.project);
    let name = params.required_str("role")?;
    let group = params.optional_str("group")?;
    let (setups, from_group) = contents.models_for(name, group).map_err(ApiError::invalid_params)?;
    let kind = if contents.role(name).is_some() { "role" } else { "group" };
    let connectors = controller.catalog_connectors();
    let used = setups
        .iter()
        .filter_map(|setup| find_connector(&connectors, &setup.connector).ok())
        .collect::<Vec<_>>();
    let involved = connectors.iter().filter(|connector| used.contains(&connector.id)).cloned().collect::<Vec<_>>();
    let catalog = controller.model_catalog();
    catalog.refresh_stale(involved.clone());
    let listings = catalog.listing(&involved);
    let rows = setups
        .iter()
        .enumerate()
        .map(|(index, setup)| setup_row(index, setup, &connectors, &listings))
        .collect::<Vec<_>>();
    Ok(json!({
        "name": name,
        "kind": kind,
        "group": from_group,
        "workspace": controller.thread(parent).map(|thread| thread.workspace.clone()),
        "setups": rows,
    }))
}

/// Adds the limits that connectors report, in order from `from`, until the
/// first available entry, or for every entry with `all`. Blocks; call it from
/// a worker.
pub(super) fn add_limits(
    value: &mut Value,
    from: usize,
    all: bool,
    limits: &crate::limits::Cache,
    launch: &crate::app::LaunchProvider,
    listings: &[Listing],
) {
    let workspace = value["workspace"].as_str().map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let Some(rows) = value["setups"].as_array_mut() else { return };
    for row in rows.iter_mut().skip(from) {
        if row["status"] != "unchecked" {
            continue;
        }
        let Some(agent) = row["agent"].as_str().and_then(AgentId::parse) else {
            continue;
        };
        let reading = match launch(agent) {
            Ok(launch) => limits.read(agent, launch, &workspace),
            Err(_) => crate::limits::Reading::NotReported { message: String::new() },
        };
        let model = [row["model"].as_str(), row["model_name"].as_str()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let listing = listings.iter().find(|listing| listing.connector == agent);
        let family = listing
            .into_iter()
            .flat_map(|listing| listing.models.iter().map(|model| format!("{} {}", model.id, model.name)))
            .collect::<Vec<_>>();
        let owner = listing.map(|listing| format!("{} {}", listing.name, listing.template)).unwrap_or_default();
        match reading.reached_for(&model, &family, &owner, chrono::Utc::now()) {
            Some(reason) => {
                row["status"] = json!("skipped");
                row["reason"] = json!(reason);
            }
            None => {
                row["status"] = json!("available");
                if !all {
                    break;
                }
            }
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("workspace");
    }
}
