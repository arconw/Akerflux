//! The identity of this build, so a window and a server can compare versions.

use serde::{Deserialize, Serialize};

pub(crate) const VERSION: &str = env!("AKERFLUX_BUILD_VERSION");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub version: String,
    pub commit: String,
    /// Commit time in Unix seconds; orders two builds. Zero when unknown.
    pub time: u64,
    pub target: String,
    /// `desktop` for a build with the window, `server` for a server-only build.
    pub kind: String,
}

impl BuildInfo {
    #[must_use]
    pub fn current() -> Self {
        Self {
            version: VERSION.into(),
            commit: env!("AKERFLUX_BUILD_COMMIT").into(),
            time: env!("AKERFLUX_BUILD_TIME").parse().unwrap_or(0),
            target: env!("AKERFLUX_BUILD_TARGET").into(),
            kind: if cfg!(feature = "desktop") { "desktop" } else { "server" }.into(),
        }
    }

    #[must_use]
    pub fn short_commit(&self) -> &str {
        self.commit.get(..10).unwrap_or(&self.commit)
    }

    /// How a server build compares with this window's build.
    #[must_use]
    pub fn compare(&self, server: &Self) -> VersionMatch {
        if self.commit == server.commit && self.commit != "unavailable" {
            VersionMatch::Same
        } else if self.time == 0 || server.time == 0 {
            VersionMatch::Unknown
        } else if server.time > self.time {
            VersionMatch::ServerNewer
        } else if server.time < self.time {
            VersionMatch::ServerOlder
        } else {
            VersionMatch::Unknown
        }
    }
}

/// The executable of this program, for starting it again or handing it to
/// agents and MCP. After an update replaced the file, Linux names the running
/// one `PATH (deleted)`; the new build at PATH is the one to start.
pub fn program() -> std::io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?;
    Ok(match path.to_str().and_then(|text| text.strip_suffix(" (deleted)")) {
        Some(text) => text.into(),
        None => path,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionMatch {
    Same,
    ServerOlder,
    ServerNewer,
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(commit: &str, time: u64) -> BuildInfo {
        BuildInfo {
            version: "0.1.0".into(),
            commit: commit.into(),
            time,
            target: "x86_64-unknown-linux-gnu".into(),
            kind: "desktop".into(),
        }
    }

    #[test]
    fn a_newer_server_is_never_treated_as_outdated() {
        let window = build("a", 100);
        assert_eq!(window.compare(&build("a", 100)), VersionMatch::Same);
        assert_eq!(window.compare(&build("b", 50)), VersionMatch::ServerOlder);
        assert_eq!(window.compare(&build("c", 150)), VersionMatch::ServerNewer);
        assert_eq!(window.compare(&build("d", 0)), VersionMatch::Unknown);
    }
}
