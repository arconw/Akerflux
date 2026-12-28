#[cfg(not(target_os = "linux"))]
pub(super) fn facts() -> Vec<String> {
    Vec::new()
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeSet;
    use std::env;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const DESKTOPS: &[&str] = &[
        "kde",
        "plasma",
        "gnome",
        "ubuntu",
        "pop",
        "cinnamon",
        "mate",
        "xfce",
        "lxqt",
        "lxde",
        "pantheon",
        "deepin",
        "budgie",
        "cosmic",
        "sway",
        "hyprland",
        "niri",
        "i3",
        "enlightenment",
    ];
    const COMPOSITORS: &[&str] = &[
        "kwin_wayland",
        "kwin_x11",
        "gnome-shell",
        "mutter",
        "Xorg",
        "Xwayland",
        "sway",
        "Hyprland",
        "niri",
        "weston",
        "wayfire",
        "labwc",
        "river",
        "cage",
        "cosmic-comp",
        "muffin",
        "marco",
        "xfwm4",
        "picom",
        "i3",
        "openbox",
    ];
    const CLIPBOARD_MANAGERS: &[&str] = &[
        "klipper",
        "plasmashell",
        "copyq",
        "gpaste-daemon",
        "clipit",
        "parcellite",
        "xfce4-clipman",
        "cliphist",
        "clipse",
        "greenclip",
        "autocutsel",
        "diodon",
        "wl-clip-persist",
    ];
    const INPUT_PROCESSES: &[&str] = &[
        "ibus-daemon",
        "fcitx5",
        "fcitx",
        "uim-xim",
        "uim-helper",
        "mozc_server",
        "scim",
    ];
    const INPUT_MODULES: &[&str] = &[
        "ibus",
        "fcitx",
        "fcitx5",
        "xim",
        "wayland",
        "compose",
        "uim",
        "none",
        "gtk-im-context-simple",
    ];
    const DISTROS: &[&str] = &[
        "almalinux",
        "alpine",
        "arch",
        "arcolinux",
        "bazzite",
        "cachyos",
        "centos",
        "chimera",
        "clear-linux-os",
        "debian",
        "deepin",
        "elementary",
        "endeavouros",
        "fedora",
        "garuda",
        "gentoo",
        "kali",
        "kdeneon",
        "linuxmint",
        "manjaro",
        "mx",
        "neon",
        "nixos",
        "ol",
        "opensuse",
        "opensuse-leap",
        "opensuse-slowroll",
        "opensuse-tumbleweed",
        "pop",
        "rhel",
        "rocky",
        "siduction",
        "slackware",
        "solus",
        "ubuntu",
        "vanilla",
        "void",
        "zorin",
    ];

    pub(super) fn facts() -> Vec<String> {
        let mut lines = Vec::new();
        let os = fs::read_to_string("/etc/os-release")
            .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
            .unwrap_or_default();
        let distro = field(&os, "ID")
            .filter(|id| DISTROS.contains(id))
            .unwrap_or("unavailable");
        let version = field(&os, "VERSION_ID")
            .filter(|value| {
                value.len() <= 24
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'.')
            })
            .unwrap_or("unavailable");
        lines.push(format!(
            "distribution={distro} distribution_version={version}"
        ));
        let desktop = known(
            &env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            DESKTOPS,
        );
        let desktop = if desktop == "unavailable" {
            known(
                &env::var("XDG_SESSION_DESKTOP").unwrap_or_default(),
                DESKTOPS,
            )
        } else {
            desktop
        };
        let session = known(
            &env::var("XDG_SESSION_TYPE").unwrap_or_default(),
            &["wayland", "x11", "tty"],
        );
        let session = match session {
            "unavailable" if env::var_os("WAYLAND_DISPLAY").is_some() => "wayland",
            "unavailable" if env::var_os("DISPLAY").is_some() => "x11",
            _ => session,
        };
        lines.push(format!("session={session} desktop={desktop}"));
        let processes = own_processes();
        for (field, allowed) in [
            ("compositor_processes", COMPOSITORS),
            ("clipboard_manager_processes", CLIPBOARD_MANAGERS),
            ("input_method_processes", INPUT_PROCESSES),
        ] {
            lines.push(format!(
                "{field}={}",
                joined(
                    allowed
                        .iter()
                        .copied()
                        .filter(|name| processes.contains(*name))
                )
            ));
        }
        for (field, variable) in [
            ("gtk_input_method", "GTK_IM_MODULE"),
            ("qt_input_method", "QT_IM_MODULE"),
            ("x_input_method", "XMODIFIERS"),
        ] {
            let value = env::var(variable).unwrap_or_default();
            let value = value.strip_prefix("@im=").unwrap_or(&value);
            lines.push(format!("{field}={}", known(value, INPUT_MODULES)));
        }
        lines.extend(keyboard(desktop, session));
        lines
    }

    fn field<'a>(input: &'a str, key: &str) -> Option<&'a str> {
        input
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(name, value)| (name.trim() == key).then(|| value.trim().trim_matches('"')))
            .filter(|value| !value.is_empty())
    }

    fn known<'a>(value: &str, allowed: &[&'a str]) -> &'a str {
        value
            .split(':')
            .find_map(|token| {
                allowed
                    .iter()
                    .copied()
                    .find(|candidate| candidate.eq_ignore_ascii_case(token))
            })
            .unwrap_or("unavailable")
    }

    fn own_processes() -> BTreeSet<String> {
        // Inspect only the short process name for processes belonging to this user.
        let uid = unsafe { libc::geteuid() };
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit()))
                    && entry.metadata().is_ok_and(|metadata| metadata.uid() == uid)
            })
            .filter_map(|entry| {
                let name = fs::read_to_string(entry.path().join("comm")).ok()?;
                let name = name.trim();
                [COMPOSITORS, CLIPBOARD_MANAGERS, INPUT_PROCESSES]
                    .iter()
                    .any(|list| list.contains(&name))
                    .then(|| name.to_owned())
            })
            .collect()
    }

    fn joined<'a>(values: impl Iterator<Item = &'a str>) -> String {
        let values = values.take(12).collect::<Vec<_>>().join(",");
        if values.is_empty() {
            "unavailable".into()
        } else {
            values
        }
    }

    fn section<'a>(input: &'a str, expected: &str) -> &'a str {
        input.split_once(expected).map_or("", |(_, rest)| {
            rest.split_once("\n[").map_or(rest, |(part, _)| part)
        })
    }

    fn keyboard(desktop: &str, session: &str) -> Vec<String> {
        let mut layouts = env::var("XKB_DEFAULT_LAYOUT").unwrap_or_default();
        let mut options = env::var("XKB_DEFAULT_OPTIONS").unwrap_or_default();
        let mut bindings = String::new();
        let mut source = if layouts.is_empty() && options.is_empty() {
            "unavailable"
        } else {
            "xkb_environment"
        };
        if matches!(desktop, "kde" | "plasma") {
            let config = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| env::home_dir().map(|home| home.join(".config")));
            if let Some(config) = config {
                if let Ok(value) = fs::read_to_string(config.join("kxkbrc")) {
                    let value = section(&value, "[Layout]");
                    if let Some(list) = field(value, "LayoutList") {
                        layouts = list.into();
                        options = field(value, "Options").unwrap_or_default().into();
                        source = "kde";
                    }
                }
                if let Ok(value) = fs::read_to_string(config.join("kglobalshortcutsrc")) {
                    bindings = field(section(&value, "[kxkb]"), "Switch to Next Keyboard Layout")
                        .unwrap_or_default()
                        .into();
                }
            }
        } else if matches!(desktop, "gnome" | "ubuntu" | "cinnamon" | "budgie" | "pop") {
            if let Some(value) = query(
                "gsettings",
                &["get", "org.gnome.desktop.input-sources", "sources"],
            ) {
                let values = value.split('\'').skip(1).step_by(2).collect::<Vec<_>>();
                let list = values
                    .chunks_exact(2)
                    .filter_map(|pair| (pair[0] == "xkb").then_some(pair[1]))
                    .collect::<Vec<_>>()
                    .join(",");
                if !list.is_empty() {
                    source = "gsettings";
                    layouts = list;
                }
            }
            if let Some(value) = query(
                "gsettings",
                &["get", "org.gnome.desktop.input-sources", "xkb-options"],
            ) {
                options = value
                    .split('\'')
                    .skip(1)
                    .step_by(2)
                    .collect::<Vec<_>>()
                    .join(",");
            }
            bindings = query(
                "gsettings",
                &[
                    "get",
                    "org.gnome.desktop.wm.keybindings",
                    "switch-input-source",
                ],
            )
            .unwrap_or_default();
        }
        if session == "x11"
            && source == "unavailable"
            && let Some(value) = query("setxkbmap", &["-query"])
        {
            for line in value.lines() {
                if let Some(value) = line.strip_prefix("layout:") {
                    layouts = value.trim().into();
                }
                if let Some(value) = line.strip_prefix("options:") {
                    options = value.trim().into();
                }
            }
            source = "x11";
        }
        let registry = fs::read_to_string("/usr/share/X11/xkb/rules/base.lst")
            .or_else(|_| fs::read_to_string("/usr/share/xkeyboard-config-2/rules/base.lst"))
            .unwrap_or_default();
        let identities = [
            env::var("USER").ok(),
            env::var("LOGNAME").ok(),
            env::home_dir().and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            }),
        ];
        let permitted = |value: &str| {
            !identities
                .iter()
                .flatten()
                .any(|id| id.eq_ignore_ascii_case(value))
        };
        let layout_ids = parse_registry(&registry, "! layout");
        let option_ids = parse_registry(&registry, "! option");
        let layout_names = joined(
            layouts
                .split(',')
                .map(|value| value.split('+').next().unwrap_or_default())
                .filter(|value| permitted(value) && layout_ids.contains(value)),
        );
        let switch_options = joined(options.split(',').filter(|value| {
            value.starts_with("grp:") && permitted(value) && option_ids.contains(value)
        }));
        let binding = switch_binding(&bindings);
        vec![
            format!("keyboard_layouts={layout_names} keyboard_source={source}"),
            format!("keyboard_switch_options={switch_options} keyboard_switch_binding={binding}"),
        ]
    }

    fn parse_registry<'a>(registry: &'a str, heading: &str) -> BTreeSet<&'a str> {
        let Some((_, rest)) = registry.split_once(heading) else {
            return BTreeSet::new();
        };
        rest.lines()
            .take_while(|line| !line.starts_with('!'))
            .filter_map(|line| line.split_whitespace().next())
            .filter(|id| {
                id.len() <= 48
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_:.-".contains(&b))
            })
            .collect()
    }

    fn switch_binding(raw: &str) -> &'static str {
        let binding = raw.to_ascii_lowercase();
        for (name, spellings) in [
            ("Super+Space", ["meta+space", "<super>space"]),
            ("Alt+Shift", ["alt+shift", "<alt>shift"]),
            ("Ctrl+Shift", ["ctrl+shift", "<control>shift"]),
            ("Alt+Space", ["alt+space", "<alt>space"]),
            ("Ctrl+Space", ["ctrl+space", "<control>space"]),
        ] {
            if spellings.iter().any(|spelling| binding.contains(spelling)) {
                return name;
            }
        }
        "unavailable"
    }

    fn query(program: &str, args: &[&str]) -> Option<String> {
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .envs(
                [
                    "PATH",
                    "HOME",
                    "DISPLAY",
                    "XAUTHORITY",
                    "XDG_RUNTIME_DIR",
                    "XDG_CONFIG_HOME",
                    "XDG_DATA_HOME",
                    "XDG_DATA_DIRS",
                    "DBUS_SESSION_BUS_ADDRESS",
                ]
                .into_iter()
                .filter_map(|key| env::var_os(key).map(|value| (key, value))),
            )
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        let mut value = String::new();
        child
            .stdout
            .take()?
            .take(4096)
            .read_to_string(&mut value)
            .ok()?;
        Some(value)
    }
}

#[cfg(target_os = "linux")]
pub(super) fn facts() -> Vec<String> {
    linux::facts()
}
