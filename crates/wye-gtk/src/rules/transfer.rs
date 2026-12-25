//! Import Rules… and Export Rules… (RUL-02): a `GtkFileDialog` (the portal's
//! file chooser where there is one) picks the file; GIO reads or writes it
//! without blocking the window; the service does the rest (`ImportRules`
//! adds the file's rules at the end of the list, `ExportRules` returns all
//! rules with their scripts as one file). A rules file is UTF-8 text of at
//! most [`MAX_RULE_TRANSFER_BYTES`], written for its owner only.
//!
//! KDE counterpart: `importFrom` / `exportTo` in
//! crates/wye-ui/src/bridge/rules.rs.

use adw::prelude::*;
use gtk::{gio, glib};
use wye_core::rule::MAX_RULE_TRANSFER_BYTES;

use crate::error_text;
use crate::settings::store::SettingsStore;

/// The name an export suggests.
const EXPORT_NAME: &str = "wye-rules.toml";
/// Why a larger file is not imported.
const IMPORT_TOO_LARGE: &str = "The file is larger than 16 MiB, too large for a rules file.";
/// Why a larger export is not written.
const EXPORT_TOO_LARGE: &str = "Cannot export the rules. With their scripts they come to more than 16 MiB, more than an import takes. No file was written.";

/// What a transfer did, for the page's toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// `count` rules were added.
    Imported(u32),
    Exported,
    /// The message for the user.
    Failed(String),
}

impl Outcome {
    /// The toast's text.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Imported(1) => "Imported 1 rule".to_owned(),
            Self::Imported(count) => format!("Imported {count} rules"),
            Self::Exported => "Rules exported".to_owned(),
            Self::Failed(message) => message.clone(),
        }
    }
}

/// Wye rules files, and everything.
fn filters(all_files: bool) -> gio::ListStore {
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    let rules = gtk::FileFilter::new();
    rules.set_name(Some("Wye rules (*.toml)"));
    rules.add_suffix("toml");
    filters.append(&rules);
    if all_files {
        let all = gtk::FileFilter::new();
        all.set_name(Some("All files"));
        all.add_pattern("*");
        filters.append(&all);
    }
    filters
}

/// Read `file`, but no more than one byte past [`MAX_RULE_TRANSFER_BYTES`]: the size
/// a file reports is not trusted.
///
/// # Errors
///
/// When the file cannot be opened or read.
async fn read_capped(file: &gio::File) -> Result<Vec<u8>, glib::Error> {
    let stream = file.read_future(glib::Priority::DEFAULT).await?;
    let mut bytes = Vec::new();
    while bytes.len() <= MAX_RULE_TRANSFER_BYTES {
        let wanted = MAX_RULE_TRANSFER_BYTES + 1 - bytes.len();
        let chunk = stream
            .read_bytes_future(wanted, glib::Priority::DEFAULT)
            .await?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// The text of a rules file holding `bytes`, exactly as written.
///
/// # Errors
///
/// Why `bytes` cannot be a rules file, for the user.
fn rules_text(bytes: Vec<u8>) -> Result<String, &'static str> {
    if bytes.len() > MAX_RULE_TRANSFER_BYTES {
        return Err(IMPORT_TOO_LARGE);
    }
    String::from_utf8(bytes).map_err(|_| "The file is not UTF-8 text.")
}

/// Ask for a rules file and [`import_file`] it through `store`; `done` runs
/// unless the user cancels or Wye is quitting by then.
pub fn import(window: &gtk::Window, store: &SettingsStore, done: impl FnOnce(Outcome) + 'static) {
    let dialog = gtk::FileDialog::builder()
        .title("Import Rules")
        .modal(true)
        .filters(&filters(true))
        .build();
    let window = window.clone();
    let store = store.clone();
    glib::spawn_future_local(async move {
        if let Ok(file) = dialog.open_future(Some(&window)).await {
            import_file(&store, file, done);
        }
    });
}

/// Read the rules `file` and import it through `store`, whose quit waits from
/// now until the service answers and reports a file that could not be read or
/// was refused (SET-06). `done` gets what happened. A file chosen once edits
/// are frozen is left alone and `done` is dropped.
pub(crate) fn import_file(
    store: &SettingsStore,
    file: gio::File,
    done: impl FnOnce(Outcome) + 'static,
) {
    let Some(changing) = store.begin_change() else {
        tracing::warn!("a rules file chosen while Wye quits is not imported");
        return;
    };
    let store = store.clone();
    glib::spawn_future_local(async move {
        let text = match read_capped(&file).await {
            Ok(bytes) => rules_text(bytes).map_err(str::to_owned),
            Err(error) => Err(error.to_string()),
        };
        match text {
            Ok(text) => changing.send(
                move |proxy| async move { proxy.import_rules(&text).await },
                move |store, answer| {
                    done(match answer {
                        Ok(count) => Outcome::Imported(count),
                        Err(error) => {
                            store.keep_for_quit(&error);
                            Outcome::Failed(format!(
                                "Cannot import the rules. {}",
                                error_text::describe(&error).sentence()
                            ))
                        }
                    });
                },
            ),
            Err(reason) => {
                let message = format!("Cannot read the file. {reason}");
                store.keep_for_quit(&wye_api::Error::failed(message.clone()));
                done(Outcome::Failed(message));
                drop(changing);
            }
        }
    });
}

/// Ask where to save and export every rule there.
pub fn export(window: &gtk::Window, done: impl FnOnce(Outcome) + 'static) {
    let dialog = gtk::FileDialog::builder()
        .title("Export Rules")
        .modal(true)
        .initial_name(EXPORT_NAME)
        .filters(&filters(false))
        .build();
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Ok(file) = dialog.save_future(Some(&window)).await else {
            return;
        };
        crate::service::request(
            |proxy| async move { proxy.export_rules().await },
            move |answer| match answer {
                Ok(text) => {
                    glib::spawn_future_local(write(file, text, done));
                }
                Err(error) => done(Outcome::Failed(format!(
                    "Cannot export the rules. {}",
                    error_text::describe(&error).sentence()
                ))),
            },
        );
    });
}

/// The file `file` leads to: where a symlink points, so that a write replaces
/// that file and not the link. `file` itself when it is new or not local.
/// Resolved off the main thread, which a stalled mount would block.
async fn followed(file: gio::File) -> gio::File {
    let Some(path) = file.path() else {
        return file;
    };
    match gio::spawn_blocking(move || path.canonicalize()).await {
        Ok(Ok(target)) => gio::File::for_path(target),
        _ => file,
    }
}

/// Write the exported `text` to `file`, then run `done` with what happened.
/// A text too large to import again leaves the file alone. A symlink keeps
/// pointing at its file, which is the one replaced ([`followed`]).
///
/// # Remarks
///
/// GIO writes a temporary file of its own beside `file` and renames it over
/// it, off the main thread. `REPLACE_DESTINATION` alone would create that
/// file with the umask's permissions, opening up a private file being
/// replaced; `PRIVATE` keeps it, and so the export, readable by its owner
/// only.
async fn write(file: gio::File, text: String, done: impl FnOnce(Outcome)) {
    if text.len() > MAX_RULE_TRANSFER_BYTES {
        done(Outcome::Failed(EXPORT_TOO_LARGE.to_owned()));
        return;
    }
    let written = followed(file)
        .await
        .replace_contents_future(
            text.into_bytes(),
            None,
            false,
            gio::FileCreateFlags::REPLACE_DESTINATION | gio::FileCreateFlags::PRIVATE,
        )
        .await;
    done(match written {
        Ok(_) => Outcome::Exported,
        Err((_, error)) => Outcome::Failed(format!("Cannot write the file: {error}")),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rul_02_outcomes_read_as_on_kde() {
        assert_eq!(Outcome::Imported(1).text(), "Imported 1 rule");
        assert_eq!(Outcome::Imported(3).text(), "Imported 3 rules");
        assert_eq!(Outcome::Exported.text(), "Rules exported");
        assert_eq!(Outcome::Failed("x".into()).text(), "x");
    }

    #[test]
    fn rul_02_an_import_takes_only_small_utf_8_text() {
        assert_eq!(
            rules_text(b"name = \"x\"".to_vec()).as_deref(),
            Ok("name = \"x\"")
        );
        assert!(rules_text(vec![b'a', 0xff]).is_err(), "nothing is replaced");
        assert!(rules_text(vec![b'a'; MAX_RULE_TRANSFER_BYTES]).is_ok());
        assert!(rules_text(vec![b'a'; MAX_RULE_TRANSFER_BYTES + 1]).is_err());
    }

    /// What exporting `text` to `path` ends in, on a main context of its own.
    fn export_to(path: &std::path::Path, text: String) -> Outcome {
        let context = glib::MainContext::new();
        let mut outcome = None;
        context
            .with_thread_default(|| {
                let file = gio::File::for_path(path);
                context.block_on(write(file, text, |done| outcome = Some(done)));
            })
            .expect("a main context");
        outcome.expect("an outcome")
    }

    #[test]
    fn rul_02_an_export_stays_private_and_can_be_imported() {
        use std::os::unix::fs::PermissionsExt as _;

        let name = format!("wye-gtk-export-{}.toml", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, "old").expect("a file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("a mode");
        let refused = export_to(&path, "a".repeat(MAX_RULE_TRANSFER_BYTES + 1));
        assert_eq!(refused, Outcome::Failed(EXPORT_TOO_LARGE.to_owned()));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "old");
        let backup = "a".repeat(MAX_RULE_TRANSFER_BYTES);
        assert_eq!(export_to(&path, backup.clone()), Outcome::Exported);
        let file = gio::File::for_path(&path);
        let context = glib::MainContext::new();
        let imported = context
            .with_thread_default(|| context.block_on(read_capped(&file)))
            .expect("a main context")
            .expect("read the export at the limit");
        assert_eq!(rules_text(imported).expect("import at the limit"), backup);
        let mode = std::fs::metadata(&path).expect("written").permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        std::fs::remove_file(&path).expect("removed");
    }

    #[test]
    fn rul_02_an_export_over_a_symlink_replaces_the_linked_file() {
        let name = format!("wye-gtk-export-link-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir(&folder).expect("a folder of this test's own");
        std::fs::create_dir(folder.join("dotfiles")).expect("a folder");
        let linked = folder.join("dotfiles/rules.toml");
        std::fs::write(&linked, "old").expect("a file");
        let link = folder.join("wye-rules.toml");
        std::os::unix::fs::symlink(&linked, &link).expect("a link");
        assert_eq!(export_to(&link, "new".to_owned()), Outcome::Exported);
        assert_eq!(std::fs::read_to_string(&linked).expect("read"), "new");
        assert_eq!(std::fs::read_link(&link).expect("still a link"), linked);
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
