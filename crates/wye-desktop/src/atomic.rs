//! Replacing files atomically.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use std::path::{Path, PathBuf};

use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};
use rustix::io::Errno;

/// Writes `bytes` to `path` so readers see either the old or the new file,
/// never a half-written one: the bytes go to a fresh temporary file in the
/// same directory, which is synced and renamed over `path`. Missing parent
/// directories are created.
///
/// The new file has the permissions of `keep_permissions_from` when that is
/// an existing regular file, else the temporary file's owner-only `0600`.
///
/// A symlink at `path` is never followed or replaced: whatever manages the
/// link owns the file behind it, so this returns an error instead.
///
/// # Errors
///
/// Returns the error from creating, writing, syncing or renaming the file,
/// and [`io::ErrorKind::InvalidInput`] when `path` is a symlink.
pub fn write(path: &Path, bytes: &[u8], keep_permissions_from: Option<&Path>) -> io::Result<()> {
    let temp = stage(path, bytes, keep_permissions_from)?;
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a symlink; not replacing it", path.display()),
        ));
    }
    persist(temp, path, false)
}

/// Writes new text at the path only if its current contents match the supplied
/// snapshot, preserving permissions. An absent snapshot requires a new file.
///
/// # Errors
///
/// The path changed, is managed, or could not be read or written.
pub(crate) fn write_if_unchanged(path: &Path, text: &str, before: Option<&str>) -> io::Result<()> {
    let temp = stage(path, text.as_bytes(), Some(path))?;
    if !matches_snapshot(path, before.map(str::as_bytes))? {
        return Err(changed());
    }
    replace_if_unchanged(temp, path, before)
}

/// Updates `path` with the staged file. For an existing snapshot, compares
/// the inode displaced by the atomic exchange, closing the gap between a
/// preflight read and rename. New paths use exclusive publication.
///
/// # Errors
///
/// The path changed, could not be swapped, or needs manual recovery. A
/// displaced concurrent edit is retained if restoring it would risk another edit.
pub(crate) fn replace_if_unchanged(
    temp: tempfile::NamedTempFile,
    path: &Path,
    before: Option<&str>,
) -> io::Result<()> {
    replace_with_exchange(temp, path, before, |from, to| {
        renameat_with(CWD, from, CWD, to, RenameFlags::EXCHANGE)
    })
}

/// Installs `temp` at `path` against `before`, using `exchange` to swap paths.
/// Filesystems without rename exchange use a fresh snapshot check followed
/// by an atomic rename. A concurrent writer can win between those two calls.
///
/// # Errors
///
/// The snapshot changed, publication failed, or a displaced file needs recovery.
fn replace_with_exchange(
    temp: tempfile::NamedTempFile,
    path: &Path,
    before: Option<&str>,
    exchange: impl Fn(&Path, &Path) -> rustix::io::Result<()>,
) -> io::Result<()> {
    let Some(before) = before else {
        return persist(temp, path, true);
    };
    let written = temp.as_file().metadata()?;
    let matches = |file: &Path| -> io::Result<bool> {
        Ok(matches_snapshot(file, Some(before.as_bytes()))?
            && fs::symlink_metadata(file).is_ok_and(|found| found.mode() == written.mode()))
    };
    let mut displaced = temp.into_temp_path();
    let backup: &Path = displaced.as_ref();
    match exchange(backup, path) {
        Ok(()) => {}
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
            if !matches(path)? {
                return Err(changed());
            }
            displaced.persist(path).map_err(|error| error.error)?;
            sync_parent(path);
            return Ok(());
        }
        Err(Errno::NOENT) if backup.exists() => return Err(changed()),
        Err(error) => return Err(error.into()),
    }
    if matches(backup).unwrap_or(false) {
        sync_parent(path);
        return Ok(());
    }

    let same = |path| fs::symlink_metadata(path).is_ok_and(|found| same_version(&written, &found));
    if same(path) && exchange(backup, path).is_ok() && same(backup) {
        sync_parent(path);
        return Err(changed());
    }
    displaced.disable_cleanup(true);
    sync_parent(path);
    Err(retained(&displaced))
}

/// Removes the file at `path` if it still has `before`. The displaced file
/// is inspected after the rename and restored without overwriting a new path.
///
/// # Errors
///
/// The file could not be removed, was changed by another writer, or needs
/// manual recovery from the retained path in the error.
pub(crate) fn remove_if_unchanged(path: &Path, before: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut displaced = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
    let backup: &Path = displaced.as_ref();
    fs::rename(path, backup)?;
    if matches_snapshot(backup, Some(before)).unwrap_or(false) {
        sync_parent(path);
        return Ok(());
    }
    if renameat_with(CWD, backup, CWD, path, RenameFlags::NOREPLACE).is_ok() {
        sync_parent(path);
        return Err(changed());
    }
    displaced.disable_cleanup(true);
    sync_parent(path);
    Err(retained(&displaced))
}

/// Opens `path` for reading without following links or waiting on pipes.
fn open_snapshot(path: &Path) -> io::Result<fs::File> {
    let flag = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed();
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(flag)
        .open(path)
}

/// Reads a regular file at `path` before a planned removal.
///
/// # Errors
///
/// The path is not a regular file or could not be read.
pub(crate) fn read_for_removal(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = open_snapshot(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether the regular writable file at `path` matches the text snapshot,
/// or is absent when no snapshot was supplied. Opens without following links.
///
/// # Errors
///
/// The file could not be read or inspected.
fn matches_snapshot(path: &Path, before: Option<&[u8]>) -> io::Result<bool> {
    let mut file = match open_snapshot(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(before.is_none()),
        Err(error) => return Err(error),
    };
    let Some(before) = before else {
        return Ok(false);
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.permissions().readonly() || meta.len() != before.len() as u64 {
        return Ok(false);
    }
    let mut contents = Vec::new();
    (&mut file)
        .take(meta.len() + 1)
        .read_to_end(&mut contents)?;
    Ok(contents == before)
}

/// Whether both snapshots identify the same inode and content revision.
/// A rename changes ctime, so compare mtime and size instead.
fn same_version(first: &fs::Metadata, second: &fs::Metadata) -> bool {
    first.dev() == second.dev()
        && first.ino() == second.ino()
        && first.len() == second.len()
        && first.mtime() == second.mtime()
        && first.mtime_nsec() == second.mtime_nsec()
        && first.mode() == second.mode()
}

/// The error for a file edited after planning an update.
fn changed() -> io::Error {
    io::Error::other("the file changed while preparing the update; try again")
}

/// An update left a displaced file at this path after an incomplete rollback.
#[derive(Debug, thiserror::Error)]
#[error("a displaced copy is preserved at {}", .0.display())]
pub(crate) struct RetainedCopy(PathBuf);

/// Reports that concurrent edits displaced a file to `path` and restoring it failed.
fn retained(path: &Path) -> io::Error {
    io::Error::other(RetainedCopy(path.to_owned()))
}

/// Stages `bytes` for `path` in a synced temporary file in its own directory.
/// Copies permissions from `keep_permissions_from` when it is a regular file.
///
/// # Errors
///
/// Directory creation, file writing, inspection, or syncing may fail.
pub(crate) fn stage(
    path: &Path,
    bytes: &[u8],
    keep_permissions_from: Option<&Path>,
) -> io::Result<tempfile::NamedTempFile> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    let permissions = keep_permissions_from
        .and_then(|source| fs::symlink_metadata(source).ok())
        .filter(fs::Metadata::is_file)
        .map(|meta| meta.permissions());
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions)?;
    }
    temp.as_file().sync_all()?;
    Ok(temp)
}

/// Installs staged `temp` at `path`, requiring it to be absent if
/// `must_be_absent` is set. Syncing the directory is best effort because a
/// failed sync cannot undo a successful rename.
///
/// # Errors
///
/// Renaming the temporary file may fail, including if the path already exists
/// when it must be absent.
pub(crate) fn persist(
    temp: tempfile::NamedTempFile,
    path: &Path,
    must_be_absent: bool,
) -> io::Result<()> {
    if must_be_absent {
        temp.persist_noclobber(path).map_err(|error| error.error)?;
    } else {
        temp.persist(path).map_err(|error| error.error)?;
    }
    sync_parent(path);
    Ok(())
}

/// Syncs the parent directory after a rename, when the filesystem allows it.
fn sync_parent(path: &Path) {
    if let Some(dir) = path.parent().and_then(|parent| fs::File::open(parent).ok()) {
        let _ = dir.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn creates_directories_and_leaves_no_temp_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a/b/file");
        write(&path, b"one", None).unwrap();
        write(&path, b"two", None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(names(&root.path().join("a/b")), vec!["file"]);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn keeps_permissions_from_a_regular_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        write(&path, b"new", Some(&path)).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn refuses_a_symlink_at_the_destination() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        fs::write(&target, "kept").unwrap();
        let link = root.path().join("link");
        symlink(&target, &link).unwrap();
        let error = write(&link, b"new", Some(&link)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(names(root.path()), vec!["link", "target"]);
    }
    #[test]
    fn def_02_unsupported_exchange_rechecks_before_renaming() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mimeapps.list");
        fs::write(&path, "original").unwrap();
        let stage_update = || stage(&path, b"staged", Some(&path)).unwrap();
        replace_with_exchange(stage_update(), &path, Some("original"), |_, _| {
            Err(Errno::INVAL)
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "staged");

        let temp = stage_update();
        let error = replace_with_exchange(temp, &path, Some("staged"), |_, to| {
            fs::write(to, "other editor").unwrap();
            Err(Errno::OPNOTSUPP)
        })
        .unwrap_err();
        assert_eq!(error.to_string(), changed().to_string());
        assert_eq!(fs::read_to_string(&path).unwrap(), "other editor");
    }

    #[test]
    fn def_02_a_vanished_destination_is_a_snapshot_conflict() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mimeapps.list");
        let temp = stage(&path, b"staged", None).unwrap();
        let error = replace_if_unchanged(temp, &path, Some("original")).unwrap_err();
        assert_eq!(error.to_string(), changed().to_string());
        assert!(!path.exists());
    }

    #[test]
    fn def_02_failed_reverse_exchange_reports_incomplete_mime_rollback() {
        use crate::default_browser::DefaultBrowserError;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mimeapps.list");
        fs::write(&path, "other editor").unwrap();
        let temp = stage(&path, b"staged", Some(&path)).unwrap();
        let backup = temp.path().to_owned();
        let error = replace_with_exchange(temp, &path, Some("original"), |from, to| {
            if from == backup && fs::read_to_string(to).unwrap() == "other editor" {
                renameat_with(CWD, from, CWD, to, RenameFlags::EXCHANGE)
            } else {
                Err(Errno::ACCESS)
            }
        })
        .unwrap_err();
        let error = DefaultBrowserError::update(&path, error);
        assert!(matches!(error, DefaultBrowserError::Rollback { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), "staged");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "other editor");
    }

    /// DEF-02: restores the newer file captured by the exchange.
    #[test]
    fn def_02_exchange_restores_the_file_that_actually_occupied_the_destination() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mimeapps.list");
        let before = "[Default Applications]\n";
        let newer = "[Added Associations]\nimage/png=kate.desktop;\n";
        fs::write(&path, before).unwrap();
        let temp = stage(&path, b"staged MIME registration", Some(&path)).unwrap();
        assert!(matches_snapshot(&path, Some(before.as_bytes())).unwrap());
        write(&path, newer.as_bytes(), Some(&path)).unwrap();

        assert!(replace_if_unchanged(temp, &path, Some(before)).is_err());

        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        assert_eq!(names(root.path()), vec!["mimeapps.list"]);
    }
    /// DEF-02: a rollback preserves an unrelated replacement at a new path.
    #[test]
    fn def_02_rollback_of_a_new_file_preserves_a_replaced_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mimeapps.list");
        let before = b"[Default Applications]\n";
        let newer = b"[Added Associations]\nimage/png=kate.desktop;\n";
        write(&path, before, None).unwrap();
        write(&path, newer, Some(&path)).unwrap();

        assert!(remove_if_unchanged(&path, before).is_err());

        assert_eq!(fs::read(&path).unwrap(), newer);
        assert_eq!(names(root.path()), vec!["mimeapps.list"]);
    }
}
