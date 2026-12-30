//! Headless building blocks shared by the Akerflux desktop application and tests.

// A server-only build leaves out the window, so code only the window uses is idle there.
#![cfg_attr(not(feature = "desktop"), allow(dead_code, unused_imports))]

pub mod acp;
pub mod agents;
pub mod aliases;
pub mod api;
pub mod app;
pub mod browser;
pub mod build_info;
pub mod cli;
#[cfg(unix)]
pub mod connection_check;
pub mod desktop_sync;
pub mod domain;
mod diagnostics;
pub mod git_diff;
pub mod git_panel;
#[cfg(unix)]
pub mod host;
pub mod issues;
mod jobs;
pub mod keep_awake;
#[cfg(unix)]
pub mod link;
#[cfg(unix)]
pub mod server_connection;
#[cfg(unix)]
pub mod server_install;
#[cfg(unix)]
pub mod server_startup;
pub mod limits;
pub mod managed;
pub mod markdown;
pub mod mcp;
pub mod model_catalog;
pub mod project_folders;
pub mod main_checkout;
pub(crate) mod main_push;
pub mod project_storage;
pub mod script_fields;
mod script_runs;
pub mod server_files;
pub mod scripts;
pub mod shell_env;
pub mod skill_parts;
pub mod skills;
pub mod store;
mod system_terminal;
#[cfg(feature = "desktop")]
pub mod ui;
#[cfg(feature = "desktop")]
pub mod ui_scale;
pub mod voice;
pub mod worktrees;
