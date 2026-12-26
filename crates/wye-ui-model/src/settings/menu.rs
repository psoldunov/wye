//! The target menu (TGT-01 to TGT-07): the popup every target popup row
//! opens, built from `GetTargets` as flat rows.
//!
//! Sections, in order (TGT-02), separated by a separator row:
//!
//! 1. "Default (<primary>)": Apps page and rule editor only.
//! 2. "Picker": every menu (TGT-07).
//! 3. The service's own desktop apps: Apps page, when installed (APP-05, APP-12).
//! 4. Every installed browser and every added app, alphabetically (TGT-05).
//! 5. "Private Browsing" and one "<Browser> (Private)" per browser.
//! 6. "Profiles: <Browser>" and its profiles, per browser.
//! 7. "Other…", which opens the app chooser (TGT-06).
//!
//! The current value has the checkmark (TGT-03). A current value whose app
//! is gone leads the menu as a missing item (APP-10).

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{Value, json};
use wye_api::services::ServiceInfo;
use wye_api::targets::{TargetInfo, TargetInventory, TargetKind};
use wye_core::target_menu::{OTHER_LABEL, PICKER_LABEL, PRIVATE_HEADER};

use super::snapshot::Snapshot;
use crate::icons::Icons;

/// Where the menu is shown, which decides its sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// Primary and alternative browser (BRW-01, BRW-02).
    Browsers,
    /// A web app mapping (APP-04).
    Apps,
    /// The rule editor's "Open in" (RUL-12).
    Rule,
}

impl Surface {
    /// The surface called `name`: `browsers`, `apps` or `rule`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "browsers" => Some(Self::Browsers),
            "apps" => Some(Self::Apps),
            "rule" => Some(Self::Rule),
            _ => None,
        }
    }

    const fn has_default(self) -> bool {
        matches!(self, Self::Apps | Self::Rule)
    }
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RowKind {
    /// A target to choose.
    Item,
    /// "Other…": open the app chooser.
    Other,
    /// A dimmed section header.
    Header,
    /// A separator line.
    Separator,
}

/// One row of the menu.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub kind: RowKind,
    pub label: String,
    /// What [`Icons::source`] made of it, empty for none.
    pub icon: String,
    /// The profile badge (`{"initial", "color"}` or `{"image"}`).
    pub badge: Option<Value>,
    /// The target in the configuration's shape; `null` for non-items.
    pub target: Value,
    pub checked: bool,
    /// The app is gone (APP-10): drawn with a warning icon.
    pub missing: bool,
}

impl Row {
    /// A row of `kind` reading `label`, with no icon and no target.
    #[must_use]
    pub fn plain(kind: RowKind, label: &str) -> Self {
        Self {
            kind,
            label: label.to_owned(),
            icon: String::new(),
            badge: None,
            target: Value::Null,
            checked: false,
            missing: false,
        }
    }

    fn item(label: &str, icon: String, target: Value, current: &Value) -> Self {
        Self {
            checked: target == *current,
            label: label.to_owned(),
            icon,
            target,
            ..Self::plain(RowKind::Item, label)
        }
    }

    fn of(info: &TargetInfo, label: &str, icon: String, current: &Value) -> Self {
        Self {
            badge: info
                .badge
                .as_ref()
                .and_then(|b| serde_json::to_value(b).ok()),
            missing: info.missing,
            ..Self::item(label, icon, info.target.clone(), current)
        }
    }
}

/// What to build the menu from.
#[derive(Debug, Clone, Copy)]
struct Request<'a> {
    surface: Surface,
    /// The current value; gets the checkmark (TGT-03).
    current: &'a Value,
    /// The service being mapped, on the Apps page (TGT-02 c).
    service: Option<&'a ServiceInfo>,
    /// Every service, to keep other services' own apps out of the browser
    /// section (TGT-05).
    services: &'a [ServiceInfo],
    /// The primary browser's name, for the Default item (TGT-02 a).
    primary_name: &'a str,
    /// Apps just picked in the app chooser (TGT-06). `describe` labels a
    /// current value the inventory does not know from these; menus list only
    /// what the service lists.
    chosen: &'a [TargetInfo],
    icons: Icons,
}

/// Run `build` on the request for `surface` with `current` checked, as
/// `snapshot` stands.
fn with_request<T>(
    snapshot: &Snapshot,
    surface: Surface,
    current: &Value,
    service_id: &str,
    icons: Icons,
    build: impl FnOnce(&TargetInventory, &Request<'_>) -> T,
) -> T {
    let services = &snapshot.services.services;
    let request = Request {
        surface,
        current,
        service: services.iter().find(|service| service.id == service_id),
        services,
        primary_name: &snapshot.primary_name(),
        chosen: &snapshot.chosen,
        icons,
    };
    build(&snapshot.targets, &request)
}

/// The menu's rows, top to bottom (TGT-02), with `current` checked.
/// `service_id` is the web service being mapped on the Apps page, else empty.
#[must_use]
pub fn rows(
    snapshot: &Snapshot,
    surface: Surface,
    current: &Value,
    service_id: &str,
    icons: Icons,
) -> Vec<Row> {
    with_request(snapshot, surface, current, service_id, icons, build)
}

/// The row the closed target popup shows for `current` (TGT-01); the
/// arguments are those of [`rows`]. A target nobody lists shows as missing
/// (APP-10).
#[must_use]
pub fn label(
    snapshot: &Snapshot,
    surface: Surface,
    current: &Value,
    service_id: &str,
    icons: Icons,
) -> Row {
    with_request(snapshot, surface, current, service_id, icons, describe)
}

/// The rows of every section `request` asks for, separated.
fn build(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Row> {
    let sections = [
        default_section(request),
        picker_section(request),
        own_app_section(inventory, request),
        missing_section(inventory, request),
        apps_section(inventory, request),
        private_section(inventory, request),
    ]
    .into_iter()
    .chain(profile_sections(inventory, request))
    .chain([other_section()])
    .filter(|section| !section.is_empty());
    let mut rows = Vec::new();
    for section in sections {
        if !rows.is_empty() {
            rows.push(Row::plain(RowKind::Separator, ""));
        }
        rows.extend(section);
    }
    rows
}

/// The row for the current value of `request` alone, from `inventory`. The
/// picker reads as it does in the menu, with its icon (TGT-03). An app just
/// picked is looked up in `request.chosen`: the service lists it only after the
/// save, and a rule being edited not until it is saved (TGT-01, TGT-06).
fn describe(inventory: &TargetInventory, request: &Request<'_>) -> Row {
    if *request.current == json!({"default": true}) {
        return default_row(request);
    }
    if *request.current == json!({"picker": true}) {
        return picker_section(request).remove(0);
    }
    if let Some(info) = inventory.find(request.current) {
        let icon = display_icon(inventory, info, request.icons);
        return Row::of(info, &info.name, icon, request.current);
    }
    if let Some(app) = request.service.and_then(|s| {
        s.own_apps()
            .iter()
            .find(|app| json!({"app": app.id}) == *request.current)
    }) {
        let icon = request.icons.source(app.icon.as_deref());
        return Row::item(&app.name, icon, request.current.clone(), request.current);
    }
    if let Some(info) = request
        .chosen
        .iter()
        .find(|info| info.target == *request.current)
    {
        return Row::of(
            info,
            &info.name,
            request.icons.source(info.icon.as_deref()),
            request.current,
        );
    }
    Row {
        missing: true,
        ..Row::item(
            &fallback_name(request.current),
            String::new(),
            request.current.clone(),
            request.current,
        )
    }
}

fn fallback_name(target: &Value) -> String {
    target
        .as_object()
        .and_then(|table| table.values().next())
        .map_or_else(
            || "Unknown".to_owned(),
            |value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            },
        )
}

fn default_row(request: &Request<'_>) -> Row {
    let label = format!("Default ({})", request.primary_name);
    Row::item(
        &label,
        "go-home".to_owned(),
        json!({"default": true}),
        request.current,
    )
}

fn default_section(request: &Request<'_>) -> Vec<Row> {
    if request.surface.has_default() {
        vec![default_row(request)]
    } else {
        Vec::new()
    }
}

fn picker_section(request: &Request<'_>) -> Vec<Row> {
    vec![Row::item(
        PICKER_LABEL,
        request.icons.picker.to_owned(),
        json!({"picker": true}),
        request.current,
    )]
}

/// The service's own installed apps in `inventory`'s menu for `request`
/// (APP-05, APP-12); empty anywhere but on the Apps page.
fn own_app_section(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Row> {
    if request.surface != Surface::Apps {
        return Vec::new();
    }
    let Some(service) = request.service else {
        return Vec::new();
    };
    service
        .own_apps()
        .iter()
        .map(|app| {
            let target = json!({"app": app.id});
            let known = inventory.find(&target);
            let icon = request.icons.source(
                app.icon
                    .as_deref()
                    .or_else(|| known.and_then(|k| k.icon.as_deref())),
            );
            Row::item(&app.name, icon, target, request.current)
        })
        .collect()
}

/// The desktop IDs of the apps the `services` own (APP-05, APP-12). They are
/// not browsers, so no browser menu or list offers them (TGT-05, SHOWN-02).
#[must_use]
pub(crate) fn foreign_app_ids(services: &[ServiceInfo]) -> BTreeSet<String> {
    services
        .iter()
        .flat_map(ServiceInfo::own_apps)
        .map(|app| app.id.clone())
        .collect()
}

pub(super) fn app_id(info: &TargetInfo) -> Option<&str> {
    info.target.get("app").and_then(Value::as_str)
}

/// The installed browsers, alphabetically (the order the picker uses when
/// the user chose none).
#[must_use]
pub(crate) fn browsers<'a>(
    inventory: &'a TargetInventory,
    foreign: &BTreeSet<String>,
) -> Vec<&'a TargetInfo> {
    let mut found: Vec<&TargetInfo> = inventory
        .targets
        .iter()
        .filter(|info| info.kind == TargetKind::App && !info.missing)
        .filter(|info| app_id(info).is_none_or(|id| !foreign.contains(id)))
        .collect();
    found.sort_by_key(|info| info.name.to_lowercase());
    found
}

/// The rows of the installed browsers and custom apps of `inventory`,
/// alphabetically, without the apps the services of `request` own (TGT-05).
fn apps_section(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Row> {
    let foreign = foreign_app_ids(request.services);
    let mut infos: Vec<&TargetInfo> = inventory
        .targets
        .iter()
        .filter(|info| matches!(info.kind, TargetKind::App | TargetKind::Custom) && !info.missing)
        .filter(|info| app_id(info).is_none_or(|id| !foreign.contains(id)))
        .collect();
    infos.sort_by_key(|info| info.name.to_lowercase());
    infos
        .into_iter()
        .map(|info| {
            Row::of(
                info,
                &info.name,
                request.icons.source(info.icon.as_deref()),
                request.current,
            )
        })
        .collect()
}

/// The browser a private or profile target belongs to.
fn browser_of<'a>(inventory: &'a TargetInventory, info: &TargetInfo) -> Option<&'a TargetInfo> {
    let id = info.browser.as_deref()?;
    inventory.find(&json!({"app": id}))
}

/// The icon of `info`, else its browser's for a private or profile target
/// (TGT-03); empty for none.
pub(super) fn display_icon(inventory: &TargetInventory, info: &TargetInfo, icons: Icons) -> String {
    let own = icons.source(info.icon.as_deref());
    if !own.is_empty() || !matches!(info.kind, TargetKind::Private | TargetKind::Profile) {
        return own;
    }
    browser_of(inventory, info)
        .map_or_else(String::new, |browser| icons.source(browser.icon.as_deref()))
}

fn private_section(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Row> {
    let mut infos: Vec<&TargetInfo> = inventory
        .targets
        .iter()
        .filter(|info| info.kind == TargetKind::Private && !info.missing)
        .collect();
    infos.sort_by_key(|info| info.name.to_lowercase());
    if infos.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![Row::plain(RowKind::Header, PRIVATE_HEADER)];
    rows.extend(infos.into_iter().map(|info| {
        Row::of(
            info,
            &info.name,
            display_icon(inventory, info, request.icons),
            request.current,
        )
    }));
    rows
}

/// "Profiles: <Browser>" and its profiles from `inventory`, one section per
/// browser, for the menu `request` asks for (TGT-02).
fn profile_sections(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Vec<Row>> {
    let browsers: BTreeSet<&str> = inventory
        .targets
        .iter()
        .filter(|info| info.kind == TargetKind::Profile && !info.missing)
        .filter_map(|info| info.browser.as_deref())
        .collect();
    let mut sections: Vec<(String, Vec<Row>)> = browsers
        .into_iter()
        .map(|browser| {
            let name = inventory
                .find(&json!({"app": browser}))
                .map_or_else(|| browser.to_owned(), |info| info.name.clone());
            let mut rows = vec![Row::plain(RowKind::Header, &format!("Profiles: {name}"))];
            rows.extend(
                inventory
                    .targets
                    .iter()
                    .filter(|info| info.kind == TargetKind::Profile && !info.missing)
                    .filter(|info| info.browser.as_deref() == Some(browser))
                    .map(|info| {
                        let label = info.short_name.as_deref().unwrap_or(&info.name);
                        Row::of(
                            info,
                            label,
                            display_icon(inventory, info, request.icons),
                            request.current,
                        )
                    }),
            );
            (name.to_lowercase(), rows)
        })
        .collect();
    sections.sort_by(|a, b| a.0.cmp(&b.0));
    sections.into_iter().map(|(_, rows)| rows).collect()
}

/// APP-10: the current value's app is gone; keep it visible and marked.
fn missing_section(inventory: &TargetInventory, request: &Request<'_>) -> Vec<Row> {
    inventory
        .targets
        .iter()
        .filter(|info| info.missing && info.target == *request.current)
        .map(|info| Row::of(info, &info.name, String::new(), request.current))
        .collect()
}

fn other_section() -> Vec<Row> {
    vec![Row::plain(RowKind::Other, OTHER_LABEL)]
}

#[cfg(test)]
mod tests;
