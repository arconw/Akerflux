//! Human-managed shell scripts in the profile, globally or by exact workspace.
//! Each store is a versioned JSON file replaced atomically after validation.

use crate::project_folders::ProjectFolders;
use crate::script_fields::{ScriptField, validate_fields};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const SCRIPTS_VERSION: u32 = 1;
pub const GLOBAL_SCRIPTS_FILE: &str = "scripts.json";
const LEGACY_SCRIPTS_DIR: &str = ".akerflux";
const FOLDER_SCRIPTS_FILE: &str = "scripts.json";
const SCRIPT_FOLDERS_FILE: &str = "script-folders.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Script {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default = "default_run_in_terminal")]
    pub run_in_terminal: bool,
    /// What a run asks for; the command names each one as `{id}`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ScriptField>,
}

fn default_run_in_terminal() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ScriptFile {
    version: u32,
    #[serde(default)]
    scripts: Vec<Script>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptScope {
    Global,
    Folder(PathBuf),
}

impl ScriptScope {
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Folder(_) => "folder",
        }
    }

    #[must_use]
    pub fn folder(&self) -> Option<&Path> {
        match self {
            Self::Global => None,
            Self::Folder(folder) => Some(folder),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedScript {
    pub script: Script,
    pub scope: ScriptScope,
}

impl ScopedScript {
    pub(crate) fn key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.scope.label(),
            self.scope.folder().map(|folder| folder.display().to_string()).unwrap_or_default(),
            self.script.name.to_lowercase(),
        )
    }

    #[must_use]
    pub fn folder(&self) -> Option<&Path> {
        self.scope.folder()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptUpdate {
    pub new_name: Option<String>,
    pub description: Option<String>,
    pub command: Option<String>,
    pub run_in_terminal: Option<bool>,
    pub new_scope: Option<ScriptScope>,
    #[serde(default)]
    pub fields: Option<Vec<ScriptField>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptError {
    Io {
        path: PathBuf,
        message: String,
    },
    Unreadable {
        path: PathBuf,
        message: String,
    },
    UnsupportedVersion {
        path: PathBuf,
        version: u64,
        supported: u32,
    },
    Invalid {
        path: PathBuf,
        message: String,
    },
    InvalidInput(String),
    NotFound(String),
    Conflict(String),
}

impl ScriptError {
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }

    #[must_use]
    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict(_))
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(formatter, "could not access {}: {message}", path.display())
            }
            Self::Unreadable { path, message } => {
                write!(formatter, "could not read {}: {message}", path.display())
            }
            Self::UnsupportedVersion {
                path,
                version,
                supported,
            } => write!(
                formatter,
                "{} uses scripts version {version}, but this build supports {supported}",
                path.display()
            ),
            Self::Invalid { path, message } => {
                write!(
                    formatter,
                    "invalid scripts in {}: {message}",
                    path.display()
                )
            }
            Self::InvalidInput(message) | Self::NotFound(message) | Self::Conflict(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for ScriptError {}

/// The script stores for one profile. Global scripts live in
/// `<profile>/scripts.json`; folder scripts live in
/// the profile mirror of their exact canonical folder. The home folder is no
/// folder scope: what is saved for it is global.
#[derive(Clone, Debug)]
pub struct ScriptStore {
    profile: PathBuf,
    home: Option<PathBuf>,
    migrate_legacy: bool,
    /// Set in a window: the scripts are the server's.
    remote: Option<crate::desktop_sync::RemoteCalls>,
}

/// A change to the scripts that a window asks its server for.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteOp {
    Add {
        scope: ScriptScope,
        name: String,
        description: String,
        command: String,
        run_in_terminal: bool,
        #[serde(default)]
        fields: Vec<ScriptField>,
    },
    Edit { scope: ScriptScope, name: String, update: ScriptUpdate },
    Remove { scope: ScriptScope, name: String },
}

impl ScriptStore {
    #[must_use]
    pub fn new(profile: impl Into<PathBuf>) -> Self {
        Self {
            profile: profile.into(),
            home: std::env::home_dir().and_then(|home| fs::canonicalize(home).ok()),
            migrate_legacy: true,
            remote: None,
        }
    }

    /// Approval preflight can inspect the old store without moving it.
    pub(crate) fn for_binding(profile: &Path) -> Self {
        Self { migrate_legacy: false, ..Self::new(profile) }
    }

    /// The scripts of a window's server.
    #[must_use]
    pub fn remote(calls: crate::desktop_sync::Calls) -> Self {
        Self { profile: PathBuf::new(), home: None, migrate_legacy: false, remote: Some(crate::desktop_sync::RemoteCalls(calls)) }
    }

    fn forward(&self, op: RemoteOp) -> Option<Result<ScopedScript, ScriptError>> {
        let remote = self.remote.as_ref()?;
        let answer = crate::desktop_sync::call_as::<Result<ScopedScript, ScriptError>>(
            &*remote.0,
            crate::desktop_sync::Call::Scripts { op },
        );
        Some(answer.unwrap_or_else(|error| Err(ScriptError::InvalidInput(error))))
    }

    /// Runs a window's change on the server.
    pub(crate) fn serve(&self, op: RemoteOp) -> Result<ScopedScript, ScriptError> {
        match op {
            RemoteOp::Add { scope, name, description, command, run_in_terminal, fields } => {
                self.add_script(&scope, Script { name, description, command, run_in_terminal, fields })
            }
            RemoteOp::Edit { scope, name, update } => self.edit(&scope, &name, update),
            RemoteOp::Remove { scope, name } => self.remove(&scope, &name),
        }
    }

    #[must_use]
    pub fn profile(&self) -> &Path {
        &self.profile
    }

    #[must_use]
    pub fn global_path(&self) -> PathBuf {
        self.profile.join(GLOBAL_SCRIPTS_FILE)
    }

    fn project_folders(&self) -> Result<ProjectFolders, ScriptError> {
        let path = self.profile.join("p");
        ProjectFolders::read(&path).map_err(|message| ScriptError::Io { path, message })
    }

    fn is_home(&self, folder: &Path) -> bool {
        self.home.as_deref() == Some(folder)
    }

    /// The scope that holds the scripts of a canonical scope.
    pub(crate) fn effective_scope(&self, scope: ScriptScope) -> ScriptScope {
        match scope {
            ScriptScope::Folder(folder) if self.is_home(&folder) => ScriptScope::Global,
            scope => scope,
        }
    }

    fn canonical_scope(&self, scope: &ScriptScope) -> Result<ScriptScope, ScriptError> {
        Ok(match scope {
            ScriptScope::Global => ScriptScope::Global,
            ScriptScope::Folder(folder) => {
                self.effective_scope(ScriptScope::Folder(canonical_folder(folder)?))
            }
        })
    }

    /// `<folder>/.akerflux` can be a profile, as in the home folder. Its
    /// scripts are global ones, not the folder's.
    fn is_profile(&self, directory: &Path) -> bool {
        ["state.json", "local"].iter().any(|name| directory.join(name).exists())
            || directory
                .canonicalize()
                .is_ok_and(|directory| self.profile.canonicalize().is_ok_and(|own| own == directory))
    }

    /// Earlier builds saved scripts for the home folder as for any other one.
    fn home_script_files(&self) -> Result<Vec<(PathBuf, Vec<Script>)>, ScriptError> {
        let Some(home) = &self.home else { return Ok(Vec::new()) };
        let mut paths = Vec::new();
        if let Some(mirror) = self.project_folders()?.find(home) {
            paths.push(mirror.join(FOLDER_SCRIPTS_FILE));
        }
        let legacy = home.join(LEGACY_SCRIPTS_DIR);
        if !self.is_profile(&legacy) {
            reject_symlink(&legacy)?;
            paths.push(legacy.join(FOLDER_SCRIPTS_FILE));
        }
        let mut files = Vec::new();
        for path in paths {
            reject_symlink(&path)?;
            if let Some(bytes) = read_bytes(&path)? {
                let scripts = parse_script_file(&path, &bytes)?;
                files.push((path, scripts));
            }
        }
        Ok(files)
    }

    /// The global scripts, after those of the home folder have joined them.
    fn merge_home_scripts(&self) -> Result<Vec<Script>, ScriptError> {
        // Old files first: another process writes the global file before it
        // removes them.
        let old = self.home_script_files()?;
        let mut scripts = read_script_file(&self.global_path())?;
        for script in old.iter().flat_map(|(_, scripts)| scripts) {
            merge_script(&mut scripts, script);
        }
        if self.migrate_legacy && !old.is_empty() {
            self.write_scope(&ScriptScope::Global, &scripts)?;
            for (path, _) in old {
                // A file that stays merges again without new entries.
                let _ = fs::remove_file(path);
            }
        }
        Ok(scripts)
    }

    fn read_global(&self) -> Result<Vec<Script>, ScriptError> {
        // A broken old file stays and does not take the global scripts with it.
        self.merge_home_scripts().or_else(|_| read_script_file(&self.global_path()))
    }

    fn read_scope(&self, scope: &ScriptScope) -> Result<Vec<Script>, ScriptError> {
        match scope {
            ScriptScope::Global => self.read_global(),
            ScriptScope::Folder(folder) => self.read_folder(&mut self.project_folders()?, folder),
        }
    }

    fn read_folder(
        &self,
        projects: &mut ProjectFolders,
        folder: &Path,
    ) -> Result<Vec<Script>, ScriptError> {
        if let Some(mirror) = projects.find(folder) {
            let path = mirror.join(FOLDER_SCRIPTS_FILE);
            reject_symlink(&path)?;
            if let Some(bytes) = read_bytes(&path)? {
                return parse_script_file(&path, &bytes);
            }
        }
        let directory = folder.join(LEGACY_SCRIPTS_DIR);
        if self.is_profile(&directory) {
            return Ok(Vec::new());
        }
        let legacy = directory.join(FOLDER_SCRIPTS_FILE);
        reject_symlink(&directory)?;
        reject_symlink(&legacy)?;
        let Some(bytes) = read_bytes(&legacy)? else {
            return Ok(Vec::new());
        };
        let scripts = parse_script_file(&legacy, &bytes)?;
        if !self.migrate_legacy {
            return Ok(scripts);
        }

        let mirror = project_mirror(projects, folder)?;
        let path = mirror.join(FOLDER_SCRIPTS_FILE);
        // Publish the validated contents before touching the old file. A
        // concurrent import or edit always wins over a second import.
        if !write_atomic(&path, false, |file| {
            file.write_all(&bytes).map_err(|error| error.to_string())
        })? {
            return read_script_file(&path);
        }
        if projects.sync_mirror(&mirror).is_ok()
            && fs::read(&legacy).is_ok_and(|current| current == bytes)
        {
            // Some workspaces are read-only. The mirror is already authoritative.
            let _ = fs::remove_file(&legacy);
        }
        Ok(scripts)
    }

    fn write_scope(&self, scope: &ScriptScope, scripts: &[Script]) -> Result<(), ScriptError> {
        let path = match scope {
            ScriptScope::Global => self.global_path(),
            ScriptScope::Folder(folder) => {
                project_mirror(&mut self.project_folders()?, folder)?.join(FOLDER_SCRIPTS_FILE)
            }
        };
        validate_scripts(&path, scripts)?;
        write_json_atomic(
            &path,
            &ScriptFile {
                version: SCRIPTS_VERSION,
                scripts: scripts.to_vec(),
            },
        )
    }

    fn script_folders(&self) -> Result<BTreeSet<PathBuf>, ScriptError> {
        let path = self.profile.join(SCRIPT_FOLDERS_FILE);
        match read_bytes(&path)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|error| ScriptError::Unreadable {
                path,
                message: error.to_string(),
            }),
            None => Ok(BTreeSet::new()),
        }
    }

    /// Management includes registered folders and all currently known workspaces.
    /// Each intact scope remains available when another file cannot be read.
    pub(crate) fn managed_scripts(
        &self,
        workspaces: impl Iterator<Item = PathBuf>,
    ) -> (Vec<ScopedScript>, Option<ScriptError>) {
        let (mut folders, mut error) = match self.script_folders() {
            Ok(folders) => (folders, None),
            Err(error) => (Default::default(), Some(error)),
        };
        folders.extend(workspaces);
        let mut projects = match self.project_folders() {
            Ok(projects) => Some(projects),
            Err(project_error) => {
                error.get_or_insert(project_error);
                None
            }
        };
        if let Some(projects) = &projects {
            folders.extend(projects.iter().filter_map(|(folder, mirror)| {
                mirror.join(FOLDER_SCRIPTS_FILE).symlink_metadata().ok().map(|_| folder.to_owned())
            }));
        }
        let folders: BTreeSet<_> = folders
            .into_iter()
            .filter_map(|folder| canonical_folder(&folder).ok())
            .filter(|folder| !self.is_home(folder))
            .collect();
        let mut entries = Vec::new();
        for scope in
            std::iter::once(ScriptScope::Global).chain(folders.into_iter().map(ScriptScope::Folder))
        {
            let scripts = match &scope {
                ScriptScope::Global => self.merge_home_scripts().or_else(|merge_error| {
                    error.get_or_insert(merge_error);
                    read_script_file(&self.global_path())
                }),
                ScriptScope::Folder(folder) => {
                    let Some(projects) = &mut projects else { continue };
                    self.read_folder(projects, folder)
                }
            };
            match scripts {
                Ok(scripts) => entries.extend(scripts.into_iter().map(|script| ScopedScript {
                    script,
                    scope: scope.clone(),
                })),
                Err(scope_error) => {
                    error.get_or_insert(scope_error);
                }
            }
        }
        (entries, error)
    }

    /// Lists global scripts followed by the scripts for one exact canonical
    /// folder. A missing file is an empty store.
    pub fn list(&self, folder: Option<&Path>) -> Result<Vec<ScopedScript>, ScriptError> {
        let canonical = folder.map(canonical_folder).transpose()?.filter(|folder| !self.is_home(folder));
        let mut entries = self
            .read_scope(&ScriptScope::Global)?
            .into_iter()
            .map(|script| ScopedScript {
                script,
                scope: ScriptScope::Global,
            })
            .collect::<Vec<_>>();
        if let Some(folder) = canonical {
            let scope = ScriptScope::Folder(folder);
            entries.extend(
                self.read_scope(&scope)?
                    .into_iter()
                    .map(|script| ScopedScript {
                        script,
                        scope: scope.clone(),
                    }),
            );
        }
        Ok(entries)
    }

    /// Lists the scripts that apply to a workspace: global scripts plus the
    /// scripts assigned to that exact canonical folder.
    pub fn applicable(&self, workspace: &Path) -> Result<Vec<ScopedScript>, ScriptError> {
        self.list(Some(workspace))
    }

    pub fn get(&self, scope: &ScriptScope, name: &str) -> Result<ScopedScript, ScriptError> {
        let scope = self.canonical_scope(scope)?;
        let scripts = self.read_scope(&scope)?;
        let name = normalize_lookup_name(name)?;
        scripts
            .into_iter()
            .find(|script| same_name(&script.name, &name))
            .map(|script| ScopedScript { script, scope })
            .ok_or_else(|| ScriptError::NotFound(format!("script “{name}” does not exist")))
    }

    /// Finds a script by case-insensitive name across the requested scopes.
    /// When a folder is given, both that exact folder store and the global
    /// store are considered; two matches are ambiguous instead of silently
    /// shadowing one another.
    pub fn resolve(&self, name: &str, folder: Option<&Path>) -> Result<ScopedScript, ScriptError> {
        let name = normalize_lookup_name(name)?;
        let canonical = folder.map(canonical_folder).transpose()?.filter(|folder| !self.is_home(folder));
        let mut matches = Vec::new();
        if let Some(script) = self
            .read_scope(&ScriptScope::Global)?
            .into_iter()
            .find(|script| same_name(&script.name, &name))
        {
            matches.push(ScopedScript {
                script,
                scope: ScriptScope::Global,
            });
        }
        if let Some(folder) = canonical {
            let scope = ScriptScope::Folder(folder);
            if let Some(script) = self
                .read_scope(&scope)?
                .into_iter()
                .find(|script| same_name(&script.name, &name))
            {
                matches.push(ScopedScript { script, scope });
            }
        }
        match matches.len() {
            0 => Err(ScriptError::NotFound(format!(
                "script “{name}” does not exist"
            ))),
            1 => Ok(matches.remove(0)),
            _ => Err(ScriptError::Conflict(format!(
                "script “{name}” exists in both global and folder scope; choose a scope"
            ))),
        }
    }

    pub fn add(
        &self,
        scope: &ScriptScope,
        name: &str,
        description: &str,
        command: &str,
        run_in_terminal: bool,
    ) -> Result<ScopedScript, ScriptError> {
        self.add_script(scope, Script {
            name: name.to_owned(),
            description: description.to_owned(),
            command: command.to_owned(),
            run_in_terminal,
            fields: Vec::new(),
        })
    }

    pub fn add_script(&self, scope: &ScriptScope, mut script: Script) -> Result<ScopedScript, ScriptError> {
        if self.remote.is_some() {
            let Script { name, description, command, run_in_terminal, fields } = script;
            let op = RemoteOp::Add { scope: scope.clone(), name, description, command, run_in_terminal, fields };
            return self.forward(op).unwrap_or_else(|| Err(ScriptError::InvalidInput(String::new())));
        }
        let scope = self.canonical_scope(scope)?;
        script.name = validate_name(&script.name)?;
        validate_command(&script.command)?;
        validate_fields(&script.fields).map_err(ScriptError::InvalidInput)?;
        let name = script.name.clone();
        let mut scripts = self.read_scope(&scope)?;
        if scripts.iter().any(|script| same_name(&script.name, &name)) {
            return Err(duplicate_error(&scope, &name));
        }
        scripts.push(script.clone());
        self.write_scope(&scope, &scripts)?;
        Ok(ScopedScript { script, scope })
    }

    pub fn edit(
        &self,
        scope: &ScriptScope,
        name: &str,
        update: ScriptUpdate,
    ) -> Result<ScopedScript, ScriptError> {
        if self.remote.is_some() {
            let op = RemoteOp::Edit { scope: scope.clone(), name: name.to_owned(), update };
            return self.forward(op).unwrap_or_else(|| Err(ScriptError::InvalidInput(String::new())));
        }
        let source_scope = self.canonical_scope(scope)?;
        let lookup = normalize_lookup_name(name)?;
        let mut source = self.read_scope(&source_scope)?;
        let index = source
            .iter()
            .position(|script| same_name(&script.name, &lookup))
            .ok_or_else(|| ScriptError::NotFound(format!("script “{lookup}” does not exist")))?;
        let destination_scope = match update.new_scope {
            Some(scope) => self.canonical_scope(&scope)?,
            None => source_scope.clone(),
        };
        let new_name = match update.new_name {
            Some(name) => validate_name(&name)?,
            None => source[index].name.clone(),
        };
        let command = match update.command {
            Some(command) => {
                validate_command(&command)?;
                command
            }
            None => source[index].command.clone(),
        };
        let description = update
            .description
            .unwrap_or_else(|| source[index].description.clone());
        let updated = Script {
            name: new_name,
            description,
            command,
            run_in_terminal: update.run_in_terminal.unwrap_or(source[index].run_in_terminal),
            fields: update.fields.unwrap_or_else(|| source[index].fields.clone()),
        };
        validate_name(&updated.name)?;
        validate_command(&updated.command)?;
        validate_fields(&updated.fields).map_err(ScriptError::InvalidInput)?;

        if destination_scope == source_scope {
            if source
                .iter()
                .enumerate()
                .any(|(i, script)| i != index && same_name(&script.name, &updated.name))
            {
                return Err(duplicate_error(&source_scope, &updated.name));
            }
            source[index] = updated.clone();
            self.write_scope(&source_scope, &source)?;
            return Ok(ScopedScript {
                script: updated,
                scope: source_scope,
            });
        }

        let mut destination = self.read_scope(&destination_scope)?;
        if destination
            .iter()
            .any(|script| same_name(&script.name, &updated.name))
        {
            return Err(duplicate_error(&destination_scope, &updated.name));
        }
        let original_destination = destination.clone();
        destination.push(updated.clone());
        self.write_scope(&destination_scope, &destination)?;
        let removed = source.remove(index);
        if let Err(error) = self.write_scope(&source_scope, &source) {
            let _ = self.write_scope(&destination_scope, &original_destination);
            let _ = removed;
            return Err(error);
        }
        Ok(ScopedScript {
            script: updated,
            scope: destination_scope,
        })
    }

    pub fn remove(&self, scope: &ScriptScope, name: &str) -> Result<ScopedScript, ScriptError> {
        if let Some(result) = self.forward(RemoteOp::Remove { scope: scope.clone(), name: name.to_owned() }) {
            return result;
        }
        let scope = self.canonical_scope(scope)?;
        let lookup = normalize_lookup_name(name)?;
        let mut scripts = self.read_scope(&scope)?;
        let index = scripts
            .iter()
            .position(|script| same_name(&script.name, &lookup))
            .ok_or_else(|| ScriptError::NotFound(format!("script “{lookup}” does not exist")))?;
        let removed = scripts.remove(index);
        self.write_scope(&scope, &scripts)?;
        Ok(ScopedScript {
            script: removed,
            scope,
        })
    }
}

/// Case-insensitive filter for the Run popup. Matches name and description.
#[must_use]
pub fn matches_filter(script: &Script, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    script.name.to_lowercase().contains(&query)
        || script.description.to_lowercase().contains(&query)
}

#[must_use]
pub fn filter_scripts(entries: &[ScopedScript], query: &str) -> Vec<ScopedScript> {
    entries
        .iter()
        .filter(|entry| matches_filter(&entry.script, query))
        .cloned()
        .collect()
}

/// An exact folder scope. Folder stores only exist for canonical directories.
pub fn canonical_folder(path: &Path) -> Result<PathBuf, ScriptError> {
    if !path.is_absolute() {
        return Err(ScriptError::InvalidInput(
            "folder scope requires an absolute canonical path".into(),
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|error| {
        ScriptError::InvalidInput(format!(
            "folder scope does not exist: {}: {error}",
            path.display()
        ))
    })?;
    if !canonical.is_dir() {
        return Err(ScriptError::InvalidInput(format!(
            "folder scope is not a directory: {}",
            path.display()
        )));
    }
    if canonical != path {
        return Err(ScriptError::InvalidInput(format!(
            "folder scope must use its canonical path {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

pub fn validate_name(name: &str) -> Result<String, ScriptError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ScriptError::InvalidInput(
            "script name must not be empty".into(),
        ));
    }
    if trimmed.chars().any(|character| character.is_control()) {
        return Err(ScriptError::InvalidInput(
            "script name must be one line of text".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_command(command: &str) -> Result<(), ScriptError> {
    if command.trim().is_empty() {
        return Err(ScriptError::InvalidInput(
            "script command must not be empty".into(),
        ));
    }
    Ok(())
}

fn same_name(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

/// Adds a script of the home folder. Where another one has its name, both stay.
fn merge_script(scripts: &mut Vec<Script>, script: &Script) {
    let mut name = script.name.clone();
    let mut number = 1;
    while let Some(found) = scripts.iter().find(|found| same_name(&found.name, &name)) {
        if (&found.description, &found.command, found.run_in_terminal, &found.fields)
            == (&script.description, &script.command, script.run_in_terminal, &script.fields)
        {
            return;
        }
        name = match number {
            1 => format!("{} (home)", script.name),
            _ => format!("{} (home {number})", script.name),
        };
        number += 1;
    }
    scripts.push(Script { name, ..script.clone() });
}

fn normalize_lookup_name(name: &str) -> Result<String, ScriptError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ScriptError::InvalidInput(
            "script name must not be empty".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn duplicate_error(scope: &ScriptScope, name: &str) -> ScriptError {
    match scope {
        ScriptScope::Global => ScriptError::Conflict(format!(
            "a script named “{name}” already exists in global scripts"
        )),
        ScriptScope::Folder(_) => ScriptError::Conflict(format!(
            "a script named “{name}” already exists in this folder"
        )),
    }
}

fn validate_scripts(path: &Path, scripts: &[Script]) -> Result<(), ScriptError> {
    let mut names = HashSet::new();
    for script in scripts {
        let name = validate_name(&script.name).map_err(|error| ScriptError::Invalid {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
        if name != script.name {
            return Err(ScriptError::Invalid {
                path: path.to_path_buf(),
                message: format!("script name {:?} has surrounding whitespace", script.name),
            });
        }
        validate_command(&script.command).map_err(|error| ScriptError::Invalid {
            path: path.to_path_buf(),
            message: format!("script “{}”: {error}", script.name),
        })?;
        validate_fields(&script.fields).map_err(|message| ScriptError::Invalid {
            path: path.to_path_buf(),
            message: format!("script “{}”: {message}", script.name),
        })?;
        if !names.insert(script.name.to_lowercase()) {
            return Err(ScriptError::Invalid {
                path: path.to_path_buf(),
                message: format!(
                    "duplicate script name “{}” (names are case-insensitive)",
                    script.name
                ),
            });
        }
    }
    Ok(())
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, ScriptError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ScriptError::Io {
            path: path.to_owned(),
            message: error.to_string(),
        }),
    }
}

fn read_script_file(path: &Path) -> Result<Vec<Script>, ScriptError> {
    read_bytes(path)?.map_or_else(|| Ok(Vec::new()), |bytes| parse_script_file(path, &bytes))
}

fn parse_script_file(path: &Path, bytes: &[u8]) -> Result<Vec<Script>, ScriptError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| ScriptError::Unreadable {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| ScriptError::Unreadable {
            path: path.to_path_buf(),
            message: "missing or invalid version".into(),
        })?;
    if version != u64::from(SCRIPTS_VERSION) {
        return Err(ScriptError::UnsupportedVersion {
            path: path.to_path_buf(),
            version,
            supported: SCRIPTS_VERSION,
        });
    }
    let file: ScriptFile = serde_json::from_value(value).map_err(|error| ScriptError::Invalid {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    validate_scripts(path, &file.scripts)?;
    Ok(file.scripts)
}

fn reject_symlink(path: &Path) -> Result<(), ScriptError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Err(ScriptError::Invalid {
            path: path.to_owned(),
            message: "the scripts store cannot be a symbolic link".into(),
        }),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ScriptError::Io { path: path.to_owned(), message: error.to_string() }),
    }
}

fn project_mirror(projects: &mut ProjectFolders, folder: &Path) -> Result<PathBuf, ScriptError> {
    let mirror = projects.ensure(folder).map_err(|message| ScriptError::Io {
        path: projects.root().to_owned(),
        message,
    })?;
    reject_symlink(&mirror)?;
    Ok(mirror)
}

pub(crate) fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<(), ScriptError> {
    write_atomic(path, true, |file| {
        serde_json::to_writer_pretty(&mut *file, value).map_err(|error| error.to_string())?;
        file.write_all(b"\n").map_err(|error| error.to_string())
    })?;
    Ok(())
}

fn write_atomic(
    path: &Path,
    replace: bool,
    write: impl FnOnce(&mut tempfile::NamedTempFile) -> Result<(), String>,
) -> Result<bool, ScriptError> {
    let Some(directory) = path.parent() else {
        return Err(ScriptError::Io {
            path: path.to_path_buf(),
            message: "scripts path has no parent directory".into(),
        });
    };
    fs::create_dir_all(directory).map_err(|error| ScriptError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| ScriptError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    write(&mut temporary).map_err(|message| ScriptError::Io { path: path.to_owned(), message })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| ScriptError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    let saved = if replace {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    };
    match saved {
        Ok(_) => {}
        Err(error) if !replace && error.error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(ScriptError::Io { path: path.to_owned(), message: error.error.to_string() }),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    if let Ok(file) = fs::File::open(directory) {
        let _ = file.sync_all();
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_scripts_open_the_system_terminal() {
        let saved: Script = serde_json::from_str(r#"{"name":"Build","command":"cargo build"}"#).unwrap();
        assert!(saved.run_in_terminal);
    }

    #[test]
    fn preflight_reads_existing_scripts_and_management_migrates_registered_folders() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        fs::create_dir_all(&base).unwrap();
        let scratch = tempfile::tempdir_in(base).expect("temporary script store");
        let profile = scratch.path().join("profile");
        let folder = scratch.path().join("folder");
        let scope = ScriptScope::Folder(folder.clone());
        let legacy = folder.join(LEGACY_SCRIPTS_DIR).join(FOLDER_SCRIPTS_FILE);
        write_json_atomic(&profile.join(SCRIPT_FOLDERS_FILE), &[&folder]).unwrap();
        write_json_atomic(&legacy, &serde_json::json!({"version": 1, "scripts": [
            {"name": "Check", "description": "one folder", "command": "true", "run_in_terminal": false}
        ]})).unwrap();

        let before = ScriptStore::for_binding(&profile).get(&scope, "Check").unwrap();
        assert!(legacy.is_file());
        assert!(!profile.join("p").exists());

        let store = ScriptStore::new(&profile);
        let (managed, error) = store.managed_scripts(std::iter::empty());
        assert!(error.is_none(), "{error:?}");
        assert_eq!(managed, [before]);
        store.remove(&scope, "Check").unwrap();
        assert!(store.get(&scope, "Check").unwrap_err().is_not_found());
    }

    fn home_fixture() -> (tempfile::TempDir, PathBuf, ScriptStore) {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        fs::create_dir_all(&base).unwrap();
        let scratch = tempfile::tempdir_in(base).expect("temporary script store");
        let home = scratch.path().join("home");
        // The usual layout: the profile is `~/.akerflux`.
        let profile = home.join(LEGACY_SCRIPTS_DIR);
        fs::create_dir_all(&profile).unwrap();
        let store = ScriptStore { home: Some(home.clone()), ..ScriptStore::new(profile) };
        (scratch, home, store)
    }

    fn names(entries: &[ScopedScript]) -> Vec<(&str, &str)> {
        entries.iter().map(|entry| (entry.scope.label(), entry.script.name.as_str())).collect()
    }

    #[test]
    fn a_script_of_the_home_folder_is_global_and_listed_once() {
        let (_scratch, home, store) = home_fixture();
        let folder = ScriptScope::Folder(home.clone());
        store.add(&ScriptScope::Global, "Build", "", "make", true).unwrap();

        let (managed, error) = store.managed_scripts(std::iter::once(home.clone()));
        assert!(error.is_none(), "{error:?}");
        assert_eq!(names(&managed), [("global", "Build")]);
        assert!(store.global_path().is_file(), "the global file is not a folder's to move");

        let added = store.add(&folder, "Check", "", "true", true).unwrap();
        assert_eq!(added.scope, ScriptScope::Global);
        assert!(store.add(&folder, "build", "", "true", true).unwrap_err().is_conflict());
        let expected = [("global", "Build"), ("global", "Check")];
        assert_eq!(names(&store.managed_scripts(std::iter::once(home.clone())).0), expected);
        assert_eq!(names(&store.list(Some(&home)).unwrap()), expected);
        assert_eq!(store.resolve("check", Some(&home)).unwrap().scope, ScriptScope::Global);
        store.remove(&folder, "Check").unwrap();
        assert_eq!(names(&store.list(None).unwrap()), [("global", "Build")]);
    }

    #[test]
    fn scripts_saved_for_the_home_folder_join_the_global_ones() {
        let (_scratch, home, store) = home_fixture();
        store.add(&ScriptScope::Global, "Build", "", "make", true).unwrap();
        store.add(&ScriptScope::Global, "Deploy", "", "make deploy", true).unwrap();
        let script = |name: &str, command: &str| Script {
            name: name.into(),
            description: String::new(),
            command: command.into(),
            run_in_terminal: true,
            fields: Vec::new(),
        };
        let mirror = project_mirror(&mut store.project_folders().unwrap(), &home).unwrap();
        let old = mirror.join(FOLDER_SCRIPTS_FILE);
        write_json_atomic(&old, &ScriptFile {
            version: SCRIPTS_VERSION,
            scripts: vec![script("build", "make"), script("Deploy", "make release"), script("Logs", "tail log")],
        })
        .unwrap();

        let expected =
            [("global", "Build"), ("global", "Deploy"), ("global", "Deploy (home)"), ("global", "Logs")];
        let binding = ScriptStore { home: Some(home.clone()), ..ScriptStore::for_binding(store.profile()) };
        assert_eq!(names(&binding.list(Some(&home)).unwrap()), expected);
        assert!(old.is_file(), "a preflight changes nothing");

        let (managed, error) = store.managed_scripts(std::iter::once(home.clone()));
        assert!(error.is_none(), "{error:?}");
        assert_eq!(names(&managed), expected);
        assert_eq!(managed[2].script.command, "make release");
        assert!(!old.exists());
        assert_eq!(names(&store.list(Some(&home)).unwrap()), expected);
    }

    #[test]
    fn a_broken_home_file_keeps_the_global_scripts() {
        let (_scratch, home, store) = home_fixture();
        store.add(&ScriptScope::Global, "Build", "", "make", true).unwrap();
        let mirror = project_mirror(&mut store.project_folders().unwrap(), &home).unwrap();
        let old = mirror.join(FOLDER_SCRIPTS_FILE);
        fs::write(&old, "broken").unwrap();

        let (managed, error) = store.managed_scripts(std::iter::empty());
        assert_eq!(names(&managed), [("global", "Build")]);
        assert!(error.is_some());
        store.add(&ScriptScope::Global, "Check", "", "true", true).unwrap();
        assert_eq!(fs::read_to_string(&old).unwrap(), "broken");
    }

    #[test]
    fn registered_folders_keep_independent_script_stores() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        fs::create_dir_all(&base).unwrap();
        let scratch = tempfile::tempdir_in(base).expect("temporary script store");
        let first = scratch.path().join("first");
        let second = scratch.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let profile = scratch.path().join("profile");
        let store = ScriptStore::new(&profile);
        store
            .add(
                &ScriptScope::Global,
                "Build",
                "Compile",
                "printf 'global\\n'",
                true,
            )
            .unwrap();
        store
            .add(
                &ScriptScope::Folder(first.clone()),
                "First",
                "Check tests",
                "printf 'first\\n'",
                true,
            )
            .unwrap();
        store
            .add(
                &ScriptScope::Folder(second.clone()),
                "Second",
                "Check docs",
                "printf 'second\\n'",
                true,
            )
            .unwrap();
        assert!(
            store
                .add(&ScriptScope::Global, "build", "Duplicate", "true", true)
                .unwrap_err()
                .is_conflict()
        );

        let reopened = ScriptStore::new(profile);
        let (managed, error) = reopened.managed_scripts(std::iter::empty());
        assert!(error.is_none());
        assert_eq!(managed.len(), 3);
        assert_eq!(
            filter_scripts(&reopened.applicable(&first).unwrap(), "TESTS").len(),
            1
        );
        assert!(
            reopened
                .applicable(&first)
                .unwrap()
                .iter()
                .all(|entry| entry.script.name != "Second")
        );

        let mirror = reopened.project_folders().unwrap().find(&first).unwrap();
        fs::write(mirror.join(FOLDER_SCRIPTS_FILE), b"invalid json").unwrap();
        let (managed, error) = reopened.managed_scripts(std::iter::empty());
        assert!(error.is_some());
        assert_eq!(
            managed
                .iter()
                .map(|entry| entry.script.name.as_str())
                .collect::<Vec<_>>(),
            ["Build", "Second"]
        );
    }
}
