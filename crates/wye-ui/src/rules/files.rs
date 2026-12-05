//! Import and export files (RUL-02): the path behind a file dialog's URL,
//! and reading and writing the rules file.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use url::Url;

/// The local path a file dialog chose (`file:///…`), or a plain path.
///
/// # Errors
///
/// When the URL is not a local file.
pub fn local_path(chosen: &str) -> Result<PathBuf, String> {
    if chosen.starts_with('/') {
        return Ok(PathBuf::from(chosen));
    }
    Url::parse(chosen)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .ok_or_else(|| format!("{chosen} is not a local file"))
}

/// Write `text` to the file a dialog chose. A file already there stays whole
/// unless all of `text` was written.
///
/// # Errors
///
/// A message for the user.
pub fn write(chosen: &str, text: &str) -> Result<(), String> {
    let path = local_path(chosen)?;
    replace(&path, text.as_bytes())
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Put `bytes` at `path` by renaming a complete temporary sibling over it.
/// A symlink keeps pointing at its file, which is the one replaced.
///
/// # Errors
///
/// When the sibling cannot be written or renamed; `path` is untouched then.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut temporary_name = OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = target.with_file_name(temporary_name);
    fill(&temporary, &target, bytes)
        .and_then(|()| fs::rename(&temporary, &target))
        .inspect_err(|_| {
            if let Err(error) = fs::remove_file(&temporary) {
                tracing::debug!(%error, path = %temporary.display(), "no temporary file to remove");
            }
        })
}

/// Create `temporary` with `bytes`, on disk, with the permissions of
/// `target` when that exists.
///
/// # Errors
///
/// When the file exists already or cannot be written.
fn fill(temporary: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    file.write_all(bytes)?;
    if let Ok(existing) = fs::metadata(target) {
        file.set_permissions(existing.permissions())?;
    }
    file.sync_all()
}

/// Read the file a dialog chose.
///
/// # Errors
///
/// A message for the user.
pub fn read(chosen: &str) -> Result<String, String> {
    let path = local_path(chosen)?;
    fs::read_to_string(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Run file `work` on the runtime's blocking pool: a slow disk or mount must
/// hold up neither the Qt thread nor the D-Bus worker, which serves the
/// picker. Returns what `work` returns.
///
/// # Errors
///
/// `work`'s error, or a message when it did not finish.
pub async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(format!("the file task failed: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rul_02_dialog_urls_become_paths() {
        assert_eq!(
            local_path("file:///tmp/a%20b.toml").expect("local"),
            PathBuf::from("/tmp/a b.toml")
        );
        assert_eq!(
            local_path("/tmp/x").expect("local"),
            PathBuf::from("/tmp/x")
        );
        assert!(local_path("https://example.com/x").is_err());
    }

    #[test]
    fn rul_02_files_round_trip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("wye-rules.toml");
        let url = Url::from_file_path(&path).expect("url").to_string();
        write(&url, "format = \"wye-rules\"\n").expect("written");
        assert_eq!(read(&url).expect("read"), "format = \"wye-rules\"\n");
        assert!(read("file:///nonexistent/x.toml").is_err());
    }

    #[test]
    fn rul_02_an_export_replaces_the_old_file_without_truncating_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("wye-rules.toml");
        let witness = dir.path().join("old");
        fs::write(&path, "old").expect("an earlier export");
        // A second name for the earlier export's bytes: writing in place
        // would change them too.
        fs::hard_link(&path, &witness).expect("linked");
        write(path.to_str().expect("UTF-8"), "new").expect("written");
        assert_eq!(fs::read_to_string(&path).expect("read"), "new");
        assert_eq!(fs::read_to_string(&witness).expect("read"), "old");
        assert_eq!(fs::read_dir(dir.path()).expect("listed").count(), 2);
    }
}
