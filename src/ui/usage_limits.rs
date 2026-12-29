//! Usage limits of the selected chat's connector in the Agent tab. They are
//! read when the tab opens and on the refresh button, never in the background.

use super::{AppWindow, Shared, UsageLimitRow, UsageLimitsModel};
use crate::agents::AgentId;
use crate::app::Controller;
use crate::limits::{Limit, Pool, Reading, span};
use chrono::{DateTime, Utc};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const AGENT_TAB: i32 = 0;
/// A bar changes its color from here on, also without a warning from the
/// connector.
const ALMOST_USED: f64 = 80.0;

#[derive(Default)]
pub(super) struct View {
    agent: Option<AgentId>,
    /// The open tab already asked for the limits of `agent`.
    asked: bool,
    /// At most one for each connector, also when the user moves quickly
    /// between chats.
    pending: HashMap<AgentId, Receiver<Reading>>,
    reading: Option<Reading>,
    /// Minute of the shown times. They are relative, so they need repainting.
    minute: Option<i64>,
}

impl View {
    fn start(&mut self, control: &Controller, again: bool) {
        let Some(thread) = control.selection().and_then(|id| control.thread(id)) else {
            return;
        };
        let (agent, workspace) = (thread.agent, thread.workspace.clone());
        if self.pending.contains_key(&agent) {
            return;
        }
        let (limits, launch) = (control.usage_limits(), control.agent_launch_provider());
        let calls = control.server_calls();
        let (send, receive) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("usage-limits".into()).spawn(move || {
            // A window asks its server, where the connectors run.
            let reading = if let Some(calls) = calls {
                let call = crate::desktop_sync::Call::UsageLimits { agent, workspace, again };
                crate::desktop_sync::call_as::<Reading>(&*calls, call)
                    .unwrap_or_else(|message| Reading::Failed { message })
            } else {
                match launch(agent) {
                    Ok(launch) if again => limits.read_again(agent, launch, &workspace),
                    Ok(launch) => limits.read(agent, launch, &workspace),
                    Err(error) => Reading::Failed { message: error.to_string() },
                }
            };
            let _ = send.send(reading);
        });
        if spawned.is_ok() {
            self.pending.insert(agent, receive);
            self.minute = None;
        }
    }

    /// Takes the finished readings. One for a connector that is no longer
    /// shown is dropped here and stays in the cache.
    fn receive(&mut self) {
        let (mut finished, before) = (Vec::new(), self.pending.len());
        self.pending.retain(|agent, receive| match receive.try_recv() {
            Ok(reading) => {
                finished.push((*agent, reading));
                false
            }
            Err(error) => error == TryRecvError::Empty,
        });
        if self.pending.len() != before {
            self.minute = None;
        }
        for (agent, reading) in finished {
            if self.agent == Some(agent) {
                self.reading = Some(reading);
            }
        }
    }
}

pub(super) fn sync(ui: &AppWindow, control: &Controller, view: &mut View) {
    let agent = control.selection().and_then(|id| control.thread(id)).map(|thread| thread.agent);
    if view.agent != agent {
        view.agent = agent;
        view.asked = false;
        view.reading = None;
        view.minute = None;
    }
    let open = ui.get_right_visible() && ui.get_right_tab() == AGENT_TAB;
    if open && !view.asked {
        view.start(control, false);
    }
    view.asked = open;
    view.receive();
    let now = Utc::now();
    let minute = Some(now.timestamp() / 60);
    if view.minute != minute {
        view.minute = minute;
        show(ui, view, now);
    }
}

fn show(ui: &AppWindow, view: &View, now: DateTime<Utc>) {
    let model = ui.global::<UsageLimitsModel>();
    let reading = view.agent.is_some_and(|agent| view.pending.contains_key(&agent));
    let (mut state, mut message, mut rows) = (String::new(), String::new(), Vec::new());
    match &view.reading {
        Some(Reading::Reported { read_at, pools }) => {
            state = updated(read_at, now);
            rows = limit_rows(pools, now);
        }
        Some(Reading::NotReported { message: reason }) => message = format!("This connector {reason}."),
        Some(Reading::Failed { message: reason }) => {
            message = format!("Could not read the usage limits. {reason}");
        }
        None => {}
    }
    if reading {
        state = "reading…".into();
    }
    model.set_failed(matches!(view.reading, Some(Reading::Failed { .. })));
    model.set_reading(reading);
    model.set_state(state.into());
    model.set_message(message.into());
    model.set_rows(ModelRc::new(VecModel::from(rows)));
}

fn updated(read_at: &str, now: DateTime<Utc>) -> String {
    let Ok(at) = DateTime::parse_from_rfc3339(read_at) else {
        return String::new();
    };
    match (now - at.to_utc()).num_minutes() {
        ..1 => "updated just now".into(),
        minutes => format!("updated {} ago", span(minutes)),
    }
}

fn limit_rows(pools: &[Pool], now: DateTime<Utc>) -> Vec<UsageLimitRow> {
    let mut rows = Vec::new();
    for pool in pools {
        let state = pool.state.as_deref().filter(|state| *state != "available");
        rows.push(UsageLimitRow {
            heading: true,
            name: pool.name.as_ref().unwrap_or(&pool.id).into(),
            value: state.unwrap_or_default().into(),
            used: -1.0,
            ..Default::default()
        });
        rows.extend(pool.limits.iter().map(|limit| limit_row(limit, now)));
    }
    rows
}

fn limit_row(limit: &Limit, now: DateTime<Utc>) -> UsageLimitRow {
    let percent = limit.used_percent.or_else(|| {
        let whole = limit.limit.filter(|whole| *whole > 0.0)?;
        Some(limit.used? / whole * 100.0)
    });
    let (level, warning) = match limit.status.as_deref() {
        Some("exceeded") => ("exceeded", Some("limit reached")),
        _ if percent.is_some_and(|percent| percent >= 100.0) => ("exceeded", Some("limit reached")),
        Some("warning") => ("warning", Some("almost used up")),
        _ if percent.is_some_and(|percent| percent >= ALMOST_USED) => ("warning", Some("almost used up")),
        _ => ("", None),
    };
    let mut amounts = limit.amounts().into_iter();
    let value = amounts.next().unwrap_or_default();
    let note = warning.map(str::to_owned).into_iter().chain(amounts).chain(limit.resets_in(now));
    UsageLimitRow {
        heading: false,
        name: limit.name.as_ref().unwrap_or(&limit.id).into(),
        value: value.into(),
        note: capitalized(&note.collect::<Vec<_>>().join(" · ")).into(),
        used: percent.map_or(-1.0, |percent| (percent / 100.0) as f32),
        level: level.into(),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>, view: &Shared<super::ViewState>) {
    let (weak, controller, view) = (ui.as_weak(), controller.clone(), view.clone());
    ui.global::<UsageLimitsModel>().on_refresh(move || {
        let Some(ui) = weak.upgrade() else { return };
        let (controller, mut state) = (controller.borrow(), view.borrow_mut());
        let limits = &mut state.usage_limits;
        limits.start(&controller, true);
        sync(&ui, &controller, limits);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(limit: Limit) -> (String, String, String, f32) {
        let now = DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("date").to_utc();
        let row = limit_row(&limit, now);
        (row.value.into(), row.note.into(), row.level.into(), row.used)
    }

    #[test]
    fn a_limit_is_a_bar_only_when_its_used_part_is_known() {
        let reset = || Some("2030-01-01T02:10:00Z".to_owned());
        for (limit, value, note, level, used) in [
            (Limit { used_percent: Some(62.0), resets_at: reset(), ..Default::default() },
                "62% used", "Resets in 2h 10m", "", 0.62),
            (Limit { used_percent: Some(80.0), resets_at: reset(), ..Default::default() },
                "80% used", "Almost used up · resets in 2h 10m", "warning", 0.8),
            (Limit { used_percent: Some(40.0), status: Some("warning".into()), ..Default::default() },
                "40% used", "Almost used up", "warning", 0.4),
            (Limit { used_percent: Some(100.0), ..Default::default() },
                "100% used", "Limit reached", "exceeded", 1.0),
            (Limit { used: Some(5.0), limit: Some(20.0), remaining: Some(15.0), unit: Some("USD".into()), ..Default::default() },
                "5 of 20 USD used", "15 USD left", "", 0.25),
            (Limit { remaining: Some(120.0), unit: Some("credits".into()), ..Default::default() },
                "120 credits left", "", "", -1.0),
            (Limit { used: Some(3.0), limit: Some(0.0), ..Default::default() },
                "3 of 0 used", "", "", -1.0),
        ] {
            assert_eq!(row(limit), (value.into(), note.into(), level.into(), used));
        }
    }

    #[test]
    fn the_age_of_the_numbers_is_shown() {
        let now = DateTime::parse_from_rfc3339("2030-01-01T03:00:00Z").expect("date").to_utc();
        assert_eq!(updated("2030-01-01T02:59:30Z", now), "updated just now");
        assert_eq!(updated("2030-01-01T02:48:00Z", now), "updated 12m ago");
        assert_eq!(updated("2030-01-01T00:55:00Z", now), "updated 2h 5m ago");
    }
}
