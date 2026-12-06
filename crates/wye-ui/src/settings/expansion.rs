//! The URL expansion sheet (DLG-EXP-01 to DLG-EXP-05): the rows it lists
//! and every edit as a pure function.
//!
//! The service ships the wrappers and short-link domains
//! (`GetExpansionCatalogue`); the configuration holds only what differs:
//! `advanced.expansion.disabled` (wrapper IDs and domains turned off) and
//! `custom-short-links` (domains the user added). The rows come from both,
//! so a change shows without asking the service again.

use serde::Serialize;
use serde_json::{Value, json};
use wye_api::expansion::ExpansionCatalogue;
use wye_core::config::{ExpansionSettings, normalise_short_link};

/// The shipped part of the catalogue: what was there before the user added
/// domains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalogue {
    pub wrappers: Vec<Wrapper>,
    pub short_links: Vec<String>,
}

/// One redirect wrapper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapper {
    pub id: String,
    pub name: String,
    pub hosts: Vec<String>,
}

impl Catalogue {
    /// The shipped entries of `wire`. An older service omits provenance and
    /// appends the raw saved `custom` list after the shipped entries.
    #[must_use]
    pub fn from_wire(wire: &ExpansionCatalogue, custom: &[String]) -> Self {
        let custom_start = wire.short_links.len().saturating_sub(custom.len());
        let echoes_custom = wire.short_links[custom_start..]
            .iter()
            .map(|link| link.domain.as_str())
            .eq(custom.iter().map(String::as_str));
        Self {
            wrappers: wire
                .wrappers
                .iter()
                .map(|wrapper| Wrapper {
                    id: wrapper.id.clone(),
                    name: wrapper.name.clone(),
                    hosts: wrapper.hosts.clone(),
                })
                .collect(),
            short_links: wire
                .short_links
                .iter()
                .enumerate()
                .filter(|(index, link)| {
                    link.shipped.unwrap_or_else(|| {
                        if echoes_custom {
                            *index < custom_start
                        } else {
                            !custom
                                .iter()
                                .any(|domain| domain.eq_ignore_ascii_case(&link.domain))
                        }
                    })
                })
                .map(|(_, link)| link.domain.clone())
                .collect(),
        }
    }
}

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Wrapper,
    ShortLink,
}

/// One row of the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub kind: Kind,
    /// The wrapper ID or the domain: what `disabled` holds.
    pub id: String,
    pub label: String,
    /// The hosts a wrapper covers, dimmed under the label.
    pub detail: String,
    pub enabled: bool,
    /// A domain the user added (DLG-EXP-02).
    pub removable: bool,
}

/// The rows: wrappers (DLG-EXP-01), then short-link domains, shipped first
/// and the user's last (DLG-EXP-02).
#[must_use]
pub fn rows(catalogue: &Catalogue, settings: &ExpansionSettings) -> Vec<Row> {
    let wrappers = catalogue.wrappers.iter().map(|wrapper| Row {
        kind: Kind::Wrapper,
        id: wrapper.id.clone(),
        label: wrapper.name.clone(),
        detail: wrapper.hosts.join(", "),
        enabled: settings.is_enabled(&wrapper.id),
        removable: false,
    });
    let shipped = catalogue.short_links.iter().map(|domain| (domain, false));
    let custom = settings.custom_domains(&catalogue.short_links);
    let short_links = shipped
        .chain(custom.iter().map(|domain| (domain, true)))
        .map(|(domain, removable)| Row {
            kind: Kind::ShortLink,
            id: domain.clone(),
            label: domain.clone(),
            detail: String::new(),
            enabled: settings.short_link_enabled(domain, &catalogue.short_links, &custom),
            removable,
        });
    wrappers.chain(short_links).collect()
}

/// Returns a patch for `settings` setting the `id` switch to `enabled`.
/// The `catalogue` supplies shipped IDs when comparing legacy aliases.
#[must_use]
pub fn toggle_patch(
    catalogue: &Catalogue,
    settings: &ExpansionSettings,
    id: &str,
    enabled: bool,
) -> Value {
    let shipped = &catalogue.short_links;
    let custom = settings.custom_domains(shipped);
    let mut disabled: Vec<String> = settings
        .disabled
        .iter()
        .filter(|existing| {
            !ExpansionSettings::disabled_entry_matches(existing, id, shipped, &custom)
        })
        .cloned()
        .collect();
    if !enabled {
        disabled.push(id.to_ascii_lowercase());
    }
    json!({"advanced": {"expansion": {"disabled": disabled}}})
}

/// Why a domain cannot be added.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("Enter a domain such as example.link")]
    Empty,
    #[error("“{0}” is not a domain name")]
    Invalid(String),
    #[error("“{0}” is in the list already")]
    Listed(String),
}

/// Validates the domain `typed` into the sheet against `catalogue` and
/// `settings`, returning a spelling the loader will map to the same domain
/// (DLG-EXP-02). Keep the original spelling if another pass strips a label.
///
/// # Errors
///
/// [`DomainError`] when it is empty, not a domain name, or already listed.
pub fn normalise_domain(
    typed: &str,
    catalogue: &Catalogue,
    settings: &ExpansionSettings,
) -> Result<String, DomainError> {
    if typed.trim().is_empty() {
        return Err(DomainError::Empty);
    }
    let domain =
        normalise_short_link(typed).ok_or_else(|| DomainError::Invalid(typed.trim().to_owned()))?;
    let listed = catalogue.short_links.contains(&domain)
        || settings
            .custom_domains(&catalogue.short_links)
            .contains(&domain);
    if listed {
        return Err(DomainError::Listed(domain));
    }
    if normalise_short_link(&domain).as_deref() == Some(&domain) {
        Ok(domain)
    } else {
        Ok(typed.trim().to_owned())
    }
}

/// Returns a patch adding the validated `domain` spelling to `settings`
/// (DLG-EXP-02). If the new ID takes priority over an old alias, preserve the
/// existing switch using the canonical ID from `catalogue` or the custom list.
#[must_use]
pub fn add_patch(catalogue: &Catalogue, settings: &ExpansionSettings, domain: &str) -> Value {
    let shipped = &catalogue.short_links;
    let custom = settings.custom_domains(shipped);
    let new_id = normalise_short_link(domain);
    let disabled: Vec<_> = settings
        .disabled
        .iter()
        .map(|entry| {
            if new_id
                .as_ref()
                .is_some_and(|id| entry.eq_ignore_ascii_case(id))
                && let Some(alias) = normalise_short_link(entry)
                && (shipped.contains(&alias) || custom.contains(&alias))
            {
                alias
            } else {
                entry.clone()
            }
        })
        .collect();
    let mut custom = settings.custom_short_links.clone();
    custom.push(domain.to_owned());
    json!({"advanced": {"expansion": {"custom-short-links": custom, "disabled": disabled}}})
}

/// Returns a patch removing custom `domain` and its disabled spellings from
/// `settings`, preserving tokens that disable other `catalogue` rows (DLG-EXP-02).
#[must_use]
pub fn remove_patch(catalogue: &Catalogue, settings: &ExpansionSettings, domain: &str) -> Value {
    let shipped = &catalogue.short_links;
    let custom = settings.custom_domains(shipped);
    let remaining_domains: Vec<_> = settings
        .custom_short_links
        .iter()
        .filter(|entry| normalise_short_link(entry).as_deref() != Some(domain))
        .collect();
    let remaining_disabled: Vec<_> = settings
        .disabled
        .iter()
        .filter(|entry| !ExpansionSettings::disabled_entry_matches(entry, domain, shipped, &custom))
        .collect();
    json!({"advanced": {"expansion": {
        "custom-short-links": remaining_domains,
        "disabled": remaining_disabled,
    }}})
}

#[cfg(test)]
mod tests;
