//! One folder in the profile for the state of each project. Nothing is written
//! into the project itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Names the project that a folder belongs to.
const MARKER: &str = "project.json";
const MAX_NAME: usize = 24;

#[derive(Default)]
pub struct ProjectFolders {
    root: PathBuf,
    folders: BTreeMap<PathBuf, PathBuf>,
}

impl ProjectFolders {
    /// Finds the folders that already exist in `root`.
    pub fn open(root: &Path) -> Result<Self, String> {
        private_dir(root)?;
        let entries = std::fs::read_dir(root).map_err(|error| error.to_string())?;
        let folders = entries
            .flatten()
            .filter_map(|entry| {
                let marker = std::fs::read(entry.path().join(MARKER)).ok()?;
                let project = serde_json::from_slice::<PathBuf>(&marker).ok()?;
                Some((project, entry.path()))
            })
            .collect();
        Ok(Self {
            root: root.to_owned(),
            folders,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn get(&self, project: &Path) -> Option<&Path> {
        self.folders.get(project).map(PathBuf::as_path)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.folders
            .iter()
            .map(|(project, folder)| (project.as_path(), folder.as_path()))
    }

    /// The folder of a project, created on first use. It has the short name of
    /// the project, with a number when another project already took that name.
    pub fn ensure(&mut self, project: &Path) -> Result<PathBuf, String> {
        if let Some(folder) = self.get(project).filter(|folder| folder.is_dir()) {
            return Ok(folder.to_owned());
        }
        let name = short_name(project);
        let folder = (1..)
            .map(|number| match number {
                1 => self.root.join(&name),
                number => self.root.join(format!("{name}-{number}")),
            })
            .find(|folder| folder.symlink_metadata().is_err())
            .ok_or("no free folder name")?;
        private_dir(&folder)?;
        let marker = serde_json::to_vec(project).map_err(|error| error.to_string())?;
        std::fs::write(folder.join(MARKER), marker)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
        self.folders.insert(project.to_owned(), folder.clone());
        Ok(folder)
    }
}

fn short_name(project: &Path) -> String {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let name = name
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || "-_.".contains(character) {
                character
            } else {
                '-'
            }
        })
        .take(MAX_NAME)
        .collect::<String>();
    let name = name.trim_matches(['.', '-']);
    if name.is_empty() { "project".into() } else { name.into() }
}

pub(crate) fn private_dir(path: &Path) -> Result<(), String> {
    let create = || {
        std::fs::create_dir_all(path)?;
        set_mode(path, 0o700)
    };
    create().map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
pub(crate) fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_keeps_its_project_and_a_shared_name_gets_a_number() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp");
        std::fs::create_dir_all(&base).unwrap();
        let root = tempfile::tempdir_in(base).unwrap();
        let (first, second) = (Path::new("/work/app"), Path::new("/other/app"));
        let mut folders = ProjectFolders::open(root.path()).unwrap();
        assert_eq!(folders.ensure(first).unwrap(), root.path().join("app"));
        assert_eq!(folders.ensure(second).unwrap(), root.path().join("app-2"));

        let mut folders = ProjectFolders::open(root.path()).unwrap();
        assert_eq!(folders.ensure(second).unwrap(), root.path().join("app-2"));
        assert_eq!(folders.get(first).unwrap(), root.path().join("app"));
    }

    #[test]
    fn names_are_short_and_safe() {
        assert_eq!(short_name(Path::new("/x/My App!")), "My-App");
        assert_eq!(short_name(Path::new("/x/..hidden")), "hidden");
        assert_eq!(short_name(Path::new("/")), "project");
        assert_eq!(short_name(Path::new(&format!("/{}", "a".repeat(99)))).len(), MAX_NAME);
    }
}
