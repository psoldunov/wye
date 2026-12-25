//! Corrections for values that parse but cannot apply. The loader only
//! reports them, so saving the file keeps what the user wrote; the pipeline
//! routes with the corrected copy.

use std::fmt;
use std::ops::RangeInclusive;

use super::{Advanced, Browsers, Config, ConfigWarning, ExpansionSettings, PickerKeys, ShownEntry};
use crate::expand::ExpansionCatalogue;
use crate::picker::{Hotkey, PickerKeymap};
use crate::rule::{Rule, is_valid_rule_id};
use crate::target::Target;

impl Config {
    /// Returns a copy with every value that cannot apply replaced, plus a
    /// warning for each replacement and for each rule that cannot work.
    /// `known_services` lists the catalogue's service IDs. List positions in
    /// the warnings index the lists of `self`; [`Config::parse`] turns them
    /// into file positions.
    #[must_use]
    pub fn sanitized(&self, known_services: &[&str]) -> (Self, Vec<ConfigWarning>) {
        let (config, mut warnings) =
            self.corrected(known_services, ExpansionCatalogue::shipped().short_links());
        check_rules(&self.rules, &mut warnings);
        (config, warnings)
    }

    /// [`Config::sanitized`] without the rule checks, which compile every
    /// rule; [`Pipeline::with_shipped_data`](crate::Pipeline::with_shipped_data)
    /// compiles them itself.
    /// Uses the given service IDs and catalogue's `shipped_short_links`.
    pub(crate) fn corrected(
        &self,
        known_services: &[&str],
        shipped_short_links: &[String],
    ) -> (Self, Vec<ConfigWarning>) {
        let mut warnings = Vec::new();
        let keymap = PickerKeymap::new(&self.picker.keys);
        let browsers = self.browsers.sanitized(&keymap, &mut warnings);
        warnings.extend(
            keymap
                .problems()
                .iter()
                .cloned()
                .map(ConfigWarning::UnreadablePickerKey),
        );
        check_held_modifiers(&self.picker.keys, &mut warnings);
        let apps = self
            .apps
            .iter()
            .filter(|(id, target)| {
                let known = known_services.contains(&id.as_str());
                if !known {
                    warnings.push(ConfigWarning::UnknownService((*id).clone()));
                }
                known && **target != Target::Default
            })
            .map(|(id, target)| (id.clone(), target.clone()))
            .collect();
        let advanced = Advanced {
            expansion: self
                .advanced
                .expansion
                .sanitized(shipped_short_links, &mut warnings),
            ..self.advanced.clone()
        };
        let config = Self {
            browsers,
            apps,
            advanced,
            ..self.clone()
        };
        (config, warnings)
    }
}

impl Browsers {
    /// Corrects the targets and hotkeys against the picker's `keymap`,
    /// pushing onto `warnings`; hotkeys are read as the picker reads them
    /// (KEY-11, KEY-12). Returns the corrected copy.
    fn sanitized(&self, keymap: &PickerKeymap, warnings: &mut Vec<ConfigWarning>) -> Self {
        let concrete_or_picker = |target: &Target, key: &'static str, warnings: &mut Vec<_>| {
            if *target == Target::Default {
                warnings.push(ConfigWarning::DefaultNotAllowed(key));
                Target::Picker
            } else {
                target.clone()
            }
        };
        let primary = concrete_or_picker(&self.primary, "browsers.primary", warnings);
        let alternative = concrete_or_picker(&self.alternative, "browsers.alternative", warnings);

        let mut seen_hotkeys: Vec<String> = Vec::new();
        let shown = self
            .shown
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                if !entry.target.is_concrete() {
                    warnings.push(ConfigWarning::ShownNotConcrete(i));
                    return None;
                }
                if self.shown.iter().take(i).any(|e| e.target == entry.target) {
                    warnings.push(ConfigWarning::DuplicateShownTarget(i));
                    return None;
                }
                let hotkey = entry.hotkey.as_ref().and_then(|key| {
                    let Some(read) = Hotkey::new(key) else {
                        warnings.push(ConfigWarning::InvalidHotkey(key.clone()));
                        return None;
                    };
                    if keymap.action_blocking_hotkey(key).is_some() {
                        warnings.push(ConfigWarning::HotkeyTakenByAction(key.clone()));
                        None
                    } else if seen_hotkeys.contains(&read.key) {
                        warnings.push(ConfigWarning::DuplicateHotkey(key.clone()));
                        None
                    } else {
                        seen_hotkeys.push(read.key);
                        Some(key.clone())
                    }
                });
                Some(ShownEntry {
                    target: entry.target.clone(),
                    hotkey,
                })
            })
            .collect();
        Self {
            primary,
            alternative,
            alternative_key: self.alternative_key,
            shown,
        }
    }
}

/// KEY-21: the three held-modifier actions need different modifier sets.
/// Reported only; the picker resolves a clash in the order listed here. An
/// action with no modifiers does not clash with another one that has none:
/// only equal, non-empty sets do.
fn check_held_modifiers(keys: &PickerKeys, warnings: &mut Vec<ConfigWarning>) {
    let held = [
        ("picker.keys.private-modifier", keys.private_modifier),
        ("picker.keys.background-modifier", keys.background_modifier),
        ("picker.keys.new-window-modifier", keys.new_window_modifier),
    ];
    for (i, &(first, a)) in held.iter().enumerate() {
        for &(second, b) in held.iter().skip(i + 1) {
            if a == b && !a.is_empty() {
                warnings.push(ConfigWarning::ModifierClash { first, second });
            }
        }
    }
}

/// A short-link domain as `typed`, normalised: lower case, without a scheme, a
/// path, a leading `www.` or a trailing dot (DLG-EXP-02). `None` when what is
/// left is not a domain name.
#[must_use]
pub fn normalise_short_link(typed: &str) -> Option<String> {
    let lowered = typed.trim().to_ascii_lowercase();
    let without_scheme = lowered
        .strip_prefix("https://")
        .or_else(|| lowered.strip_prefix("http://"))
        .unwrap_or(&lowered);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let domain = host
        .strip_prefix("www.")
        .unwrap_or(host)
        .trim_end_matches('.');
    let labels: Vec<&str> = domain.split('.').collect();
    (labels.len() >= 2 && labels.iter().all(|label| is_domain_label(label)))
        .then(|| domain.to_owned())
}

/// True when `label` is one dot-separated part of an ASCII domain name.
fn is_domain_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl ExpansionSettings {
    /// The distinct, normalised custom domains in configuration order.
    /// Domains in `shipped` already have a catalogue row (DLG-EXP-02).
    #[must_use]
    pub fn custom_domains(&self, shipped: &[String]) -> Vec<String> {
        let mut domains = Vec::new();
        for domain in self
            .custom_short_links
            .iter()
            .filter_map(|typed| normalise_short_link(typed))
        {
            if !shipped.contains(&domain) && !domains.contains(&domain) {
                domains.push(domain);
            }
        }
        domains
    }

    /// Returns corrected settings with clamped numbers and normalised
    /// domains, using `shipped` for precedence. Reports invalid values in
    /// `warnings` and keeps disabled domains off (DLG-EXP-02, DLG-EXP-03).
    fn sanitized(&self, shipped: &[String], warnings: &mut Vec<ConfigWarning>) -> Self {
        let timeout_ms = clamp_setting(
            "advanced.expansion.timeout-ms",
            self.timeout_ms,
            &Self::TIMEOUT_RANGE,
            warnings,
        );
        let max_redirects = clamp_setting(
            "advanced.expansion.max-redirects",
            self.max_redirects,
            &Self::REDIRECT_RANGE,
            warnings,
        );
        warnings.extend(
            self.custom_short_links
                .iter()
                .filter(|typed| normalise_short_link(typed).is_none())
                .map(|typed| ConfigWarning::InvalidShortLink(typed.clone())),
        );
        let custom_short_links = self.custom_domains(shipped);
        Self {
            custom_short_links,
            timeout_ms,
            max_redirects,
            ..self.clone()
        }
    }
}

fn clamp_setting<T: Copy + Ord + fmt::Display>(
    key: &'static str,
    value: T,
    range: &RangeInclusive<T>,
    warnings: &mut Vec<ConfigWarning>,
) -> T {
    let used = value.clamp(*range.start(), *range.end());
    if used != value {
        warnings.push(ConfigWarning::OutOfRange {
            key,
            value: value.to_string(),
            used: used.to_string(),
        });
    }
    used
}

/// Pushes onto `warnings` what is wrong with each of `rules`: it does not
/// compile (RUL-18), or its ID cannot name a script file or is used twice
/// (RUL-25).
fn check_rules(rules: &[Rule], warnings: &mut Vec<ConfigWarning>) {
    let mut ids: Vec<&str> = Vec::new();
    for (index, rule) in rules.iter().enumerate() {
        if let Err(errors) = rule.compile() {
            warnings.push(ConfigWarning::InvalidRule {
                index,
                name: rule.name.clone(),
                errors,
            });
        }
        if let Some(id) = rule.id.as_deref() {
            if !is_valid_rule_id(id) {
                warnings.push(ConfigWarning::InvalidRuleId(id.to_owned()));
            }
            if ids.contains(&id) {
                warnings.push(ConfigWarning::DuplicateRuleId(id.to_owned()));
            }
            ids.push(id);
        }
    }
}
