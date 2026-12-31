//! Persisted agent and interface settings. These types grow additively through
//! serde defaults so a newer build can still read an older store.

use crate::agents::AgentId;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const MIN_SCALE_PERCENT: i32 = 75;
pub const MAX_SCALE_PERCENT: i32 = 150;
/// Size of the provider logos in the chat list; 100 is a 26px column.
pub const MIN_PROVIDER_LOGO_PERCENT: i32 = 50;
pub const MAX_PROVIDER_LOGO_PERCENT: i32 = 150;
pub const DEFAULT_PROVIDER_LOGO_PERCENT: i32 = 70;
pub const DEFAULT_MAX_SUBAGENTS: usize = 10;
pub const MIN_MAX_SUBAGENTS: usize = 1;
pub const MAX_MAX_SUBAGENTS: usize = 50;
pub const DEFAULT_KEPT_CHATS: usize = 5;
pub const MIN_KEPT_CHATS: usize = 1;
pub const MAX_KEPT_CHATS: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadSortBy {
    /// The order the user dragged the chats into.
    #[default]
    Custom,
    ChatName,
    Date,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThreadListSettings {
    pub sort_by: ThreadSortBy,
    pub ascending: bool,
}

/// Interface settings owned by the settings task. The prototype's `ui-scale`
/// file is the only pre-store value and is migrated on first load.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UiSettings {
    pub default_agent: Option<AgentId>,
    pub scale_percent: i32,
    pub provider_logo_percent: i32,
    pub chat_row_height: i32,
    pub subagent_row_height: i32,
    pub chat_row_gap: i32,
    pub subagent_row_gap: i32,
    pub chat_list_version: u8,
    pub theme: String,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub thread_list: ThreadListSettings,
    /// Older stores omitted it and used Date, descending, as the default sort.
    pub thread_sort_version: u8,
    pub collapsed_thread_groups: BTreeSet<String>,
    pub right_visible: bool,
    /// 0 Agent, 1 Git, 2 File Diff, 4 Issues.
    pub right_tab: i32,
    /// Layout schema of `right_tab`. Older stores omitted it and used the
    /// combined Git/File Diff tab and a terminal tab at index 2.
    pub right_tab_version: u8,
    pub right_width: f32,
    /// Loaded from older stores and ignored. Kept so existing profiles still
    /// deserialize and round-trip without losing the preference.
    pub git_manager_enabled: bool,
    pub chat_font_size: f32,
    pub input_font_size: f32,
    pub agent_font_size: f32,
    pub user_font_size: f32,
    pub text_spacing_percent: i32,
    pub thinking_expanded: bool,
    pub tool_expanded: bool,
    pub thinking_lines: usize,
    pub tool_lines: usize,
    /// Long File Diff lines wrap. Off, the code scrolls sideways.
    pub diff_wrap: bool,
    /// How many of the last opened chats a window keeps loaded, the open one
    /// included.
    pub kept_chats: usize,
    /// Keys the user changed, by action; the others have their defaults.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, String>,
}

impl UiSettings {
    pub const CURRENT_RIGHT_TAB_VERSION: u8 = 3;
    pub const CURRENT_THREAD_SORT_VERSION: u8 = 1;
    pub const CURRENT_CHAT_LIST_VERSION: u8 = 1;

    /// These settings with what `window` looks at: the panels, their widths
    /// and the folded groups. Each window keeps its own; all other fields are
    /// the same in every window of a server.
    pub(crate) fn keeping_view_of(mut self, window: &Self) -> Self {
        self.sidebar_visible = window.sidebar_visible;
        self.sidebar_width = window.sidebar_width;
        self.right_visible = window.right_visible;
        self.right_tab = window.right_tab;
        self.right_width = window.right_width;
        self.collapsed_thread_groups.clone_from(&window.collapsed_thread_groups);
        self
    }

    fn migrate_legacy(mut self) -> Self {
        if self.chat_list_version < Self::CURRENT_CHAT_LIST_VERSION {
            // Earlier saves wrote every field, including untouched defaults.
            let defaults = Self::default();
            for (value, old, new) in [
                (&mut self.chat_row_height, 36, defaults.chat_row_height),
                (&mut self.subagent_row_height, 28, defaults.subagent_row_height),
                (&mut self.chat_row_gap, 0, defaults.chat_row_gap),
                (&mut self.subagent_row_gap, 0, defaults.subagent_row_gap),
            ] {
                if *value == old {
                    *value = new;
                }
            }
            self.chat_list_version = Self::CURRENT_CHAT_LIST_VERSION;
        }
        if self.thread_sort_version < Self::CURRENT_THREAD_SORT_VERSION {
            if self.thread_list.sort_by == ThreadSortBy::Date && !self.thread_list.ascending {
                self.thread_list.sort_by = ThreadSortBy::Custom;
            }
            self.thread_sort_version = Self::CURRENT_THREAD_SORT_VERSION;
        }
        if self.right_tab_version < Self::CURRENT_RIGHT_TAB_VERSION {
            self.right_tab = match self.right_tab {
                2 if self.right_tab_version < 2 => 1,
                3 => 1,
                other => other,
            };
            self.right_tab_version = Self::CURRENT_RIGHT_TAB_VERSION;
        }
        self
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            default_agent: None,
            scale_percent: 100,
            provider_logo_percent: DEFAULT_PROVIDER_LOGO_PERCENT,
            chat_row_height: 30,
            subagent_row_height: 25,
            chat_row_gap: 5,
            subagent_row_gap: 3,
            chat_list_version: Self::CURRENT_CHAT_LIST_VERSION,
            theme: "midnight".into(),
            sidebar_visible: true,
            sidebar_width: 272.0,
            thread_list: ThreadListSettings::default(),
            thread_sort_version: Self::CURRENT_THREAD_SORT_VERSION,
            collapsed_thread_groups: BTreeSet::new(),
            right_visible: true,
            right_tab: 1,
            right_tab_version: Self::CURRENT_RIGHT_TAB_VERSION,
            right_width: 420.0,
            git_manager_enabled: false,
            chat_font_size: 13.0,
            input_font_size: 14.0,
            agent_font_size: 14.0,
            user_font_size: 14.0,
            text_spacing_percent: 120,
            thinking_expanded: false,
            tool_expanded: false,
            thinking_lines: 3,
            tool_lines: 2,
            diff_wrap: false,
            kept_chats: DEFAULT_KEPT_CHATS,
            shortcuts: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct LegacyUiSettings {
    default_agent: Option<AgentId>,
    scale_percent: i32,
    provider_logo_percent: i32,
    chat_row_height: i32,
    subagent_row_height: i32,
    chat_row_gap: i32,
    subagent_row_gap: i32,
    chat_list_version: u8,
    theme: String,
    sidebar_visible: bool,
    sidebar_width: f32,
    thread_list: ThreadListSettings,
    thread_sort_version: u8,
    collapsed_thread_groups: BTreeSet<String>,
    right_visible: bool,
    right_tab: i32,
    right_tab_version: u8,
    right_width: f32,
    git_manager_enabled: bool,
    chat_font_size: f32,
    input_font_size: f32,
    agent_font_size: f32,
    user_font_size: f32,
    text_spacing_percent: i32,
    thinking_expanded: bool,
    tool_expanded: bool,
    thinking_lines: usize,
    tool_lines: usize,
    diff_wrap: bool,
    kept_chats: usize,
    shortcuts: BTreeMap<String, String>,
}

impl Default for LegacyUiSettings {
    fn default() -> Self {
        let ui = UiSettings::default();
        Self {
            default_agent: ui.default_agent,
            scale_percent: ui.scale_percent,
            provider_logo_percent: ui.provider_logo_percent,
            chat_row_height: ui.chat_row_height,
            subagent_row_height: ui.subagent_row_height,
            chat_row_gap: ui.chat_row_gap,
            subagent_row_gap: ui.subagent_row_gap,
            chat_list_version: 0,
            theme: ui.theme,
            sidebar_visible: ui.sidebar_visible,
            sidebar_width: ui.sidebar_width,
            thread_list: ui.thread_list,
            thread_sort_version: 0,
            collapsed_thread_groups: ui.collapsed_thread_groups,
            right_visible: ui.right_visible,
            right_tab: ui.right_tab,
            right_tab_version: 1,
            right_width: ui.right_width,
            git_manager_enabled: ui.git_manager_enabled,
            chat_font_size: ui.chat_font_size,
            input_font_size: ui.input_font_size,
            agent_font_size: ui.agent_font_size,
            user_font_size: ui.user_font_size,
            text_spacing_percent: ui.text_spacing_percent,
            thinking_expanded: ui.thinking_expanded,
            tool_expanded: ui.tool_expanded,
            thinking_lines: ui.thinking_lines,
            tool_lines: ui.tool_lines,
            diff_wrap: ui.diff_wrap,
            kept_chats: ui.kept_chats,
            shortcuts: ui.shortcuts,
        }
    }
}

impl<'de> Deserialize<'de> for UiSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let ui = LegacyUiSettings::deserialize(deserializer)?;
        Ok(UiSettings {
            default_agent: ui.default_agent,
            scale_percent: ui.scale_percent,
            provider_logo_percent: ui.provider_logo_percent,
            chat_row_height: ui.chat_row_height,
            subagent_row_height: ui.subagent_row_height,
            chat_row_gap: ui.chat_row_gap,
            subagent_row_gap: ui.subagent_row_gap,
            chat_list_version: ui.chat_list_version,
            theme: ui.theme,
            sidebar_visible: ui.sidebar_visible,
            sidebar_width: ui.sidebar_width,
            thread_list: ui.thread_list,
            thread_sort_version: ui.thread_sort_version,
            collapsed_thread_groups: ui.collapsed_thread_groups,
            right_visible: ui.right_visible,
            right_tab: ui.right_tab,
            right_tab_version: ui.right_tab_version,
            right_width: ui.right_width,
            git_manager_enabled: ui.git_manager_enabled,
            chat_font_size: ui.chat_font_size,
            input_font_size: ui.input_font_size,
            agent_font_size: ui.agent_font_size,
            user_font_size: ui.user_font_size,
            text_spacing_percent: ui.text_spacing_percent,
            thinking_expanded: ui.thinking_expanded,
            tool_expanded: ui.tool_expanded,
            thinking_lines: ui.thinking_lines,
            tool_lines: ui.tool_lines,
            diff_wrap: ui.diff_wrap,
            kept_chats: ui.kept_chats,
            shortcuts: ui.shortcuts,
        }
        .migrate_legacy())
    }
}

impl UiSettings {
    #[must_use]
    pub fn valid_scale(percent: i32) -> bool {
        (MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT).contains(&percent) && percent % 5 == 0
    }

    /// Saved theme names, in the order of `Theme.names` in `ui/theme.slint`.
    pub const THEMES: [&'static str; 12] = [
        "midnight", "graphite", "ember", "forest", "ocean", "plum", "rose", "onyx",
        "daylight", "paper", "sage", "lilac",
    ];

    /// Maps a saved theme name to its appearance choice. Unknown names from
    /// older stores fall back to the default palette.
    #[must_use]
    pub fn theme_index(&self) -> i32 {
        let name = match self.theme.to_ascii_lowercase() {
            name if name == "light" => "daylight".into(),
            name => name,
        };
        Self::THEMES
            .iter()
            .position(|theme| *theme == name)
            .unwrap_or(0) as i32
    }

    #[must_use]
    pub fn theme_name(index: i32) -> &'static str {
        usize::try_from(index)
            .ok()
            .and_then(|index| Self::THEMES.get(index))
            .copied()
            .unwrap_or(Self::THEMES[0])
    }

    pub fn validate(&self) -> Result<(), String> {
        if !Self::valid_scale(self.scale_percent) {
            return Err(format!(
                "scale {} must be {MIN_SCALE_PERCENT}..={MAX_SCALE_PERCENT} in steps of 5",
                self.scale_percent
            ));
        }
        if !(MIN_PROVIDER_LOGO_PERCENT..=MAX_PROVIDER_LOGO_PERCENT)
            .contains(&self.provider_logo_percent)
            || self.provider_logo_percent % 5 != 0
        {
            return Err(format!(
                "provider logo size {} must be {MIN_PROVIDER_LOGO_PERCENT}..={MAX_PROVIDER_LOGO_PERCENT} in steps of 5",
                self.provider_logo_percent
            ));
        }
        for (name, value, range) in [
            ("chat row height", self.chat_row_height, 24..=64),
            ("subagent row height", self.subagent_row_height, 24..=64),
            ("gap between chats", self.chat_row_gap, 0..=16),
            ("gap inside threads", self.subagent_row_gap, 0..=16),
        ] {
            if !range.contains(&value) {
                return Err(format!(
                    "{name} must be {}..={} px",
                    range.start(),
                    range.end()
                ));
            }
        }
        if !(100..=160).contains(&self.text_spacing_percent) || self.text_spacing_percent % 5 != 0 {
            return Err("text spacing must be 100..=160 in steps of 5".into());
        }
        for (name, value) in [
            ("sidebar width", self.sidebar_width),
            ("right width", self.right_width),
            ("chat font size", self.chat_font_size),
            ("input font size", self.input_font_size),
            ("agent font size", self.agent_font_size),
            ("user font size", self.user_font_size),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(format!("{name} must be a positive finite number"));
            }
        }
        if !matches!(self.right_tab, 0 | 1 | 2 | 4) {
            return Err(format!("right tab {} is out of range", self.right_tab));
        }
        if !(MIN_KEPT_CHATS..=MAX_KEPT_CHATS).contains(&self.kept_chats) {
            return Err(format!("chats kept loaded must be {MIN_KEPT_CHATS}..={MAX_KEPT_CHATS}"));
        }
        if self.thinking_lines == 0 || self.tool_lines == 0 {
            return Err("visible line defaults must be positive".into());
        }
        Ok(())
    }
}

/// Host-enforced safety limits. Unlike [`UiSettings`], these are policy that
/// the controller, the desktop app and the headless host all apply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicySettings {
    #[serde(default = "default_max_subagents")]
    pub max_subagents: usize,
}

fn default_max_subagents() -> usize {
    DEFAULT_MAX_SUBAGENTS
}

impl Default for PolicySettings {
    fn default() -> Self {
        Self {
            max_subagents: DEFAULT_MAX_SUBAGENTS,
        }
    }
}

impl PolicySettings {
    #[must_use]
    pub fn valid_max_subagents(limit: usize) -> bool {
        (MIN_MAX_SUBAGENTS..=MAX_MAX_SUBAGENTS).contains(&limit)
    }

    pub fn validate_max_subagents(limit: usize) -> Result<(), String> {
        if Self::valid_max_subagents(limit) {
            Ok(())
        } else {
            Err(format!(
                "max subagents {limit} must be {MIN_MAX_SUBAGENTS}..={MAX_MAX_SUBAGENTS}"
            ))
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        Self::validate_max_subagents(self.max_subagents)
    }
}

/// Launch configuration for one stable adapter identity. Derived paths and
/// status are not persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSetting {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Kept for profiles archived in older app versions.
    pub archived: bool,
    pub enabled: bool,
    pub command: String,
    pub args: String,
    pub env: String,
    #[serde(default)]
    pub peer_send: PeerSendPolicy,
    /// Whether messages may go into a running turn with `_session/steering`.
    /// On unless the user turns it off.
    pub steering: bool,
    /// ID of the mode that new sessions start in. Empty leaves it to the adapter.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_mode: String,
    /// The modes that the last session of this connector offered.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<AgentMode>,
}

impl Default for AgentSetting {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            archived: false,
            enabled: false,
            command: String::new(),
            args: String::new(),
            env: String::new(),
            peer_send: PeerSendPolicy::default(),
            steering: true,
            default_mode: String::new(),
            modes: Vec::new(),
        }
    }
}

/// One session mode that an adapter offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentMode {
    pub id: String,
    pub name: String,
}

/// Owner-configured admission policy for sends made by chats using a connector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerSendPolicy {
    #[default]
    Default,
    Approval,
    Deny,
}

impl AgentSetting {
    pub fn is_enabled(&self) -> bool {
        self.enabled && !self.archived
    }

    /// The default mode with the name its adapter gives it.
    pub fn start_mode(&self) -> Option<AgentMode> {
        if self.default_mode.is_empty() {
            return None;
        }
        let known = self.modes.iter().find(|mode| mode.id == self.default_mode);
        Some(known.cloned().unwrap_or_else(|| AgentMode {
            id: self.default_mode.clone(),
            name: self.default_mode.clone(),
        }))
    }
}

/// All configurable adapters, keyed by stable ID in `id`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    pub agents: Vec<AgentSetting>,
    // Prevent legacy IDs from falling back to PATH after explicit deletion.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_builtins: Vec<AgentId>,
}

impl AgentSettings {
    pub fn get(&self, agent: AgentId) -> Option<&AgentSetting> {
        let id = agent.as_str();
        self.agents.iter().find(|setting| setting.id == id)
    }

    pub fn ids(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.agents
            .iter()
            .filter_map(|setting| AgentId::parse(&setting.id))
    }

    pub fn is_missing(&self, agent: AgentId) -> bool {
        if agent.is_profile() {
            self.get(agent).is_none()
        } else {
            self.removed_builtins.contains(&agent)
        }
    }

    pub fn name(&self, agent: AgentId) -> &str {
        self.get(agent)
            .map(|setting| setting.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| agent.display_name())
    }

    pub fn available_for_new(&self, agent: AgentId) -> bool {
        self.get(agent)
            .map_or_else(|| !self.is_missing(agent), AgentSetting::is_enabled)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        for agent in &self.agents {
            if agent.id.trim().is_empty() {
                return Err("agent id must not be empty".into());
            }
            if !ids.insert(agent.id.as_str()) {
                return Err(format!("duplicate agent id {}", agent.id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod steering_tests {
    use super::AgentSetting;

    #[test]
    fn steering_is_on_until_the_user_turns_it_off() {
        let read = |json: &str| serde_json::from_str::<AgentSetting>(json).unwrap();
        assert!(read(r#"{"id":"codex"}"#).steering);
        let off = AgentSetting { steering: false, ..Default::default() };
        assert!(!read(&serde_json::to_string(&off).unwrap()).steering);
    }
}

#[cfg(test)]
mod kept_chats_tests {
    use super::UiSettings;

    #[test]
    fn five_chats_are_kept_and_the_number_has_limits() {
        let read = |json: &str| serde_json::from_str::<UiSettings>(json).unwrap();
        assert_eq!(read("{}").kept_chats, 5);
        for (kept_chats, valid) in [(0, false), (1, true), (20, true), (21, false)] {
            let settings = UiSettings { kept_chats, ..UiSettings::default() };
            assert_eq!(settings.validate().is_ok(), valid, "{kept_chats}");
        }
    }
}
