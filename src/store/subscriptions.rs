use crate::agents::AgentId;
use crate::domain::ThreadId;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    pub recent: Vec<String>,
    pub pending: Vec<String>,
}
