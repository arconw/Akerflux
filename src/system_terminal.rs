use crate::script_fields::Filled;
use std::io;
use std::path::Path;
use std::process::{Child, Command};
#[cfg(not(any(target_os = "macos", windows)))]
use std::process::Stdio;

#[cfg(unix)]
pub(crate) fn script_shell() -> std::ffi::OsString {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

#[cfg(unix)]
const SCRIPT_SESSION: &str = r#"
if cd -- "$3"; then
    "$1" -c "$2"
    status=$?
else
    status=$?
fi
printf '\nExit status: %s\n' "$status"
exec "$1" -i
"#;

pub(crate) fn open(folder: &Path, script: Option<&str>) -> Result<(), String> {
    launch(folder, script, &[]).map_err(|error| format!("Could not open the system terminal: {error}"))
}

/// Opens a script whose fields are filled in.
pub(crate) fn run(folder: &Path, filled: &Filled) -> Result<(), String> {
    launch(folder, Some(&filled.script()), &filled.env)
        .map_err(|error| format!("Could not open the system terminal: {error}"))
}

/// Opens a terminal that runs the program `words` names, with the rest as its
/// arguments.
pub(crate) fn run_program(words: &[String]) -> Result<(), String> {
    let home = std::env::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
    // A .cmd script reads quotes and percent signs itself, so Windows starts
    // the program in a console of its own.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        let (program, args) = words.split_first().ok_or("There is no program to run.")?;
        let child = std::process::Command::new(program)
            .args(args)
            .creation_flags(CREATE_NEW_CONSOLE)
            .current_dir(home)
            .spawn()
            .map_err(|error| format!("Could not open the system terminal: {error}"))?;
        reap(child);
        Ok(())
    }
    // The local shell may be fish, which reads `\` within quotes where
    // `shell_words` leaves it.
    #[cfg(not(windows))]
    {
        let line = words.iter().map(|word| crate::script_fields::quote(word)).collect::<Vec<_>>().join(" ");
        open(&home, Some(&line))
    }
}

pub(crate) fn reap(mut child: Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(not(any(target_os = "macos", windows)))]
fn launch(folder: &Path, script: Option<&str>, _env: &[(String, String)]) -> io::Result<()> {
    let (mut command, execute, directory) = linux_terminal()?;
    command.current_dir(folder);
    if let Some(directory) = directory {
        if directory.ends_with('=') {
            let mut argument = std::ffi::OsString::from(directory);
            argument.push(folder);
            command.arg(argument);
        } else {
            command.arg(directory).arg(folder);
        }
    }
    if let Some(script) = script {
        if let Some(execute) = execute {
            command.arg(execute);
        }
        command
            .args(["/bin/sh", "-c", SCRIPT_SESSION, "akerflux"])
            .arg(script_shell())
            .arg(script)
            .arg(folder);
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    reap(child);
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn linux_terminal() -> io::Result<(Command, Option<String>, Option<String>)> {
    if std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|desktop| desktop.split(':').any(|name| name.eq_ignore_ascii_case("KDE")))
        && let Some(terminal) = kde_terminal()
    {
        return Ok(terminal);
    }

    for (program, execute, directory) in [
        ("xdg-terminal-exec", "--", Some("--dir=")),
        ("x-terminal-emulator", "-e", None),
        ("konsole", "-e", Some("--workdir")),
        ("gnome-terminal", "--", Some("--working-directory")),
        ("kitty", "--", Some("--working-directory")),
        ("xterm", "-e", None),
    ] {
        if let Some(program) = crate::agents::resolve(program) {
            return Ok((
                Command::new(program),
                Some(execute.to_owned()),
                directory.map(str::to_owned),
            ));
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "no terminal launcher found"))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn kde_terminal() -> Option<(Command, Option<String>, Option<String>)> {
    let kreadconfig = ["kreadconfig6", "kreadconfig5"]
        .into_iter()
        .find_map(crate::agents::resolve)?;
    let config = |key| {
        let output = Command::new(&kreadconfig)
            .args(["--file", "kdeglobals", "--group", "General", "--key", key])
            .output()
            .ok()?;
        let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (output.status.success() && !value.is_empty()).then_some(value)
    };
    let entry = config("TerminalService").and_then(|id| terminal_desktop_entry(&id));
    let exec = entry.as_deref().and_then(|entry| desktop_value(entry, "Exec"))
        .map(str::to_owned)
        .or_else(|| config("TerminalApplication"))?;
    let args = shell_words::split(&exec).ok()?;
    let (program, args) = args.split_first()?;
    let program = crate::agents::resolve(program)?;
    let name = program.file_name()?.to_str()?;
    let (execute, directory) = match name {
        "konsole" => ("-e", Some("--workdir")),
        "gnome-terminal" | "kgx" | "ptyxis" => ("--", Some("--working-directory")),
        "kitty" => ("--", Some("--working-directory")),
        _ => ("-e", None),
    };
    let field = |key| entry.as_deref().and_then(|entry| desktop_value(entry, key));
    let execute = field("X-TerminalArgExec").unwrap_or(execute);
    let directory = field("X-TerminalArgDir").or(directory);
    let mut command = Command::new(program);
    command.args(
        args.iter()
            .filter(|arg| !["%f", "%F", "%u", "%U", "%i", "%c", "%k"].contains(&arg.as_str()))
            .map(|arg| arg.replace("%%", "%")),
    );
    Some((
        command,
        (!execute.is_empty()).then(|| execute.to_owned()),
        directory.filter(|flag| !flag.is_empty()).map(str::to_owned),
    ))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn terminal_desktop_entry(id: &str) -> Option<String> {
    use std::path::PathBuf;

    // TerminalService is a desktop file ID.
    if Path::new(id).file_name()?.to_str()? != id || !id.ends_with(".desktop") {
        return None;
    }
    let data_home = std::env::var_os("XDG_DATA_HOME").filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS").filter(|paths| !paths.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    data_home.into_iter().chain(std::env::split_paths(&data_dirs))
        .find_map(|dir| std::fs::read_to_string(dir.join("applications").join(id)).ok())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn desktop_value<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    entry.lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find_map(|(name, value)| (name.trim() == key).then(|| value.trim()))
}

#[cfg(target_os = "macos")]
fn launch(folder: &Path, script: Option<&str>, _env: &[(String, String)]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let folder = folder.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "workspace path is not UTF-8"))?;
    let shell = script_shell();
    let shell = shell.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "shell path is not UTF-8"))?;
    let mut file = tempfile::Builder::new().prefix("akerflux-").suffix(".command").tempfile()?;
    writeln!(file, "#!/bin/sh\nrm -f -- \"$0\"\ncd -- {} || exit", shell_words::quote(folder))?;
    if let Some(script) = script {
        writeln!(
            file,
            "exec /bin/sh -c {} akerflux {} {} {}",
            shell_words::quote(SCRIPT_SESSION),
            shell_words::quote(shell),
            shell_words::quote(script),
            shell_words::quote(folder),
        )?;
    } else {
        writeln!(file, "exec {} -i", shell_words::quote(shell))?;
    }
    file.as_file().set_permissions(std::fs::Permissions::from_mode(0o700))?;
    let (_, path) = file.keep()?;
    let result = Command::new("open").arg(&path).status();
    if result.as_ref().is_ok_and(|status| status.success()) {
        return Ok(());
    }
    let _ = std::fs::remove_file(path);
    result.and_then(|status| Err(io::Error::other(format!("open returned {status}"))))
}

/// `env` holds the values of a script's fields, which the script reads as
/// `!name!`: cmd.exe puts those in after it has parsed a line.
#[cfg(windows)]
pub(crate) fn windows_script(script: Option<&str>, keep_open: bool, env: &[(String, String)]) -> io::Result<(Command, Option<tempfile::NamedTempFile>)> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;

    let mut command = Command::new(
        std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()),
    );
    command.arg("/D");
    let file = if let Some(script) = script {
        let mut file = tempfile::Builder::new().prefix("akerflux-").suffix(".cmd").tempfile()?;
        writeln!(file, "@echo off\r")?;
        for line in script.lines() {
            writeln!(file, "{line}\r")?;
        }
        command.env("AKERFLUX_SCRIPT_FILE", file.path());
        command.envs(env.iter().map(|(name, value)| (name, value)));
        let delayed = if env.is_empty() { "" } else { "/V:ON " };
        if keep_open {
            // The inner cmd can exit without closing the interactive console.
            command.args(["/S", "/K"]);
            command.raw_arg(format!(r#"cmd.exe /D {delayed}/S /C ""%AKERFLUX_SCRIPT_FILE%"""#));
        } else {
            if !env.is_empty() {
                command.arg("/V:ON");
            }
            command.args(["/S", "/C"]);
            command.raw_arg(r#"""%AKERFLUX_SCRIPT_FILE%"""#);
        }
        Some(file)
    } else {
        None
    };
    Ok((command, file))
}

#[cfg(windows)]
fn launch(folder: &Path, script: Option<&str>, env: &[(String, String)]) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;

    let (mut command, file) = windows_script(script, true, env)?;
    let mut child = command.creation_flags(CREATE_NEW_CONSOLE).current_dir(folder).spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
        drop(file);
    });
    Ok(())
}
