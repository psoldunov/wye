//! Import and export files (RUL-02): the path behind a file dialog's URL,
//! and reading and writing the rules file.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::PathBuf;

use url::Url;
use wye_core::rule::MAX_RULE_TRANSFER_BYTES;
use wye_desktop::atomic;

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
/// unless all of `text` was written, and keeps its permissions; a new one is
/// the owner's alone. A symlink keeps pointing at its file, which is the one
/// replaced. Backups over [`MAX_RULE_TRANSFER_BYTES`] are refused before
/// the destination is touched (RUL-02).
///
/// # Errors
///
/// A message for the user.
pub fn write(chosen: &str, text: &str) -> Result<(), String> {
    if text.len() > MAX_RULE_TRANSFER_BYTES {
        return Err("cannot export more than 16 MiB of rules and scripts".to_owned());
    }
    let path = local_path(chosen)?;
    let target = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    atomic::write(&target, text.as_bytes(), Some(&target))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Read the rules file a dialog chose, of at most [`MAX_RULE_TRANSFER_BYTES`]
/// (RUL-02). The size is counted while reading: the one a file reports is
/// not trusted.
///
/// # Errors
///
/// A message for the user.
pub fn read(chosen: &str) -> Result<String, String> {
    let path = local_path(chosen)?;
    let cannot = |why: &str| format!("cannot read {}: {why}", path.display());
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|file| {
            file.take(MAX_RULE_TRANSFER_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| cannot(&error.to_string()))?;
    if bytes.len() > MAX_RULE_TRANSFER_BYTES {
        return Err(cannot(
            "it is larger than 16 MiB, too large for a rules file",
        ));
    }
    String::from_utf8(bytes).map_err(|_| cannot("it is not UTF-8 text"))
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
    use std::os::unix::fs::PermissionsExt as _;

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

    #[test]
    fn rul_02_an_export_is_private_and_touches_no_other_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("wye-rules.toml");
        let bystander = dir
            .path()
            .join(format!(".wye-rules.toml.{}.tmp", std::process::id()));
        fs::write(&bystander, "not ours").expect("someone else's file");
        write(path.to_str().expect("UTF-8"), "rules").expect("written");
        let mode = fs::metadata(&path).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&bystander).expect("read"), "not ours");
    }

    #[test]
    fn rul_02_transfer_round_trips_at_the_limit_and_preserves_the_backup_above_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("big.toml");
        let name = path.to_str().expect("UTF-8");
        let limit = 16 * 1024 * 1024;
        let header = "format = \"wye-rules\"\n#";
        let backup = format!("{header}{}", "a".repeat(limit - header.len()));
        write(name, &backup).expect("export at the limit");
        assert_eq!(read(name).expect("import at the limit"), backup);

        let oversized = "b".repeat(limit + 1);
        assert!(
            write(name, &oversized)
                .expect_err("over the limit")
                .contains("16 MiB")
        );
        assert_eq!(read(name).expect("earlier backup"), backup);

        fs::write(&path, oversized).expect("external file");
        assert!(read(name).expect_err("over the limit").contains("16 MiB"));
    }
}
