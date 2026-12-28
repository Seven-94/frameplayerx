//! Writing files so nobody ever reads half of one: into a temporary file
//! beside it (its name and `.tmp`), then renamed.

use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Where [`write_atomic`] and [`write_private`] write `path` first.
pub fn temporary(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Doesn't wait for the disk: the settings are written as a slider moves.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = temporary(path);
    let written = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Like [`write_atomic`], for secrets: only the user can read the file (mode
/// 0600) and the folder, when it is new (0700), and it is on the disk before
/// it takes the old one's place.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(dir)?;
    }
    let tmp = temporary(path);
    let result = (|| -> io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&tmp)?;
        // `mode` only applies on creation; tighten a leftover temp file too.
        #[cfg(unix)]
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_leaves_nothing_beside_the_file() {
        let dir = std::env::temp_dir().join(format!("fp-files-{}", std::process::id()));
        // A folder in the file's place can't be replaced.
        let path = dir.join("settings.json");
        std::fs::create_dir_all(&path).unwrap();
        let written = write_atomic(&path, b"{}");
        let left = temporary(&path).exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(written.is_err() && !left);
    }
}
