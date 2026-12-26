//! Calls the Picker, Extras and Advanced pages make that only act on the
//! service (Preview Picker, Clear History, Show…), and what those pages read
//! from it: global shortcuts (ADV-05 to ADV-07), the expansion catalogue
//! (DLG-EXP), section defaults (KEY-04).

use gtk::glib;
use gtk::subclass::prelude::*;
use serde_json::Value;
use wye_api::Error;
use wye_ui_model::edits::Write;
use wye_ui_model::settings::patch;

use super::SettingsStore;
use crate::error_text::ErrorText;
use crate::service;

/// A change that goes around the window's edits, waited for by a quit from
/// [`SettingsStore::begin_change`] until it is dropped (SET-06).
#[derive(Debug)]
pub(crate) struct Changing(SettingsStore);

impl Changing {
    /// Ask the service for this change with `work`; `done` gets the answer,
    /// and the quit's wait ends once it ran.
    pub(crate) fn send<W, F, R>(
        self,
        work: W,
        done: impl FnOnce(&SettingsStore, Result<R, Error>) + 'static,
    ) where
        W: FnOnce(wye_api::proxy::Wye1Proxy<'static>) -> F + Send + 'static,
        F: std::future::Future<Output = Result<R, Error>> + Send + 'static,
        R: Send + 'static,
    {
        service::request(work, move |result| {
            done(&self.0, result);
            drop(self);
        });
    }
}

impl Drop for Changing {
    /// Take the change off the count a quit waits on.
    fn drop(&mut self) {
        let changing = &self.0.imp().changing;
        changing.set(changing.get().saturating_sub(1));
    }
}

/// What the pages call on the service.
impl SettingsStore {
    /// A call the user asked for that only acts on the service (Preview
    /// Picker, Clear History, Show…). Nothing happens while `offline`; a
    /// failure shows in the window's banner.
    pub fn call<W, F>(&self, work: W)
    where
        W: FnOnce(wye_api::proxy::Wye1Proxy<'static>) -> F + Send + 'static,
        F: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        if self.offline() {
            return;
        }
        service::request(
            work,
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| {
                    if let Err(error) = result {
                        store.fail(&error);
                    }
                }
            ),
        );
    }

    /// Take on a change that goes around the window's edits, one that has
    /// work to do before it can be sent (a rules import reads its file
    /// first). `None` once edits are frozen for a quit, whose drain may be
    /// over by then.
    #[must_use]
    pub(crate) fn begin_change(&self) -> Option<Changing> {
        let imp = self.imp();
        if imp.quitting.get() {
            return None;
        }
        imp.changing.set(imp.changing.get() + 1);
        Some(Changing(self.clone()))
    }

    /// Ask the service for a change that goes around the window's edits (a
    /// global shortcut, Clear History): a quit waits for it as for a save
    /// (SET-06), and none is taken once edits are frozen. `done` gets the
    /// answer.
    pub(crate) fn change<W, F, R>(
        &self,
        work: W,
        done: impl FnOnce(&Self, Result<R, Error>) + 'static,
    ) where
        W: FnOnce(wye_api::proxy::Wye1Proxy<'static>) -> F + Send + 'static,
        F: std::future::Future<Output = Result<R, Error>> + Send + 'static,
        R: Send + 'static,
    {
        if let Some(changing) = self.begin_change() {
            changing.send(work, done);
        }
    }

    /// `ClearHistory` (ADV-08), waited for by a quit; a failure shows in the
    /// window's banner. Nothing happens while `offline`.
    pub fn clear_history(&self) {
        if self.offline() {
            return;
        }
        self.change(
            |proxy| async move { proxy.clear_history().await },
            |store, result| {
                if let Err(error) = result {
                    store.write_failed(&error);
                }
            },
        );
    }

    /// Ask the service to show the frontend's window `window` with
    /// `argument` (`ShowWindow`: History, the script editor; ADV-04, ADV-09).
    pub fn show_window(&self, window: &'static str, argument: String) {
        self.call(move |proxy| async move { proxy.show_window(window, &argument).await });
    }

    /// Whether the script of `scope` exists (SCR-09): `done(false)` only when
    /// the service says it does not; nothing while `offline` or when the
    /// service cannot say.
    pub fn script_exists(&self, scope: &str, done: impl FnOnce(bool) + 'static) {
        if self.offline() {
            return;
        }
        let scope = scope.to_owned();
        service::request(
            move |proxy| async move { proxy.script_exists(&scope).await },
            move |result| match result {
                Ok(exists) => done(exists),
                Err(error) => tracing::debug!(%error, "cannot tell whether the script exists"),
            },
        );
    }

    /// The global shortcuts (ADV-05 to ADV-07, KEY-40): `GetShortcuts`, or
    /// the fixture's while `offline`; `None` when the service cannot say.
    /// `done` is dropped when a newer read overtakes this one.
    pub fn shortcuts(&self, done: impl FnOnce(Option<wye_api::shortcuts::Shortcuts>) + 'static) {
        if self.offline() {
            done(self.imp().fixture_shortcuts.borrow().clone());
            return;
        }
        let reads = &self.imp().shortcut_reads;
        let read = reads.get() + 1;
        reads.set(read);
        service::request(
            |proxy| async move {
                let text = proxy.get_shortcuts().await?;
                wye_api::json::decode::<wye_api::shortcuts::Shortcuts>("shortcuts", &text)
            },
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| {
                    if store.imp().shortcut_reads.get() != read {
                        return;
                    }
                    if let Err(error) = &result {
                        tracing::debug!(%error, "no global shortcuts to list");
                    }
                    done(result.ok());
                }
            ),
        );
    }

    /// Bind the global shortcut `action` to `binding` (an empty one clears
    /// it), then run `done` to read the shortcuts again. While `offline` the
    /// configuration's `shortcuts` table takes it. A session without a
    /// mechanism refuses it; the row then shows the command to bind by hand
    /// (KEY-41), so that refusal is not an error.
    pub fn set_shortcut(&self, action: &str, binding: &str, done: impl FnOnce() + 'static) {
        if self.offline() {
            let value = if binding.is_empty() {
                Value::Null
            } else {
                Value::from(binding)
            };
            self.set_value(&format!("shortcuts.{action}"), value);
            done();
            return;
        }
        let (action, binding) = (action.to_owned(), binding.to_owned());
        self.change(
            move |proxy| async move { proxy.set_shortcut(&action, &binding).await },
            move |store, result| {
                if let Err(error) = result
                    && !matches!(error, Error::Unavailable(_) | Error::NotImplemented(_))
                {
                    store.write_failed(&error);
                }
                done();
            },
        );
    }

    /// The URL expansion catalogue (DLG-EXP): `GetExpansionCatalogue`, or
    /// the fixture's while `offline`. A failure shows in the banner.
    pub fn expansion_catalogue(
        &self,
        done: impl FnOnce(wye_api::expansion::ExpansionCatalogue) + 'static,
    ) {
        if self.offline() {
            if let Some(wire) = self.imp().fixture_expansion.borrow().clone() {
                done(wire);
            }
            return;
        }
        service::request(
            |proxy| async move {
                let text = proxy.get_expansion_catalogue().await?;
                wye_api::json::decode::<wye_api::expansion::ExpansionCatalogue>(
                    "expansion catalogue",
                    &text,
                )
            },
            glib::clone!(
                #[weak(rename_to = store)]
                self,
                move |result| match result {
                    Ok(wire) => done(wire),
                    Err(error) => store.fail(&error),
                }
            ),
        );
    }

    /// Return the section at the dotted `path` (`picker.keys`) to its
    /// defaults (KEY-04): the service's (`GetDefaults`), or the built-in
    /// ones while `offline`. A quit waits for the defaults and for the save
    /// that follows them, which goes out although edits are frozen by then
    /// (SET-06).
    pub fn reset_section(&self, path: &str) {
        if self.offline() {
            let built = patch::local_defaults(path).and_then(|defaults| patch::set(path, defaults));
            self.save_built(built);
            return;
        }
        let path = path.to_owned();
        self.change(
            move |proxy| async move {
                let text = proxy.get_defaults(&path).await?;
                let defaults = wye_api::json::decode::<Value>("defaults", &text)?;
                patch::set(&path, defaults).map_err(|error| Error::failed(error.to_string()))
            },
            |store, result| match result {
                Ok(defaults) => store.send(Write::Config(defaults), None),
                Err(error) => store.write_failed(&error),
            },
        );
    }

    /// Show `message` in the window's banner: a change a page refused to
    /// build (an invalid binding, say).
    pub fn report(&self, message: &str) {
        self.set_error(ErrorText::plain(message.to_owned()));
    }
}
