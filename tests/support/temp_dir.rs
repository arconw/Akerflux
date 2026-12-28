use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Restores write access before `TempDir` removes the tree, including during
/// unwinding. Path aliases may point outside the fixture, so skip symlinks.
pub struct TempDirWithReadOnlyChildren(pub tempfile::TempDir);

impl TempDirWithReadOnlyChildren {
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for TempDirWithReadOnlyChildren {
    fn drop(&mut self) {
        make_removable(self.path());
    }
}

fn make_removable(path: &Path) {
    let Ok(metadata) = path.symlink_metadata() else { return };
    if !metadata.is_dir() {
        return;
    }
    let mode = metadata.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            make_removable(&entry.path());
        }
    }
}
