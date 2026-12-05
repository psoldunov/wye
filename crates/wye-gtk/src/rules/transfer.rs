//! Import Rules… and Export Rules… (RUL-02): a `GtkFileDialog` (the portal's
//! file chooser where there is one) picks the file; GIO reads or writes it
//! without blocking the window; the service does the rest (`ImportRules`
//! adds the file's rules at the end of the list, `ExportRules` returns all
//! rules with their scripts as one file). An import takes UTF-8 text of at
//! most [`MAX_IMPORT_BYTES`].
//!
//! KDE counterpart: `importFrom` / `exportTo` in
//! crates/wye-ui/src/bridge/rules.rs.

use adw::prelude::*;
use gtk::{gio, glib};

use crate::error_text;

/// The name an export suggests.
const EXPORT_NAME: &str = "wye-rules.toml";
/// The largest file an import reads: rules and their scripts fit many times
/// over, and "All files" lets any file be picked.
const MAX_IMPORT_BYTES: usize = 1024 * 1024;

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

/// Read `file`, but no more than one byte past [`MAX_IMPORT_BYTES`]: the
/// size a file reports is not trusted.
async fn read_capped(file: &gio::File) -> Result<Vec<u8>, glib::Error> {
    let stream = file.read_future(glib::Priority::DEFAULT).await?;
    let mut bytes = Vec::new();
    while bytes.len() <= MAX_IMPORT_BYTES {
        let wanted = MAX_IMPORT_BYTES + 1 - bytes.len();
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

/// The text of a rules file holding `bytes`, exactly as written, or why it
/// cannot be one.
fn rules_text(bytes: Vec<u8>) -> Result<String, &'static str> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err("The file is larger than 1 MiB, too large for a rules file.");
    }
    String::from_utf8(bytes).map_err(|_| "The file is not UTF-8 text.")
}

/// Ask for a rules file and import it; `done` runs unless the user
/// cancels.
pub fn import(window: &gtk::Window, done: impl FnOnce(Outcome) + 'static) {
    let dialog = gtk::FileDialog::builder()
        .title("Import Rules")
        .modal(true)
        .filters(&filters(true))
        .build();
    let window = window.clone();
    glib::spawn_future_local(async move {
        let Ok(file) = dialog.open_future(Some(&window)).await else {
            return;
        };
        let text = match read_capped(&file).await {
            Ok(bytes) => rules_text(bytes).map_err(str::to_owned),
            Err(error) => Err(error.to_string()),
        };
        let text = match text {
            Ok(text) => text,
            Err(reason) => {
                done(Outcome::Failed(format!("Cannot read the file. {reason}")));
                return;
            }
        };
        crate::service::request(
            move |proxy| async move { proxy.import_rules(&text).await },
            move |answer| {
                done(match answer {
                    Ok(count) => Outcome::Imported(count),
                    Err(error) => Outcome::Failed(format!(
                        "Cannot import the rules. {}",
                        error_text::describe(&error).sentence()
                    )),
                });
            },
        );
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

/// Write the exported `text` to `file`.
async fn write(file: gio::File, text: String, done: impl FnOnce(Outcome)) {
    let written = file
        .replace_contents_future(
            text.into_bytes(),
            None,
            false,
            gio::FileCreateFlags::REPLACE_DESTINATION,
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
        assert!(rules_text(vec![b'a'; MAX_IMPORT_BYTES]).is_ok());
        assert!(rules_text(vec![b'a'; MAX_IMPORT_BYTES + 1]).is_err());
    }
}
