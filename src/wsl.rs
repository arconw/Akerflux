//! A server inside a WSL distribution of this computer: the wsl.exe commands
//! that reach it, the process that keeps the distribution running and the
//! Windows path of its files.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Windows has WSL; other systems show no choice of it.
#[must_use]
pub fn offered() -> bool {
    cfg!(windows)
}

/// `wsl.exe`, or the command of `$AKERFLUX_WSL` for tests.
#[must_use]
pub fn words() -> Vec<String> {
    std::env::var("AKERFLUX_WSL")
        .ok()
        .and_then(|value| shell_words::split(&value).ok())
        .filter(|words| !words.is_empty())
        .unwrap_or_else(|| vec![program()])
}

/// The one of Windows itself, not one that lies beside this executable.
fn program() -> String {
    std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("wsl.exe"))
        .filter(|path| path.is_file())
        .map_or_else(|| "wsl.exe".into(), |path| path.display().to_string())
}

/// A wsl.exe command that opens no console window and answers in UTF-8.
/// `words` take the place of [`words`] when a connection names its own.
fn command(words: &[String]) -> Command {
    let words = if words.is_empty() { self::words() } else { words.to_vec() };
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]).env("WSL_UTF8", "1");
    hide_console(&mut command);
    command
}

/// A program started by a window gets no console window of its own.
pub fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// A POSIX script as the distribution runs it: in the home folder, with the
/// user's shell known, as after an SSH login.
#[must_use]
pub fn login_script(script: &str) -> String {
    format!(
        "cd; export SHELL=\"${{SHELL:-$(getent passwd \"$(id -u)\" | cut -d: -f7)}}\"; {script}"
    )
}

/// The arguments that run `script` in `distro` without its shell reading them
/// a second time.
#[must_use]
pub fn arguments(distro: &str, script: &str) -> Vec<String> {
    ["-d", distro, "--exec", "sh", "-c", &login_script(script)].map(str::to_owned).to_vec()
}

#[must_use]
pub fn run(words: &[String], distro: &str, script: &str) -> Command {
    let mut command = command(words);
    command.args(arguments(distro, script));
    command
}

/// What wsl.exe itself writes is UTF-16 unless it knows `WSL_UTF8`.
#[must_use]
pub fn decode(bytes: &[u8]) -> String {
    if !bytes.contains(&0) {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let units = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
    char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .filter(|&letter| letter != '\u{feff}')
        .collect()
}

/// The distributions of this computer, the default one first as wsl.exe lists
/// them. Docker's own hold no user files and are left out.
pub fn distributions() -> Result<Vec<String>, String> {
    let output = command(&[])
        .args(["--list", "--quiet"])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("could not run wsl.exe: {error}"))?;
    let text = decode(&output.stdout);
    if !output.status.success() {
        let error = format!("{} {}", text.trim(), decode(&output.stderr).trim());
        return Err(error.trim().to_owned());
    }
    Ok(names(&text))
}

fn names(list: &str) -> Vec<String> {
    list.lines()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.starts_with("docker-desktop"))
        .map(str::to_owned)
        .collect()
}

/// The state of the distributions, for a connection report.
#[must_use]
pub fn state() -> String {
    match command(&[]).args(["--list", "--verbose"]).stdin(Stdio::null()).output() {
        Ok(output) => format!("{}{}", decode(&output.stdout), decode(&output.stderr)).trim().to_owned(),
        Err(error) => format!("could not run wsl.exe: {error}"),
    }
}

/// Keeps `distro` running while the server answers `status`: WSL stops a
/// distribution seconds after the last wsl.exe process leaves it, with its
/// services and background processes. The process outlives the window, and a
/// newer one for the same `server` replaces it.
pub fn keep_running(words: &[String], distro: &str, server: &str, status: &str) -> std::io::Result<()> {
    let mut command = run(words, distro, &keep_script(server, status));
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Closing the console of the window must not end it.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let child = command.spawn()?;
    crate::system_terminal::reap(child);
    Ok(())
}

/// Ends after three checks without a server, so a restart of the server keeps
/// the distribution, and a stopped server lets WSL stop it.
fn keep_script(server: &str, status: &str) -> String {
    let server = shell_words::quote(server);
    format!(
        "mark=\"$HOME/.cache/akerflux-keep-$(printf %s {server} | cksum | cut -d' ' -f1)\"; \
         mkdir -p \"$HOME/.cache\"; echo $$ > \"$mark\"; missed=0; \
         while [ $missed -lt 3 ] && [ \"$(cat \"$mark\" 2>/dev/null)\" = $$ ]; do \
           sleep 4; if {status} >/dev/null 2>&1; then missed=0; else missed=$((missed+1)); fi; \
         done"
    )
}

/// The path by which Windows opens a file of a distribution, or `None` when
/// Windows or Explorer would read the name as another file.
#[must_use]
pub fn windows_path(distro: &str, path: &Path) -> Option<PathBuf> {
    let path = path.to_str()?.strip_prefix('/')?;
    let parts: Vec<&str> = if path.is_empty() { Vec::new() } else { path.split('/').collect() };
    if !plain_name(distro) || !parts.iter().all(|part| plain_name(part)) {
        return None;
    }
    let mut windows = format!(r"\\wsl.localhost\{distro}");
    for part in parts {
        windows.push('\\');
        windows.push_str(part);
    }
    Some(windows.into())
}

fn plain_name(name: &str) -> bool {
    const DEVICES: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
    let device = DEVICES.contains(&stem.as_str())
        || stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|last: char| last.is_ascii_digit());
    !name.is_empty()
        && !device
        // Windows drops a trailing dot or space; Explorer splits at a comma.
        && !name.ends_with(['.', ' '])
        && !name.contains(|letter: char| letter.is_control() || r#"\:*?"<>|,"#.contains(letter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_opens_a_file_of_a_distribution_only_under_its_own_name() {
        let windows = |path: &str| windows_path("Ubuntu-26.04", Path::new(path)).map(|path| path.display().to_string());
        assert_eq!(
            windows("/home/me/My notes (1)/отчёт v1.2.md").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu-26.04\home\me\My notes (1)\отчёт v1.2.md")
        );
        assert_eq!(windows("/").as_deref(), Some(r"\\wsl.localhost\Ubuntu-26.04"));
        for path in [
            "relative/file", "/a/b:c", r"/a/b\c", "/a/b,c", "/a/b?", "/a/\"b\"", "/a/name.", "/a/name ",
            "/a/CON", "/a/nul.txt", "/a/com1.log", "/a//b", "/a/line\nbreak",
        ] {
            assert_eq!(windows(path), None, "{path}");
        }
        assert!(windows("/a/console.log").is_some() && windows("/a/.env").is_some());
        assert_eq!(windows_path(r"x\..\y", Path::new("/a")), None);
    }

    #[test]
    fn wsl_answers_in_either_encoding() {
        let utf16: Vec<u8> = "\u{feff}Ubuntu\r\nDebian\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&utf16), "Ubuntu\r\nDebian\r\n");
        assert_eq!(decode("Ubuntu\n".as_bytes()), "Ubuntu\n");
        assert_eq!(names("Ubuntu\r\ndocker-desktop\r\n\r\nDebian\r\n"), ["Ubuntu", "Debian"]);
    }
}
