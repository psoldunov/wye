//! The app chooser, "Choose App" (DLG-APP-01 to DLG-APP-04): a modal sheet
//! with a search entry under its header bar (focused on open, and typing
//! anywhere in the sheet goes there) that filters by name, generic name,
//! desktop ID and keywords; the apps in sections **Recent Sources** (only
//! when choosing source apps), **Browsers** and **All Apps**, each row with
//! the app's icon, its name and a dimmed packaging badge ("Flatpak",
//! "Snap"). **Browse…** at the bottom picks an executable or a `.desktop`
//! file for an app without an installed desktop entry. A `.desktop` file
//! that is not among the installed apps is refused in a banner, since a
//! target holds only its desktop ID.
//!
//! Single choice (a target: "Other…" of every target menu, TGT-06, and
//! "Add App…" of the shown browsers sheet, SHOWN-05): a click chooses and
//! closes. Multiple choice (source apps): check boxes, and **Add** confirms.
//! Enter in the search entry chooses the first app.
//!
//! The rows and the targets come from the shared model
//! (`wye_ui_model::settings::chooser`); the apps from `GetApps(true)` through the
//! store (`SettingsStore::apps`), or the fixture's list in the self-test.
//!
//! KDE counterpart: crates/wye-ui/qml/components/WyeAppChooser.qml.
//!
//! API:
//! - [`AppChooser::open`]`(parent, store, choice, chosen)`: build and show
//!   it over `parent`'s window; `chosen(targets)` gets the targets in their
//!   configuration shape (`{"custom": "slack.desktop"}`), once.
//! - [`choose_other`]`(context, chosen)`: a single choice from a page's target
//!   menu.
//! - [`AppChooser::set_search`]: type into the search entry (self-test).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::Value;
use wye_api::apps::AppList;
use wye_api::targets::TargetInfo;
use wye_ui_model::settings::chooser::{self, Refusal, RowKind};

use crate::error_text;
use crate::settings::icon::ICONS;
use crate::settings::pages::Context;
use crate::settings::store::SettingsStore;
use crate::widgets::{empty_state, icon};

/// The sheet's size in logical pixels.
const SIZE: (i32, i32) = (440, 620);
/// App icons in the list.
const ICON_SIZE: i32 = 32;
/// DLG-APP-04: why a `.desktop` file from outside the app list is refused;
/// KDE says the same.
const NOT_INSTALLED: &str = "Wye cannot use this desktop file because it is not installed. Copy it to ~/.local/share/applications and choose it from the list, or browse to the program itself.";
/// DLG-APP-04: why a program file that cannot be executed is refused.
const NOT_EXECUTABLE: &str = "Wye cannot use this file because it is not a program the system can run. Make it executable and try again, or choose another file.";

/// How many apps the sheet chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// A target: a click chooses and closes.
    Single,
    /// Source apps: check boxes and **Add**; `recent` lists the apps that
    /// sent links this session first (DLG-APP-02).
    Multiple { recent: bool },
}

impl Choice {
    fn recent(self) -> bool {
        matches!(self, Self::Multiple { recent: true })
    }
}

type Chosen = dyn Fn(&[Value]);

/// What the sheet's stack shows.
mod view {
    pub const LOADING: &str = "loading";
    pub const LIST: &str = "list";
    pub const EMPTY: &str = "empty";
    pub const ERROR: &str = "error";
}

/// A section of the list (Recent Sources, Browsers, All Apps) and its rows,
/// by desktop ID.
struct Section {
    group: adw::PreferencesGroup,
    rows: Vec<(String, adw::ActionRow)>,
}

struct Inner {
    dialog: adw::Dialog,
    search: gtk::SearchEntry,
    stack: gtk::Stack,
    page: adw::PreferencesPage,
    error: adw::StatusPage,
    /// Why the file picked with Browse… was refused (DLG-APP-04).
    refused: adw::Banner,
    add: gtk::Button,
    /// Every section with its rows, built once per app list; a search only
    /// shows and hides them.
    sections: RefCell<Vec<Section>>,
    apps: RefCell<AppList>,
    /// Desktop IDs checked so far (multiple choice).
    selected: RefCell<Vec<String>>,
    choice: Choice,
    chosen: Box<Chosen>,
    /// Told which app a single choice picked, so its row has a name at once
    /// (TGT-06).
    store: SettingsStore,
}

/// An open app chooser. Clones share it.
#[derive(Clone)]
pub struct AppChooser {
    inner: Rc<Inner>,
}

impl std::fmt::Debug for AppChooser {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppChooser")
            .field("choice", &self.inner.choice)
            .finish_non_exhaustive()
    }
}

impl AppChooser {
    /// Build the sheet, show it over `parent`'s window and list the apps.
    pub fn open(
        parent: &impl IsA<gtk::Widget>,
        store: &SettingsStore,
        choice: Choice,
        chosen: impl Fn(&[Value]) + 'static,
    ) -> Self {
        let this = Self::build(store, choice, Box::new(chosen));
        this.inner.dialog.present(Some(parent));
        this.inner.dialog.set_focus(Some(&this.inner.search));
        let weak = Rc::downgrade(&this.inner);
        store.apps(move |result| {
            if let Some(inner) = weak.upgrade() {
                loaded(&inner, result);
            }
        });
        this
    }

    /// Type `text` into the search entry.
    pub fn set_search(&self, text: &str) {
        self.inner.search.set_text(text);
        refresh(&self.inner);
    }

    /// The sheet for `choice`, not yet shown; `chosen` gets the targets. The
    /// sheet keeps itself until it closes; its widgets hold it weakly.
    fn build(store: &SettingsStore, choice: Choice, chosen: Box<Chosen>) -> Self {
        let multiple = matches!(choice, Choice::Multiple { .. });
        let cancel = gtk::Button::with_label("Cancel");
        let add = gtk::Button::builder()
            .css_classes(["suggested-action"])
            .label("Add")
            .sensitive(false)
            .visible(multiple)
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&add);
        let (search, search_bar) = search_bar();
        let page = adw::PreferencesPage::new();
        let error = empty_state::empty_state("dialog-warning-symbolic", "Cannot List Apps", "");
        let stack = views(&page, &error);
        let (browse, bottom) = browse_bar();

        let toolbar = adw::ToolbarView::builder().content(&stack).build();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&search_bar);
        let refused = adw::Banner::builder().use_markup(false).build();
        toolbar.add_top_bar(&refused);
        toolbar.add_bottom_bar(&bottom);
        let dialog = adw::Dialog::builder()
            .title("Choose App")
            .child(&toolbar)
            .content_width(SIZE.0)
            .content_height(SIZE.1)
            .build();
        search.set_key_capture_widget(Some(&dialog));

        let inner = Rc::new(Inner {
            dialog,
            search,
            stack,
            page,
            error,
            refused,
            add,
            sections: RefCell::default(),
            apps: RefCell::default(),
            selected: RefCell::default(),
            choice,
            chosen,
            store: store.clone(),
        });
        connect(&inner, &cancel, &browse);
        let keep = RefCell::new(Some(Rc::clone(&inner)));
        inner.dialog.connect_closed(move |_| {
            keep.take();
        });
        Self { inner }
    }
}

/// TGT-06: "Other…" of a target menu: choose any app over the window of
/// `context`; `chosen` gets the store and the app's target.
pub fn choose_other(context: &Context, chosen: impl Fn(&SettingsStore, &Value) + 'static) {
    let Some(window) = context.window() else {
        return;
    };
    let store = context.store.downgrade();
    AppChooser::open(&window, &context.store, Choice::Single, move |targets| {
        if let (Some(store), Some(target)) = (store.upgrade(), targets.first()) {
            chosen(&store, target);
        }
    });
}

/// The search entry under the header bar, named for screen readers
/// (DLG-APP-01).
fn search_bar() -> (gtk::SearchEntry, gtk::Box) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search apps")
        .hexpand(true)
        .build();
    search.update_property(&[gtk::accessible::Property::Label("Search apps")]);
    let bar = gtk::Box::builder()
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();
    bar.append(&search);
    (search, bar)
}

/// What the sheet shows: loading, the list on `page`, no app found, or
/// `error`.
fn views(page: &adw::PreferencesPage, error: &adw::StatusPage) -> gtk::Stack {
    let stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();
    stack.add_named(&loading(), Some(view::LOADING));
    stack.add_named(page, Some(view::LIST));
    stack.add_named(
        &empty_state::empty_state(
            "edit-find-symbolic",
            "No Apps Found",
            "Try another search, or find the app with Browse…",
        ),
        Some(view::EMPTY),
    );
    stack.add_named(error, Some(view::ERROR));
    stack.set_visible_child_name(view::LOADING);
    stack
}

/// DLG-APP-04: **Browse…** in a bar at the bottom.
fn browse_bar() -> (gtk::Button, gtk::Box) {
    let browse = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("document-open-symbolic")
                .label("Browse…")
                .build(),
        )
        .tooltip_text("Choose a program or a .desktop file")
        .build();
    browse.update_property(&[gtk::accessible::Property::Label("Browse…")]);
    let bottom = gtk::Box::builder().build();
    bottom.add_css_class("toolbar");
    bottom.append(&browse);
    (browse, bottom)
}

/// Wire `cancel`, `browse`, **Add** and the search entry of `inner`. Enter
/// there takes the first app of a single choice (DLG-APP-03).
fn connect(inner: &Rc<Inner>, cancel: &gtk::Button, browse: &gtk::Button) {
    let weak = Rc::downgrade(inner);
    cancel.connect_clicked(glib::clone!(
        #[strong]
        weak,
        move |_| with(&weak, |inner| {
            inner.dialog.close();
        })
    ));
    inner.add.connect_clicked(glib::clone!(
        #[strong]
        weak,
        move |_| with(&weak, |inner| answer(inner, &checked(inner)))
    ));
    browse.connect_clicked(glib::clone!(
        #[strong]
        weak,
        move |_| with(&weak, browse_file)
    ));
    inner.search.connect_search_changed(glib::clone!(
        #[strong]
        weak,
        move |_| with(&weak, |inner| {
            inner.refused.set_revealed(false);
            refresh(inner);
        })
    ));
    inner.search.connect_activate(move |_| {
        with(&weak, |inner| {
            if inner.choice != Choice::Single {
                return;
            }
            let first = chooser::rows(&inner.apps.borrow(), &inner.search.text(), false, ICONS)
                .into_iter()
                .find(|row| row.kind == RowKind::App);
            if let Some(row) = first {
                choose(inner, &row.id);
            }
        });
    });
}

fn with(weak: &Weak<Inner>, act: impl FnOnce(&Rc<Inner>)) {
    if let Some(inner) = weak.upgrade() {
        act(&inner);
    }
}

/// The apps arrived (or could not be read). The error page's description is
/// markup, so the service's words are escaped.
fn loaded(inner: &Rc<Inner>, result: Result<AppList, wye_api::Error>) {
    match result {
        Ok(apps) => {
            inner.apps.replace(apps);
            build_sections(inner);
            refresh(inner);
        }
        Err(error) => {
            tracing::warn!(%error, "cannot list the installed apps");
            inner.error.set_description(Some(&glib::markup_escape_text(
                &error_text::describe(&error).sentence(),
            )));
            inner.stack.set_visible_child_name(view::ERROR);
        }
    }
}

/// Build every row of the app list, in its sections (DLG-APP-02): what
/// no search hides.
fn build_sections(inner: &Rc<Inner>) {
    let rows = chooser::rows(&inner.apps.borrow(), "", inner.choice.recent(), ICONS);
    let mut sections: Vec<Section> = Vec::new();
    for row in &rows {
        if row.kind == RowKind::Header || sections.is_empty() {
            let group = adw::PreferencesGroup::new();
            if row.kind == RowKind::Header {
                group.set_title(&row.label);
            }
            inner.page.add(&group);
            sections.push(Section {
                group,
                rows: Vec::new(),
            });
        }
        if row.kind == RowKind::App
            && let Some(section) = sections.last_mut()
        {
            let widget = app_row(inner, row);
            section.group.add(&widget);
            section.rows.push((row.id.clone(), widget));
        }
    }
    inner.sections.replace(sections);
}

/// Show the rows the current search finds (DLG-APP-01): the rows are
/// built once, so typing never builds the list again.
fn refresh(inner: &Rc<Inner>) {
    if inner.stack.visible_child_name().as_deref() == Some(view::ERROR) {
        return;
    }
    let found = chooser::rows(
        &inner.apps.borrow(),
        &inner.search.text(),
        inner.choice.recent(),
        ICONS,
    );
    let ids: HashSet<&str> = found
        .iter()
        .filter(|row| row.kind == RowKind::App)
        .map(|row| row.id.as_str())
        .collect();
    for section in inner.sections.borrow().iter() {
        let mut any = false;
        for (id, row) in &section.rows {
            let shown = ids.contains(id.as_str());
            row.set_visible(shown);
            any |= shown;
        }
        section.group.set_visible(any);
    }
    inner.stack.set_visible_child_name(if ids.is_empty() {
        view::EMPTY
    } else {
        view::LIST
    });
}

/// One app: its icon, name and packaging badge; a check box when several
/// are chosen. `add_prefix` puts each prefix before the ones already there, so
/// the icon is added first and the check box ends up ahead of it.
fn app_row(inner: &Rc<Inner>, row: &chooser::Row) -> adw::ActionRow {
    let action = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&row.label))
        .activatable(true)
        .build();
    let source = icon::or_fallback(&row.icon);
    action.add_prefix(&icon::image(source, ICON_SIZE));
    let weak = Rc::downgrade(inner);
    let id = row.id.clone();
    if inner.choice == Choice::Single {
        action.connect_activated(move |_| with(&weak, |inner| choose(inner, &id)));
    } else {
        let check = gtk::CheckButton::builder()
            .active(inner.selected.borrow().contains(&row.id))
            .valign(gtk::Align::Center)
            .build();
        check.update_property(&[gtk::accessible::Property::Label(&row.label)]);
        action.add_prefix(&check);
        action.set_activatable_widget(Some(&check));
        check.connect_toggled(move |check| {
            with(&weak, |inner| toggle(inner, &id, check.is_active()));
        });
    }
    if !row.packaging.is_empty() {
        let badge = gtk::Label::builder()
            .label(&row.packaging)
            .valign(gtk::Align::Center)
            .build();
        badge.add_css_class("wye-packaging-badge");
        action.add_suffix(&badge);
    }
    action
}

/// DLG-APP-03, single choice: the app with desktop ID `id` is the answer.
fn choose(inner: &Rc<Inner>, id: &str) {
    let picked = inner
        .apps
        .borrow()
        .apps
        .iter()
        .find(|app| app.id == id)
        .map(|app| (chooser::target_for(app), chooser::chosen_info(app)));
    if let Some((target, info)) = picked {
        // Before the answer: the row saves on it and must already resolve.
        inner.store.remember_chosen(info);
        answer(inner, &[target]);
    }
}

/// DLG-APP-03, multiple choice: a check box flipped.
fn toggle(inner: &Rc<Inner>, id: &str, checked: bool) {
    {
        let mut selected = inner.selected.borrow_mut();
        selected.retain(|existing| existing != id);
        if checked {
            selected.push(id.to_owned());
        }
    }
    inner.add.set_sensitive(!inner.selected.borrow().is_empty());
}

/// The targets of the apps checked in `inner`, in the order they were checked.
fn checked(inner: &Inner) -> Vec<Value> {
    let apps = inner.apps.borrow();
    inner
        .selected
        .borrow()
        .iter()
        .filter_map(|id| apps.apps.iter().find(|app| app.id == *id))
        .map(chooser::target_for)
        .collect()
}

/// DLG-APP-04: pick a program or a `.desktop` file for `inner`'s choice. A
/// dismissed file dialog changes nothing.
fn browse_file(inner: &Rc<Inner>) {
    let dialog = gtk::FileDialog::builder()
        .title("Choose an App")
        .modal(true)
        .build();
    let window = inner.dialog.root().and_downcast::<gtk::Window>();
    let weak = Rc::downgrade(inner);
    dialog.open(window.as_ref(), None::<&gio::Cancellable>, move |result| {
        let Ok(file) = result else {
            return;
        };
        let Some(path) = file.path() else {
            return;
        };
        with(&weak, |inner| take_file(inner, &path.to_string_lossy()));
    });
}

/// Choose the app at `path`, picked with Browse…, or say why it cannot be a
/// target (DLG-APP-04). Following links reads the disk, so that runs off the
/// main loop, which also draws the picker. A path that names nothing changes
/// nothing, and so does an answer for a sheet that is gone.
fn take_file(inner: &Rc<Inner>, path: &str) {
    let apps = inner.apps.borrow().clone();
    let path = path.to_owned();
    let source = inner.choice != Choice::Single;
    let weak = Rc::downgrade(inner);
    glib::spawn_future_local(async move {
        if let Ok(picked) = gio::spawn_blocking(move || browsed(&path, &apps, source)).await {
            with(&weak, |inner| take(inner, picked));
        } else {
            tracing::error!("Browse could not look the file up");
        }
    });
}

/// Choose what Browse… made of the file, `picked`, or show why it is refused
/// ([`browsed`]). In a multiple choice the apps checked in `inner` are chosen
/// with it (DLG-APP-03).
fn take(inner: &Rc<Inner>, picked: Browsed) {
    match picked {
        Some(Ok((target, info))) => {
            if inner.choice == Choice::Single {
                inner.store.remember_chosen(info);
            }
            let targets: Vec<Value> = checked(inner).into_iter().chain([target]).collect();
            answer(inner, &targets);
        }
        Some(Err(sentence)) => {
            inner.refused.set_title(sentence);
            inner.refused.set_revealed(true);
        }
        None => {}
    }
}

/// The target Browse… chose and how to show it, or why the file is refused;
/// `None` for a path that names nothing.
type Browsed = Option<Result<(Value, TargetInfo), &'static str>>;

/// What Browse… makes of `path` against the installed `apps`: the target and
/// how to show it, or why it is refused (a `.desktop` file that is not
/// installed, a file that cannot be run, DLG-APP-04). `source` is for source
/// apps, which name a program by its file name. `None` for a path that names
/// nothing.
fn browsed(path: &str, apps: &AppList, source: bool) -> Browsed {
    let picked = chooser::browse_info(path, apps, source)?;
    Some(
        picked
            .map(|info| (info.target.clone(), info))
            .map_err(|refusal| match refusal {
                Refusal::NotInstalled => NOT_INSTALLED,
                Refusal::NotExecutable => NOT_EXECUTABLE,
            }),
    )
}

/// Hand `targets` over and close.
fn answer(inner: &Rc<Inner>, targets: &[Value]) {
    if !targets.is_empty() {
        (inner.chosen)(targets);
    }
    inner.dialog.close();
}

/// The list while `GetApps` is on its way.
fn loading() -> gtk::Widget {
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    spinner.upcast()
}

#[cfg(test)]
mod tests {
    use wye_api::apps::{AppInfo, AppList};

    use super::{NOT_EXECUTABLE, NOT_INSTALLED, browsed};

    #[test]
    fn dlg_app_04_browse_refuses_a_desktop_file_that_is_not_installed() {
        let apps = AppList {
            apps: vec![AppInfo {
                id: "slack.desktop".to_owned(),
                desktop_file: Some("/usr/share/applications/slack.desktop".to_owned()),
                ..AppInfo::default()
            }],
            ..AppList::default()
        };
        assert_eq!(
            browsed("/home/a/Downloads/foo.desktop", &apps, false),
            Some(Err(NOT_INSTALLED))
        );
        assert_eq!(
            browsed("/home/a/Downloads/slack.desktop", &apps, false),
            Some(Err(NOT_INSTALLED))
        );
        assert!(matches!(
            browsed("/usr/share/applications/slack.desktop", &apps, false),
            Some(Ok(_))
        ));
        let program = std::env::current_exe()
            .expect("this test program")
            .to_string_lossy()
            .into_owned();
        assert!(matches!(browsed(&program, &apps, false), Some(Ok(_))));
        assert_eq!(
            browsed("/nonexistent/tool", &apps, false),
            Some(Err(NOT_EXECUTABLE))
        );
        assert_eq!(browsed("", &apps, false), None);
    }
}

/// Checks that need a display; `widgets::gtk_tests` runs them.
#[cfg(test)]
pub(crate) mod gtk_checks {
    use serde_json::json;

    use super::*;

    /// DLG-APP-03, DLG-APP-04: over a window of `app`, a program picked with
    /// Browse… is added beside the apps already checked.
    pub(crate) fn dlg_app_03_browse_keeps_the_checked_apps(app: &adw::Application) {
        let window = adw::ApplicationWindow::new(app);
        let store = SettingsStore::new();
        store
            .load_fixture(&json!({"apps": {"apps": [
                {"id": "slack.desktop", "name": "Slack"},
                {"id": "discord.desktop", "name": "Discord"}
            ]}}))
            .expect("a fixture");
        let added: Rc<RefCell<Vec<Value>>> = Rc::default();
        let targets = Rc::clone(&added);
        let choice = Choice::Multiple { recent: true };
        let chooser = AppChooser::open(&window, &store, choice, move |chosen| {
            targets.replace(chosen.to_vec());
        });
        let inner = &chooser.inner;
        toggle(inner, "slack.desktop", true);
        toggle(inner, "discord.desktop", true);
        let program = std::env::current_exe().expect("this test program");
        let apps = inner.apps.borrow().clone();
        take(inner, browsed(&program.to_string_lossy(), &apps, true));
        let checked: Vec<Value> = apps.apps.iter().map(chooser::target_for).collect();
        let added = added.borrow();
        assert_eq!(added.len(), 3, "{added:?}");
        assert_eq!(added[..2], checked[..]);
        window.destroy();
    }
}
