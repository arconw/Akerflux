use crate::agents::AgentId;
use crate::domain::ThreadId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use crate::main_push::{Cursor, Event, Movement};
use std::path::PathBuf;

pub(crate) type LimitSubscriptions = BTreeMap<ThreadId, Vec<LimitSubscription>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LimitSubscription {
    pub project: PathBuf,
    pub connector: AgentId,
    pub threshold: u8,
    pub meters: Vec<MeterWindow>,
    pub pending: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct MeterWindow {
    pub pool: String,
    pub meter: String,
    pub reset: Option<DateTime<Utc>>,
    pub used: f64,
}

pub(crate) type MainSubscriptions = BTreeMap<ThreadId, MainSubscription>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct MainSubscription {
    pub project: PathBuf,
    pub repository: PathBuf,
    #[serde(default)]
    pub cursor: Option<Cursor>,
    #[serde(default)]
    pub observations: VecDeque<MainObservation>,
    #[serde(default)]
    pub attributions: Vec<MainAttribution>,
    pub pending: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct MainObservation {
    pub movement: Movement,
    pub seen: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct MainAttribution {
    pub before: Option<String>,
    pub after: String,
    pub event: Option<Event>,
    pub author: Option<ThreadId>,
}
