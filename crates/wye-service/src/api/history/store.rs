//! The history file, `$XDG_STATE_HOME/wye/history.json` (decision 10,
//! PIPE-16): read once, rewritten atomically after every change. Blocking.
//!
//! History never stops a link. A file that is not a history this Wye reads
//! (a hand edit, a newer version after a downgrade) is set aside as
//! `history.json.bak` and history starts over; while that copy is there, a
//! later unusable file goes to `history.json.bak2` instead, so the first one
//! is never replaced. A file that cannot be read at all is left alone, so no
//! save ever destroys it.

use std::io;
use std::path::{Path, PathBuf};

use wye_api::Error;
use wye_core::history::History;

use crate::api::link::Environment;

/// The history file's name, next to `state.toml`.
const FILE: &str = "history.json";

/// Where the history lives for `environment`.
pub(crate) fn path(environment: &Environment) -> PathBuf {
    environment
        .state
        .parent()
        .map_or_else(|| PathBuf::from(FILE), |dir| dir.join(FILE))
}

/// Where unusable histories at `path` are set aside: the first one, and the
/// latest of those after it.
fn backup_paths(path: &Path) -> [PathBuf; 2] {
    ["json.bak", "json.bak2"].map(|extension| path.with_extension(extension))
}

/// The history stored at `path`; empty when the file is missing, or once an
/// unusable one was set aside.
///
/// # Errors
///
/// `Failed` when the file cannot be read, or is unusable and cannot be set
/// aside.
pub(crate) fn load(path: &Path) -> Result<History, Error> {
    let failed = |what: &str, error: &dyn std::fmt::Display| {
        Error::failed(format!("cannot {what} {}: {error}", path.display()))
    };
    let problem = match std::fs::read_to_string(path) {
        Ok(text) => match History::from_json(&text) {
            Ok(history) => return Ok(history),
            Err(error) => error.to_string(),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(History::new()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => error.to_string(),
        Err(error) => return Err(failed("read", &error)),
    };
    let [first, later] = backup_paths(path);
    let backup = if first.exists() { later } else { first };
    std::fs::rename(path, backup).map_err(|error| failed("set aside", &error))?;
    tracing::warn!(path = %path.display(), %problem, "unusable history set aside; starting over");
    Ok(History::new())
}

/// Remove the set-aside copies of the history at `path`, if there are any.
///
/// # Errors
///
/// `Failed` when one exists and cannot be removed.
pub(crate) fn discard_backups(path: &Path) -> Result<(), Error> {
    for backup in backup_paths(path) {
        match std::fs::remove_file(&backup) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(Error::failed(format!(
                    "cannot remove {}: {error}",
                    backup.display()
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Replace the file with `history`.
///
/// # Errors
///
/// `Failed` when it cannot be written.
pub(crate) fn save(path: &Path, history: &History) -> Result<(), Error> {
    let text = history
        .to_json()
        .map_err(|error| Error::failed(format!("cannot encode the history: {error}")))?;
    wye_desktop::atomic::write(path, text.as_bytes(), Some(path))
        .map_err(|error| Error::failed(format!("cannot save {}: {error}", path.display())))
}

#[cfg(test)]
mod tests {
    use wye_core::Target;
    use wye_core::history::{CAPACITY, HistoryEntry, Reason};
    use wye_core::pipeline::EntryPoint;

    use super::*;

    /// A picker-routed history entry for `url`.
    fn entry(url: &str) -> HistoryEntry {
        HistoryEntry {
            id: 0,
            time: 1,
            original: url.to_owned(),
            url: url.to_owned(),
            entry: EntryPoint::Handler,
            source: None,
            target: Target::Picker,
            reason: Reason::Picker,
            expanded: false,
            cleaned: false,
            transformed: false,
        }
    }

    #[test]
    fn the_ring_survives_a_restart() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("wye").join(FILE);
        let history = (0..=CAPACITY).fold(History::new(), |history, i| {
            history.record(entry(&format!("https://example.com/{i}")))
        });
        save(&path, &history).expect("saved");
        let loaded = load(&path).expect("readable");
        assert_eq!(loaded, history);
        assert_eq!(loaded.entries().len(), CAPACITY, "ADV-09: the last 100");
        assert_eq!(
            loaded.entries()[0].url,
            format!("https://example.com/{CAPACITY}"),
            "newest first"
        );
    }

    #[test]
    fn pipe16_a_broken_file_is_set_aside_before_history_starts_over() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(FILE);
        std::fs::write(&path, "{").expect("written");
        assert_eq!(load(&path).expect("started over").entries(), []);
        let [first, later] = backup_paths(&path);
        assert_eq!(std::fs::read_to_string(&first).expect("kept"), "{");
        std::fs::write(&path, "[").expect("written");
        load(&path).expect("started over again");
        assert_eq!(std::fs::read_to_string(&first).expect("kept"), "{");
        assert_eq!(std::fs::read_to_string(&later).expect("kept"), "[");
        discard_backups(&path).expect("removed");
        assert!(
            !first.exists() && !later.exists(),
            "ADV-09: cleared means gone"
        );
        let none = load(&dir.path().join("none.json")).expect("empty");
        assert_eq!(none.entries(), []);
    }
}
