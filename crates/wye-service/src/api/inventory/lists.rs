//! `GetApps`, `GetServices` and `GetExpansionCatalogue` payloads (DLG-APP,
//! APP-03, APP-05, DLG-EXP). Pure.

use wye_api::AppRef;
use wye_api::apps::{AppInfo, AppList};
use wye_api::expansion::{ExpansionCatalogue, ShortLink, Wrapper};
use wye_api::services::{ServiceInfo, ServiceList};
use wye_core::config::ExpansionSettings;
use wye_core::expand;
use wye_core::{Config, ServiceCatalogue, Target};
use wye_desktop::{Inventory, Locale};

use super::targets::{self, packaging, spec};

/// DLG-APP-01: installed apps (browsers only unless `all`), by name, and the
/// apps that recently sent links (DLG-APP-02).
pub(crate) fn apps(
    inventory: &Inventory,
    locale: &Locale,
    all: bool,
    recent_sources: Vec<String>,
) -> AppList {
    let mut apps: Vec<AppInfo> = inventory
        .apps()
        .filter(|app| !app.forwards_links)
        .filter(|app| all || app.handles_web)
        .map(|app| AppInfo {
            id: app.id().to_string(),
            name: app.display_name(locale),
            generic_name: app.entry.generic_name_in(locale),
            keywords: app.entry.keywords_in(locale),
            icon: app.entry.icon.clone(),
            packaging: Some(packaging(app.packaging)),
            is_browser: app.handles_web,
            desktop_file: app.entry.path.to_str().map(str::to_owned),
        })
        .collect();
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
    AppList {
        apps,
        recent_sources,
    }
}

/// APP-03, APP-05, APP-12: the catalogue with each service's installed own
/// apps (the catalogue's, then those named after the service) and its mapping
/// (`{"default": true}` when none is stored).
pub(crate) fn services(
    inventory: &Inventory,
    locale: &Locale,
    config: &Config,
    catalogue: &ServiceCatalogue,
) -> ServiceList {
    let services = catalogue
        .services()
        .iter()
        .map(|service| {
            let installed_apps: Vec<AppRef> = targets::service_apps(inventory, service)
                .into_iter()
                .map(|app| AppRef {
                    id: app.id().to_string(),
                    name: app.display_name(locale),
                    icon: app.entry.icon.clone(),
                })
                .collect();
            ServiceInfo {
                id: service.id.clone(),
                name: service.name.clone(),
                icon: installed_apps.first().and_then(|app| app.icon.clone()),
                installed_app: installed_apps.first().cloned(),
                installed_apps,
                target: spec(config.apps.get(&service.id).unwrap_or(&Target::Default)),
            }
        })
        .collect();
    ServiceList { services }
}

/// DLG-EXP-01, DLG-EXP-02: wrappers and short-link domains with their
/// switches; the user's own short-link domains come last.
pub(crate) fn expansion(
    catalogue: &expand::ExpansionCatalogue,
    settings: &ExpansionSettings,
) -> ExpansionCatalogue {
    let wrappers = catalogue
        .wrappers()
        .iter()
        .map(|wrapper| Wrapper {
            id: wrapper.id.clone(),
            name: wrapper.name.clone(),
            hosts: wrapper.hosts().to_vec(),
            enabled: settings.is_enabled(&wrapper.id),
        })
        .collect();
    let shipped = catalogue.short_links();
    let custom = settings.custom_domains(shipped);
    let short_links = shipped
        .iter()
        .map(|domain| (domain, true))
        .chain(custom.iter().map(|domain| (domain, false)))
        .map(|(domain, is_shipped)| ShortLink {
            domain: domain.clone(),
            enabled: settings.short_link_enabled(domain, shipped, &custom),
            shipped: Some(is_shipped),
        })
        .collect();
    ExpansionCatalogue {
        wrappers,
        short_links,
    }
}
