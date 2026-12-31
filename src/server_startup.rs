//! Whether a server starts with the system or when a window connects. A
//! server-only build starts when its machine starts, as a systemd user unit
//! with lingering. A desktop build starts with the desktop session from XDG
//! autostart, so its tray icon is there. A change decides only the next start:
//! the running server and its agents go on. A profile in a temporary folder is
//! a test's or a trial's: it leaves the account's configuration alone.

use crate::build_info::BuildInfo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The user's own choice, in the server's profile. Without it the server
/// starts with the system.
const CHOICE: &str = "startup.json";

/// How a server starts, as its machine has it now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Startup {
    /// It starts with the system: its unit is enabled or its autostart entry is there.
    pub system: bool,
    /// The state in words.
    pub description: String,
    /// Why the choice cannot change on that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// The enabled systemd user unit that starts the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Choice {
    system: bool,
}

/// The systemd unit of the server of `profile`, without `.service`.
#[must_use]
pub fn unit_name(profile: &Path) -> String {
    let default = crate::api::Profile::default_profile().ok().map(|profile| profile.dir().to_owned());
    name_for(profile, default.as_deref())
}

fn name_for(profile: &Path, default: Option<&Path>) -> String {
    if default == Some(profile) {
        return "akerflux-server".into();
    }
    let hash = format!("{:x}", Sha256::digest(profile.as_os_str().as_encoded_bytes()));
    format!("akerflux-server-{}", &hash[..8])
}

/// The state of the server of `profile` on this machine.
#[must_use]
pub fn status(profile: &Path) -> Startup {
    match System::here() {
        Ok(system) => system.status(profile),
        Err(reason) => Startup { description: ON_DEMAND.into(), unavailable: Some(reason), ..Startup::default() },
    }
}

/// Keeps the user's choice and sets the start up that way.
pub fn choose(profile: &Path, system: bool) -> Result<Startup, String> {
    System::here()?.choose(profile, system)
}

/// The choice the profile keeps, or start with the system: what an install does.
pub fn apply_saved(profile: &Path) -> Result<Startup, String> {
    System::here()?.apply_saved(profile)
}

/// Starts the server of `profile` through its systemd user unit when there is
/// one, so `systemctl --user stop` stops it again. Returns the unit, or `None`
/// when there is no such unit.
pub fn start_unit(profile: &Path) -> Option<Result<String, String>> {
    System::here().ok()?.start_unit(profile)
}

const ON_DEMAND: &str = "Starts when a window connects.";

/// Removes the autostart entries that servers of temporary profiles left
/// behind. The server of `profile` calls it regularly.
pub fn remove_leftovers(profile: &Path) {
    if let Ok(system) = System::here() {
        system.remove_leftovers(profile);
    }
}

const TEMPORARY: &str = "a profile in a temporary folder does not start with the system";

/// The tools and folders of a machine. Tests bring their own.
pub struct System {
    pub systemctl: PathBuf,
    pub loginctl: PathBuf,
    /// `$XDG_CONFIG_HOME`, where systemd user units and autostart entries live.
    pub config: PathBuf,
    /// The executable that the system starts.
    pub program: PathBuf,
    /// A desktop build, which has a tray.
    pub desktop: bool,
    /// The default profile, whose unit has the plain name.
    pub default_profile: Option<PathBuf>,
}

impl System {
    pub fn here() -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err("only on Linux for now".into());
        }
        let program = crate::build_info::program().map_err(|error| error.to_string())?;
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
            .ok_or("there is no home folder")?;
        Ok(Self {
            systemctl: "systemctl".into(),
            loginctl: "loginctl".into(),
            config,
            program,
            desktop: BuildInfo::current().kind == "desktop",
            default_profile: crate::api::Profile::default_profile().ok().map(|profile| profile.dir().to_owned()),
        })
    }

    fn name(&self, profile: &Path) -> String {
        name_for(profile, self.default_profile.as_deref())
    }

    /// A temporary profile changes only a configuration folder that is
    /// temporary too, as the one a test brings.
    fn keeps_off(&self, profile: &Path) -> bool {
        temporary(profile) && !temporary(&self.config)
    }

    /// Removes each entry that Akerflux wrote for a temporary profile that is
    /// gone. The profile of an installation is never in a temporary folder.
    pub fn remove_leftovers(&self, profile: &Path) {
        if self.keeps_off(profile) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(self.config.join("autostart")) else { return };
        for path in entries.flatten().map(|entry| entry.path()) {
            if left_over(&path) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn unit_path(&self, name: &str) -> PathBuf {
        self.config.join("systemd/user").join(format!("{name}.service"))
    }

    fn autostart_path(&self, name: &str) -> PathBuf {
        self.config.join("autostart").join(format!("{name}.desktop"))
    }

    fn words(&self, profile: &Path) -> Vec<String> {
        let mut words = vec![
            self.program.display().to_string(),
            "--profile".into(),
            profile.display().to_string(),
            "host".into(),
            "start".into(),
        ];
        if self.desktop {
            words.push("--tray".into());
        }
        words
    }

    fn exec_line(&self, profile: &Path) -> String {
        let exec = self.words(profile).iter().map(|word| systemd_quote(word)).collect::<Vec<_>>().join(" ");
        format!("ExecStart={exec}")
    }

    fn run(&self, program: &Path, args: &[&str]) -> Result<(bool, String, String), String> {
        let mut command = Command::new(program);
        command.args(args);
        // A server started over SSH may have lost the session's variables.
        #[cfg(unix)]
        if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            // SAFETY: getuid has no preconditions and cannot fail.
            command.env("XDG_RUNTIME_DIR", format!("/run/user/{}", unsafe { libc::getuid() }));
        }
        let output = command.output().map_err(|error| format!("{} is missing: {error}", program.display()))?;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
        Ok((output.status.success(), text(&output.stdout), text(&output.stderr)))
    }

    fn systemctl(&self, args: &[&str]) -> Result<(bool, String, String), String> {
        let mut all = vec!["--user"];
        all.extend_from_slice(args);
        self.run(&self.systemctl, &all)
    }

    /// Whether the unit is enabled, or why systemd cannot say.
    fn unit_enabled(&self, unit: &str) -> Result<bool, String> {
        let (_, state, error) = self.systemctl(&["is-enabled", unit])?;
        if state.is_empty() && !error.contains("No such file") && !error.contains("not found") {
            return Err("the systemd user manager does not answer".into());
        }
        Ok(state == "enabled" || state == "enabled-runtime")
    }

    fn linger(&self) -> bool {
        #[cfg(unix)]
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() }.to_string();
        #[cfg(not(unix))]
        let uid = String::new();
        self.run(&self.loginctl, &["show-user", &uid, "--property=Linger", "--value"])
            .is_ok_and(|(_, value, _)| value == "yes")
    }

    #[must_use]
    pub fn status(&self, profile: &Path) -> Startup {
        let mut startup = self.found(profile);
        if self.keeps_off(profile) {
            startup.unavailable = Some(TEMPORARY.into());
        }
        startup
    }

    fn found(&self, profile: &Path) -> Startup {
        let name = self.name(profile);
        let unit = format!("{name}.service");
        let enabled = self.unit_enabled(&unit);
        if autostart_present(&self.autostart_path(&name)) {
            return Startup {
                system: true,
                description: "Starts with the desktop session, with the tray icon.".into(),
                unit: enabled.ok().filter(|on| *on).map(|_| unit),
                ..Startup::default()
            };
        }
        match enabled {
            Ok(true) => Startup {
                system: true,
                description: if self.linger() {
                    format!("Starts when the machine starts ({unit}).")
                } else {
                    "Starts at login; `loginctl enable-linger` starts it at boot.".into()
                },
                unit: Some(unit),
                ..Startup::default()
            },
            Ok(false) => Startup { description: ON_DEMAND.into(), ..Startup::default() },
            // A desktop build does not need systemd.
            Err(_) if self.desktop => Startup { description: ON_DEMAND.into(), ..Startup::default() },
            Err(reason) => Startup { description: ON_DEMAND.into(), unavailable: Some(reason), ..Startup::default() },
        }
    }

    pub fn choose(&self, profile: &Path, system: bool) -> Result<Startup, String> {
        if self.keeps_off(profile) {
            return Ok(self.status(profile));
        }
        let text = serde_json::to_string(&Choice { system }).map_err(|error| error.to_string())?;
        write(&profile.join(CHOICE), &text)?;
        self.set(profile, system)
    }

    pub fn apply_saved(&self, profile: &Path) -> Result<Startup, String> {
        let saved = std::fs::read(profile.join(CHOICE)).ok();
        let choice = saved.and_then(|bytes| serde_json::from_slice::<Choice>(&bytes).ok());
        self.set(profile, choice.is_none_or(|choice| choice.system))
    }

    /// Never starts or stops the server: `enable` and `disable` without `--now`.
    fn set(&self, profile: &Path, system: bool) -> Result<Startup, String> {
        if self.keeps_off(profile) {
            return Ok(self.status(profile));
        }
        let name = self.name(profile);
        let unit = format!("{name}.service");
        let autostart = self.autostart_path(&name);
        if system && self.desktop {
            let exec = self.words(profile).iter().map(|word| desktop_quote(word)).collect::<Vec<_>>().join(" ");
            write(
                &autostart,
                &format!(
                    "[Desktop Entry]\nType=Application\nName=Akerflux server\nExec={exec}\nIcon=akerflux\nNoDisplay=true\nTerminal=false\n"
                ),
            )?;
        } else if system {
            let exec = self.exec_line(profile);
            write(
                &self.unit_path(&name),
                &format!(
                    "[Unit]\nDescription=Akerflux server\n\n[Service]\n{exec}\nRestart=on-failure\n\
                     # 3: another server holds the profile already.\nRestartPreventExitStatus=3\n\n\
                     [Install]\nWantedBy=default.target\n"
                ),
            )?;
            let (reloaded, _, error) = self.systemctl(&["daemon-reload"])?;
            if !reloaded {
                return Err(format!("the systemd user manager does not answer ({error})"));
            }
            let (enabled, _, error) = self.systemctl(&["enable", &unit])?;
            if !enabled {
                return Err(format!("could not enable {unit}: {error}"));
            }
            // Without lingering the unit waits for a login. The status says
            // so when the system does not allow it.
            if !self.linger() {
                let _ = self.run(&self.loginctl, &["enable-linger"]);
            }
        } else {
            if autostart.exists() {
                std::fs::remove_file(&autostart).map_err(|error| format!("{}: {error}", autostart.display()))?;
            }
            if self.unit_enabled(&unit).unwrap_or(false) {
                let (disabled, _, error) = self.systemctl(&["disable", &unit])?;
                if !disabled {
                    return Err(format!("could not disable {unit}: {error}"));
                }
            }
        }
        Ok(self.status(profile))
    }

    /// See [`start_unit`]. The unit may come from an install or be written by
    /// hand, so whatever it runs is the server of this profile.
    pub fn start_unit(&self, profile: &Path) -> Option<Result<String, String>> {
        let name = self.name(profile);
        if !self.unit_path(&name).is_file() {
            return None;
        }
        let unit = format!("{name}.service");
        Some(match self.systemctl(&["start", &unit]) {
            Ok((true, _, _)) => Ok(unit),
            Ok((false, _, error)) => Err(format!("could not start {unit}: {error}")),
            Err(error) => Err(error),
        })
    }
}

fn temporary(path: &Path) -> bool {
    let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let path = resolved(path);
    [std::env::temp_dir(), "/tmp".into(), "/var/tmp".into()].iter().any(|root| path.starts_with(resolved(root)))
}

fn left_over(entry: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(entry) else { return false };
    let Some(exec) = text.lines().find_map(|line| line.strip_prefix("Exec=")) else { return false };
    let words = desktop_words(exec);
    let [_, flag, profile, ..] = words.as_slice() else { return false };
    let profile = Path::new(profile);
    // The name ties the entry to its profile, so only our own entries match.
    let ours = format!("{}.desktop", name_for(profile, None));
    flag == "--profile"
        && entry.file_name().is_some_and(|name| name == ours.as_str())
        && temporary(profile)
        && !profile.exists()
}

fn autostart_present(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| !text.lines().any(|line| line.trim() == "Hidden=true"))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let error = |error: std::io::Error| format!("{}: {error}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(error)?;
    }
    std::fs::write(path, text).map_err(error)
}

/// A word of a systemd `ExecStart` line.
fn systemd_quote(word: &str) -> String {
    let escaped = word.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    format!("\"{escaped}\"")
}

/// A word of a desktop entry `Exec` line: quoted, then escaped as a string.
fn desktop_quote(word: &str) -> String {
    let mut quoted = String::from("\"");
    for character in word.chars() {
        if matches!(character, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(character);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\").replace('%', "%%")
}

/// The words of an `Exec` line that [`desktop_quote`] wrote.
fn desktop_words(exec: &str) -> Vec<String> {
    let exec = exec.replace("%%", "%").replace("\\\\", "\\");
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut characters = exec.chars();
    while let Some(character) = characters.next() {
        match (character, &mut word) {
            ('"', None) => word = Some(String::new()),
            ('"', Some(_)) => words.extend(word.take()),
            ('\\', Some(word)) => word.extend(characters.next()),
            (_, Some(word)) => word.push(character),
            (_, None) => {}
        }
    }
    words
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake `systemctl` and `loginctl` that keep their state in files.
    fn fake_system(dir: &Path, desktop: bool) -> System {
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let script = |name: &str, body: &str| {
            let path = tools.join(name);
            std::fs::write(&path, format!("#!/bin/sh\necho \"$*\" >> {}/calls\n{body}\n", dir.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let state = dir.join("enabled");
        let systemctl = script(
            "systemctl",
            &format!(
                "case \"$2\" in\n  is-enabled) if [ -e {0} ]; then echo enabled; else echo disabled; exit 1; fi ;;\n  \
                 enable) touch {0} ;;\n  disable) rm -f {0} ;;\nesac",
                state.display()
            ),
        );
        let loginctl = script("loginctl", "echo yes");
        System {
            systemctl,
            loginctl,
            config: dir.join("config"),
            program: PathBuf::from("/opt/a b/akerflux"),
            desktop,
            default_profile: Some(dir.join("default")),
        }
    }

    #[test]
    fn a_server_only_build_starts_as_a_user_unit_and_keeps_the_users_choice() {
        let dir = tempfile::tempdir().unwrap();
        let system = fake_system(dir.path(), false);
        let profile = dir.path().join("default");
        std::fs::create_dir_all(&profile).unwrap();
        assert!(!system.status(&profile).system);

        let started = system.apply_saved(&profile).unwrap();
        assert!(started.system, "with the system by default");
        assert_eq!(started.unit.as_deref(), Some("akerflux-server.service"));
        let unit = std::fs::read_to_string(dir.path().join("config/systemd/user/akerflux-server.service")).unwrap();
        let exec = format!("ExecStart=\"/opt/a b/akerflux\" \"--profile\" \"{}\" \"host\" \"start\"\n", profile.display());
        assert!(unit.contains(&exec), "{unit}");

        let chosen = system.choose(&profile, false).unwrap();
        assert!(!chosen.system);
        assert!(system.apply_saved(&profile).is_ok_and(|kept| !kept.system), "an install keeps the choice");
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert!(!calls.contains("--now") && !calls.contains("stop") && !calls.contains("restart"), "{calls}");
    }

    #[test]
    fn a_desktop_build_starts_with_the_desktop_session_and_its_tray() {
        let dir = tempfile::tempdir().unwrap();
        let system = fake_system(dir.path(), true);
        let profile = dir.path().join("other profile");
        std::fs::create_dir_all(&profile).unwrap();
        let started = system.choose(&profile, true).unwrap();
        assert!(started.system && started.description.contains("tray"), "{started:?}");
        let name = system.name(&profile);
        assert!(name.starts_with("akerflux-server-") && name.len() == "akerflux-server-".len() + 8);
        let entry = std::fs::read_to_string(dir.path().join(format!("config/autostart/{name}.desktop"))).unwrap();
        assert!(entry.contains("\"/opt/a b/akerflux\" \"--profile\""), "{entry}");
        assert!(entry.contains("\"start\" \"--tray\"\n"), "{entry}");
        assert!(!system.choose(&profile, false).unwrap().system);
        assert!(!dir.path().join(format!("config/autostart/{name}.desktop")).exists());
    }

    #[test]
    fn a_server_starts_through_the_unit_of_its_profile_whatever_the_unit_runs() {
        let dir = tempfile::tempdir().unwrap();
        let system = fake_system(dir.path(), false);
        let profile = dir.path().join("default");
        std::fs::create_dir_all(&profile).unwrap();
        assert!(system.start_unit(&profile).is_none(), "no unit");
        // A unit written by hand, as on a machine set up before installs wrote one.
        let units = dir.path().join("config/systemd/user");
        std::fs::create_dir_all(&units).unwrap();
        std::fs::write(units.join("akerflux-server.service"), "[Service]\nExecStart=/bin/sh -c '%h/.local/bin/akerflux host start'\n").unwrap();
        assert_eq!(system.start_unit(&profile), Some(Ok("akerflux-server.service".into())));
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert!(calls.lines().any(|line| line == "--user start akerflux-server.service"), "{calls}");
        assert!(system.start_unit(&dir.path().join("other")).is_none(), "the unit of another profile");
        let silent = System { systemctl: dir.path().join("missing"), ..fake_system(dir.path(), false) };
        assert!(matches!(silent.start_unit(&profile), Some(Err(_))), "no systemctl: the caller starts it directly");
    }

    #[test]
    fn a_temporary_profile_leaves_the_accounts_configuration_alone() {
        let dir = tempfile::tempdir().unwrap();
        // Stands for the account's folder: nothing can be written there.
        let system = System { config: "/nonexistent/config".into(), ..fake_system(dir.path(), true) };
        let profile = dir.path().join("trial");
        std::fs::create_dir_all(&profile).unwrap();
        for state in [system.choose(&profile, true), system.apply_saved(&profile), system.choose(&profile, false)] {
            let state = state.unwrap();
            assert!(!state.system && state.unavailable.as_deref() == Some(TEMPORARY), "{state:?}");
        }
        assert!(!profile.join(CHOICE).exists());
    }

    #[test]
    fn only_the_entries_of_temporary_profiles_that_are_gone_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let system = fake_system(dir.path(), true);
        let entry = |profile: &Path| system.autostart_path(&system.name(profile));
        let add = |profile: &Path| {
            std::fs::create_dir_all(profile).unwrap();
            system.choose(profile, true).unwrap();
            entry(profile)
        };
        let gone = dir.path().join("gone \"$100%\"");
        let left = add(&gone);
        let alive = add(&dir.path().join("alive"));
        let main = add(&dir.path().join("default"));
        std::fs::remove_dir_all(&gone).unwrap();
        std::fs::remove_dir_all(dir.path().join("default")).unwrap();
        // An installation whose profile is away for now, on a drive not mounted.
        let away = Path::new("/nonexistent/profile");
        system.set(away, true).unwrap();
        let other = left.with_file_name("akerflux-server-00000000.desktop");
        std::fs::copy(&left, &other).unwrap();

        system.remove_leftovers(&dir.path().join("alive"));
        assert!(!left.exists(), "left over");
        assert!(alive.exists() && main.exists() && entry(away).exists() && other.exists());
    }

    #[test]
    fn exec_words_are_quoted_for_systemd_and_desktop_entries() {
        let word = "/a b/\\ \"q\" `$x%%";
        assert_eq!(desktop_words(&format!("{} \"next\"", desktop_quote(word))), [word, "next"]);
        assert_eq!(systemd_quote("/a b/$x%y\"z"), "\"/a b/$$x%%y\\\"z\"");
        assert_eq!(desktop_quote("/a b/$x%"), "\"/a b/\\\\$x%%\"");
    }
}
