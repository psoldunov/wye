use wye_api::expansion::{ShortLink, Wrapper as WireWrapper};
use wye_core::Config;
use wye_core::merge_patch::apply_to_config;

use super::*;

/// An expansion catalogue reply from a service without provenance flags.
fn wire() -> ExpansionCatalogue {
    ExpansionCatalogue {
        wrappers: vec![WireWrapper {
            id: "google-search".to_owned(),
            name: "Google search results".to_owned(),
            hosts: vec!["google.com/url".to_owned()],
            enabled: true,
        }],
        short_links: ["bit.ly", "t.co", "mine.link"]
            .into_iter()
            .map(|domain| ShortLink {
                domain: domain.to_owned(),
                enabled: true,
                shipped: None,
            })
            .collect(),
    }
}

fn catalogue() -> Catalogue {
    Catalogue::from_wire(&wire(), &["mine.link".to_owned()])
}

fn settings_with(disabled: &[&str], custom: &[&str]) -> ExpansionSettings {
    ExpansionSettings {
        disabled: disabled.iter().map(|s| (*s).to_owned()).collect(),
        custom_short_links: custom.iter().map(|s| (*s).to_owned()).collect(),
        ..ExpansionSettings::default()
    }
}

fn applied(patch: &Value) -> ExpansionSettings {
    apply_to_config(&Config::default(), patch)
        .expect("a valid configuration")
        .advanced
        .expansion
}

#[test]
fn the_shipped_short_links_leave_out_the_users_own() {
    assert_eq!(catalogue().short_links, ["bit.ly", "t.co"]);
}

/// DLG-EXP-02: a legacy service echoes the custom list after its shipped
/// entries, including a duplicate when the same domain is in both lists.
#[test]
fn dlg_exp_02_legacy_wire_keeps_a_shipped_domain_with_a_custom_duplicate() {
    let mut wire = wire();
    wire.short_links.push(wire.short_links[0].clone());
    let config = settings_with(&["bit.ly"], &["mine.link", "bit.ly"]);
    let catalogue = Catalogue::from_wire(&wire, &config.custom_short_links);
    let links = rows(&catalogue, &config);
    let bitly: Vec<_> = links.iter().filter(|row| row.id == "bit.ly").collect();
    assert_eq!(bitly.len(), 1);
    assert!(!bitly[0].removable);
    assert!(!bitly[0].enabled);
}

#[test]
fn rows_list_wrappers_then_shipped_then_custom_domains() {
    // DLG-EXP-01, DLG-EXP-02
    let rows = rows(&catalogue(), &settings_with(&[], &["mine.link"]));
    let ids: Vec<_> = rows
        .iter()
        .map(|row| (row.kind, row.id.as_str(), row.removable))
        .collect();
    assert_eq!(
        ids,
        [
            (Kind::Wrapper, "google-search", false),
            (Kind::ShortLink, "bit.ly", false),
            (Kind::ShortLink, "t.co", false),
            (Kind::ShortLink, "mine.link", true),
        ]
    );
    assert_eq!(rows[0].detail, "google.com/url");
}

#[test]
fn everything_is_on_unless_listed_as_disabled() {
    let rows = rows(
        &catalogue(),
        &settings_with(&["t.co", "GOOGLE-SEARCH"], &[]),
    );
    let on: Vec<_> = rows
        .iter()
        .filter(|row| row.enabled)
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(on, ["bit.ly"]);
}

#[test]
fn dlg_exp_01_and_02_turning_a_service_off_and_on_edits_the_disabled_list() {
    let off = applied(&toggle_patch(
        &catalogue(),
        &settings_with(&[], &[]),
        "t.co",
        false,
    ));
    assert_eq!(off.disabled, ["t.co"]);
    let on = applied(&toggle_patch(&catalogue(), &off, "T.CO", true));
    assert_eq!(on.disabled, [] as [String; 0]);
}

#[test]
fn turning_off_twice_lists_it_once() {
    let once = settings_with(&["t.co"], &[]);
    assert_eq!(
        applied(&toggle_patch(&catalogue(), &once, "t.co", false)).disabled,
        ["t.co"]
    );
}

fn normal(typed: &str) -> Result<String, DomainError> {
    normalise_domain(typed, &catalogue(), &ExpansionSettings::default())
}

#[test]
fn a_domain_is_normalised() {
    // DLG-EXP-02
    assert_eq!(normal("  Example.LINK "), Ok("example.link".to_owned()));
    assert_eq!(
        normal("https://www.example.link/abc?x=1"),
        Ok("example.link".to_owned())
    );
}

#[test]
fn a_bad_domain_is_refused_with_a_reason() {
    assert_eq!(normal(" "), Err(DomainError::Empty));
    for bad in ["localhost", "a b.com", "-a.com", "a..com", "exa$mple.com"] {
        assert_eq!(
            normal(bad),
            Err(DomainError::Invalid(bad.to_owned())),
            "{bad}"
        );
    }
}

#[test]
fn a_domain_already_listed_is_refused() {
    let settings = settings_with(&[], &["mine.link"]);
    assert_eq!(
        normalise_domain("BIT.LY", &catalogue(), &settings),
        Err(DomainError::Listed("bit.ly".to_owned()))
    );
    assert_eq!(
        normalise_domain("mine.link", &catalogue(), &settings),
        Err(DomainError::Listed("mine.link".to_owned()))
    );
}

#[test]
fn adding_appends_the_domain() {
    let patch = add_patch(&catalogue(), &settings_with(&[], &["a.link"]), "b.link");
    assert_eq!(applied(&patch).custom_short_links, ["a.link", "b.link"]);
}

#[test]
fn dlg_exp_02_removing_forgets_the_domain_and_its_off_switch() {
    let settings = settings_with(&["mine.link", "t.co"], &["mine.link", "other.link"]);
    let next = applied(&remove_patch(&catalogue(), &settings, "mine.link"));
    assert_eq!(next.custom_short_links, ["other.link"]);
    assert_eq!(next.disabled, ["t.co"]);
}

/// DLG-EXP-02 and DLG-EXP-03: a shipped domain remains off and has no
/// removal button when an earlier configuration lists it as custom.
#[test]
fn dlg_exp_02_shipped_domains_keep_their_switch_after_custom_removal() {
    let settings = settings_with(
        &["www.bit.ly", "www.mine.link"],
        &["www.bit.ly", "bit.ly", "www.mine.link", "mine.link"],
    );
    let mut wire = wire();
    wire.short_links[0].shipped = Some(true);
    wire.short_links[2].shipped = Some(false);
    let catalogue = Catalogue::from_wire(&wire, &settings.custom_short_links);
    let links: Vec<_> = rows(&catalogue, &settings)
        .into_iter()
        .filter(|row| row.kind == Kind::ShortLink)
        .map(|row| (row.id, row.enabled, row.removable))
        .collect();
    assert_eq!(
        links,
        [
            ("bit.ly".to_owned(), false, false),
            ("t.co".to_owned(), true, false),
            ("mine.link".to_owned(), false, true),
        ],
    );
    let next = applied(&remove_patch(&catalogue, &settings, "mine.link"));
    assert_eq!(next.custom_short_links, ["www.bit.ly", "bit.ly"]);
    assert_eq!(next.disabled, ["www.bit.ly"]);
    assert!(!next.short_link_enabled("bit.ly", &catalogue.short_links, &[]));
    assert_eq!(
        applied(&toggle_patch(&catalogue, &next, "bit.ly", true)).disabled,
        [] as [String; 0]
    );
}

/// DLG-EXP-02: a custom domain and shipped domain keep separate switches.
#[test]
fn dlg_exp_02_a_double_www_domain_survives_add_toggle_and_remove() {
    let catalogue = catalogue();
    let settings = ExpansionSettings::default();
    let saved = normalise_domain(
        "https://www.www.bit.ly/path?token=sample#fragment",
        &catalogue,
        &settings,
    )
    .unwrap();
    let settings = applied(&add_patch(&catalogue, &settings, &saved));
    assert_eq!(settings.custom_short_links, ["www.www.bit.ly"]);
    let custom = rows(&catalogue, &settings)
        .into_iter()
        .find(|row| row.removable)
        .unwrap();
    assert_eq!(custom.id, "www.bit.ly");

    let disabled = applied(&toggle_patch(&catalogue, &settings, &custom.id, false));
    let settings = ExpansionSettings {
        disabled: disabled.disabled,
        ..settings
    };
    let entries = rows(&catalogue, &settings);
    assert!(entries.iter().any(|row| row.id == "bit.ly" && row.enabled));
    assert!(
        entries
            .iter()
            .any(|row| row.id == "www.bit.ly" && !row.enabled)
    );

    let disabled = applied(&toggle_patch(&catalogue, &settings, "bit.ly", true));
    assert_eq!(disabled.disabled, ["www.bit.ly"]);
    let removed = applied(&remove_patch(&catalogue, &settings, &custom.id));
    assert_eq!(removed.custom_short_links, [] as [String; 0]);
    assert_eq!(removed.disabled, [] as [String; 0]);
}

/// DLG-EXP-02: adding a row cannot steal a legacy alias from an existing switch.
#[test]
fn dlg_exp_02_adding_a_domain_preserves_existing_alias_switches() {
    let catalogue = catalogue();
    let settings = settings_with(&["www.bit.ly"], &[]);
    let saved = normalise_domain("www.www.bit.ly", &catalogue, &settings).unwrap();
    let next = applied(&add_patch(&catalogue, &settings, &saved));
    let entries = rows(&catalogue, &next);
    assert!(entries.iter().any(|row| row.id == "bit.ly" && !row.enabled));
    assert!(
        entries
            .iter()
            .any(|row| row.id == "www.bit.ly" && row.enabled)
    );
}
