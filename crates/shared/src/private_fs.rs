//! Creating operator-private state with its mode already set.
//!
//! `fs::write`/`create_dir_all` followed by `set_permissions` leaves a window in
//! which the path carries the process umask — 0644 for a file, 0755 for a
//! directory on a default umask — and anything that reads the path inside that
//! window reads a secret. A path that is never repaired stays that way for its
//! whole life, which is what a shared or multi-user host sees.
//!
//! Both builders below set the mode **at creation** and re-assert it afterwards,
//! so a path left behind by an interrupted boot (an older file created under a
//! looser umask) is repaired on the next one. Unix modes; on other platforms the
//! config directory's ACL is the boundary and the setters are no-ops.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Read/write for the owner only.
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;
/// Traverse/read/write for the owner only.
#[cfg(unix)]
const DIR_MODE: u32 = 0o700;

fn open_private_for_write(path: &Path, create_new: bool) -> io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true);
    if create_new {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(FILE_MODE);
    }
    options.open(path)
}

/// Create or replace `path` with `bytes`, owner-only from the first instant.
///
/// The mode rides the `open`, not a later `chmod`: the file never exists with
/// the umask's permissions, so there is no readable window to race.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_private_for_write(path, false)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    // A path that already existed keeps its old mode — `open` only applies the
    // mode it creates with. Re-assert so a stale 0644 file is repaired.
    restrict_file(path)
}

/// Create `path` empty when missing (owner-only at creation) and re-assert the
/// mode on an existing file, so a database created before this rule is repaired
/// at the next open.
pub fn ensure_private_file(path: &Path) -> io::Result<()> {
    match open_private_for_write(path, true) {
        Ok(file) => {
            file.sync_all()?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    restrict_file(path)
}

/// Create `path` as a directory if needed (owner-only) and re-assert its mode.
///
/// An empty path is the current directory and nothing to create: a target
/// written beside a *relative* config (`gateway-token`, `push-vapid-keys.json`)
/// has an empty `parent()`, and `create_dir_all("")` fails with ENOENT. Callers
/// reach here after they have bound a port, so failing on a directory that
/// already exists turned a boot into an error for no gain.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(DIR_MODE))?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(FILE_MODE))
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_private_file_is_owner_only_from_creation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        write_private(&path, b"token").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"token");
        // Replacing keeps the mode (a shorter secret must not leave tail bytes).
        write_private(&path, b"x").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(fs::read(&path).unwrap(), b"x");
    }

    #[test]
    fn a_stale_loose_file_is_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        ensure_private_file(&path).unwrap();
        assert_eq!(mode(&path), 0o600, "an existing 0644 file is tightened");
        assert_eq!(
            fs::read(&path).unwrap(),
            b"old",
            "repairing the mode never truncates existing content"
        );
    }

    #[test]
    fn a_private_dir_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("state").join("inner");
        ensure_private_dir(&nested).unwrap();
        assert_eq!(mode(&nested), 0o700);
        // Idempotent on an existing directory.
        ensure_private_dir(&nested).unwrap();
        assert_eq!(mode(&nested), 0o700);
    }
}

#[cfg(test)]
mod empty_parent_tests {
    use super::*;

    #[test]
    fn an_empty_dir_path_means_here_and_is_not_created() {
        // A file written beside a *relative* config has an empty `parent()`,
        // and `create_dir_all("")` fails with ENOENT. Both callers run after
        // the port bind (token publish, VAPID key persist), so that failure
        // turned a live gateway into a boot error over a directory that
        // already exists.
        ensure_private_dir(Path::new("")).expect("an empty parent means the current directory");
    }
}
