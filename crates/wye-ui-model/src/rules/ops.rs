//! Changes to the rule list, each a new list (RUL-02 to RUL-07, RUL-20,
//! RUL-28), and the merge patch that saves one: rules are an array, so the
//! patch carries the whole list (RFC 7386 replaces arrays).

use serde_json::{Value, json};
use wye_core::Rule;

/// Rules taken out, with their positions, for the undo toast (RUL-06).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    entries: Vec<Entry>,
}

/// One rule taken out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    at: usize,
    rule: Rule,
    /// How many rules that are the [`same`] as this one the list held up to
    /// this removal, itself included.
    copies: usize,
}

impl Removed {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many rules went, and the name of the one when it was one: QML
    /// words the toast ("Deleted “GitHub”", "Deleted 3 rules").
    #[must_use]
    pub fn summary(&self) -> (usize, &str) {
        match self.entries.as_slice() {
            [entry] => (1, entry.rule.name.as_str()),
            entries => (entries.len(), ""),
        }
    }

    /// Whether putting the removed rules back would change `rules`: not when
    /// the deletion was refused, or its undo is already there (RUL-06).
    #[must_use]
    pub fn restorable(&self, rules: &[Rule]) -> bool {
        self.entries
            .iter()
            .any(|entry| count(rules, &entry.rule) < entry.copies)
    }

    /// `rules` with the removed rules back where they were, as far as the
    /// list still allows. A rule the list still holds is not added again.
    #[must_use]
    pub fn restored(&self, rules: &[Rule]) -> Vec<Rule> {
        let mut restored = rules.to_vec();
        for entry in &self.entries {
            if count(&restored, &entry.rule) < entry.copies {
                let at = entry.at.min(restored.len());
                restored.insert(at, entry.rule.clone());
            }
        }
        restored
    }
}

/// Whether `rule` is the rule `known` names: the one with its ID, or, for a
/// rule without an ID, one with the same content.
fn same(known: &Rule, rule: &Rule) -> bool {
    match &known.id {
        Some(id) => rule.id.as_ref() == Some(id),
        None => rule == known,
    }
}

/// How many of `rules` are the [`same`] as `known`.
fn count(rules: &[Rule], known: &Rule) -> usize {
    rules.iter().filter(|rule| same(known, rule)).count()
}

/// RUL-20, RUL-28: where the rule an editor was opened on sits now, since
/// the list may have changed under the editor.
///
/// `opened` is the rule as it was when the editor opened and `hint` its
/// position then. A rule is found only while it reads exactly as opened: one
/// changed elsewhere is not it, whatever its ID, which another rule may share.
/// One still at `hint` is it. One that moved is followed only while it is the
/// one rule with its ID: otherwise an equal rule elsewhere may be the twin of
/// one that was edited, and saving or deleting would hit the wrong rule.
/// `None` when it changed, is gone or cannot be told apart.
#[must_use]
pub fn position_of(rules: &[Rule], opened: &Rule, hint: usize) -> Option<usize> {
    if rules.get(hint) == Some(opened) {
        return Some(hint);
    }
    sole(rules, opened).filter(|&index| rules.get(index) == Some(opened))
}

/// Where the only rule of `rules` with the ID of `known` is; `None` when
/// `known` has no ID, or none or several of `rules` have it.
pub(super) fn sole(rules: &[Rule], known: &Rule) -> Option<usize> {
    let id = known.id.as_ref()?;
    let mut with_id = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.id.as_ref() == Some(id));
    match (with_id.next(), with_id.next()) {
        (Some((index, _)), None) => Some(index),
        _ => None,
    }
}

/// RUL-20: `rules` with `rule` in place of the one the editor was `opened`
/// on (the rule and its position then). For a new rule (`None`) it replaces the
/// one with its ID, which a save that seemed to fail may have added, or goes to
/// the bottom. Returns `None` when the opened rule changed or is gone: nothing
/// may be saved then, or a change made elsewhere would be lost.
#[must_use]
pub fn replaced(rules: &[Rule], opened: Option<(&Rule, usize)>, rule: Rule) -> Option<Vec<Rule>> {
    let index = match opened {
        Some((opened, hint)) => Some(position_of(rules, opened, hint)?),
        None => sole(rules, &rule),
    };
    Some(saved(rules, index, rule))
}

/// The patch that saves `rules`.
///
/// # Errors
///
/// When a rule cannot be written as JSON; an empty list in its place would
/// delete every rule.
pub fn patch(rules: &[Rule]) -> Result<Value, serde_json::Error> {
    Ok(json!({ "rules": serde_json::to_value(rules)? }))
}

/// RUL-07: rule `index` turned on or off.
#[must_use]
pub fn toggled(rules: &[Rule], index: usize, enabled: bool) -> Vec<Rule> {
    rules
        .iter()
        .enumerate()
        .map(|(at, rule)| {
            if at == index {
                Rule {
                    enabled,
                    ..rule.clone()
                }
            } else {
                rule.clone()
            }
        })
        .collect()
}

/// RUL-04: rule `from` moved to position `to`.
#[must_use]
pub fn moved(rules: &[Rule], from: usize, to: usize) -> Vec<Rule> {
    let mut moved = rules.to_vec();
    if from < moved.len() && from != to {
        let rule = moved.remove(from);
        moved.insert(to.min(moved.len()), rule);
    }
    moved
}

/// RUL-06, RUL-28: rule `index` removed, and what undo needs.
#[must_use]
pub fn removed(rules: &[Rule], index: usize) -> (Vec<Rule>, Removed) {
    let entries = rules
        .get(index)
        .map(|rule| {
            vec![Entry {
                at: index,
                rule: rule.clone(),
                copies: count(rules, rule),
            }]
        })
        .unwrap_or_default();
    let rest = rules
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != index)
        .map(|(_, rule)| rule.clone())
        .collect();
    (rest, Removed { entries })
}

/// RUL-02 "Delete All Rules…": what undo needs after every one of `rules`
/// went.
#[must_use]
pub fn all_removed(rules: &[Rule]) -> Removed {
    Removed {
        entries: rules
            .iter()
            .enumerate()
            .map(|(at, rule)| Entry {
                at,
                rule: rule.clone(),
                copies: rules.get(..=at).map_or(0, |upto| count(upto, rule)),
            })
            .collect(),
    }
}

/// A copy of rule `index` right below it, named "<name> copy", without the
/// original's ID (and so without its script file).
#[must_use]
pub fn duplicated(rules: &[Rule], index: usize, id: &str) -> Vec<Rule> {
    let Some(original) = rules.get(index) else {
        return rules.to_vec();
    };
    let copy = Rule {
        id: Some(id.to_owned()),
        name: format!("{} copy", original.name),
        transform: false,
        ..original.clone()
    };
    let mut list = rules.to_vec();
    list.insert(index + 1, copy);
    list
}

/// RUL-20: `rule` saved at `index`, or added at the bottom for a new rule.
#[must_use]
pub fn saved(rules: &[Rule], index: Option<usize>, rule: Rule) -> Vec<Rule> {
    match index.filter(|index| *index < rules.len()) {
        Some(index) => rules
            .iter()
            .enumerate()
            .map(|(at, existing)| {
                if at == index {
                    rule.clone()
                } else {
                    existing.clone()
                }
            })
            .collect(),
        None => rules.iter().cloned().chain(std::iter::once(rule)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> Rule {
        serde_json::from_value(json!({"name": name, "id": name})).expect("a rule")
    }

    fn names(rules: &[Rule]) -> Vec<&str> {
        rules.iter().map(|rule| rule.name.as_str()).collect()
    }

    fn abc() -> Vec<Rule> {
        vec![rule("a"), rule("b"), rule("c")]
    }

    #[test]
    fn rul_04_moving_reorders() {
        assert_eq!(names(&moved(&abc(), 0, 2)), ["b", "c", "a"]);
        assert_eq!(names(&moved(&abc(), 2, 0)), ["c", "a", "b"]);
        assert_eq!(names(&moved(&abc(), 5, 0)), ["a", "b", "c"]);
    }

    #[test]
    fn rul_06_removal_can_be_undone() {
        let (rest, removed) = removed(&abc(), 1);
        assert_eq!(names(&rest), ["a", "c"]);
        assert_eq!(removed.summary(), (1, "b"));
        assert_eq!(names(&removed.restored(&rest)), ["a", "b", "c"]);
        let all = all_removed(&abc());
        assert_eq!(all.summary(), (3, ""));
        assert_eq!(names(&all.restored(&[])), ["a", "b", "c"]);
        assert!(super::removed(&abc(), 9).1.is_empty());
    }

    /// A rule without an ID, as a hand-written configuration may hold it:
    /// `name` is its name.
    fn legacy(name: &str) -> Rule {
        serde_json::from_value(json!({ "name": name })).expect("a rule")
    }

    #[test]
    fn rul_06_undo_never_duplicates_a_rule_that_is_still_there() {
        let (rest, gone) = removed(&abc(), 1);
        assert!(gone.restorable(&rest));
        // The deletion was refused: the list still holds the rule.
        assert!(!gone.restorable(&abc()));
        assert_eq!(gone.restored(&abc()), abc());
        // Two identical rules without an ID are still two rules.
        let twins = vec![legacy("t"), legacy("t")];
        let (rest, one) = removed(&twins, 0);
        assert_eq!(one.restored(&rest), twins);
        assert_eq!(all_removed(&twins).restored(&[]), twins);
    }

    #[test]
    fn rul_20_rul_28_the_edited_rule_is_found_again_in_a_changed_list() {
        let opened = rule("c");
        let edited = Rule {
            name: "C".to_owned(),
            ..opened.clone()
        };
        let shifted = [rule("b"), rule("c"), rule("d")];
        let list = replaced(&shifted, Some((&opened, 2)), edited.clone()).expect("still there");
        assert_eq!(names(&list), ["b", "C", "d"]);
        assert!(replaced(&[rule("a"), rule("d")], Some((&opened, 1)), edited).is_none());
        let elsewhere = Rule {
            enabled: false,
            ..opened.clone()
        };
        assert_eq!(
            position_of(&[elsewhere], &opened, 0),
            None,
            "a changed rule is never taken for it by its ID"
        );
        let twins = [opened.clone(), opened.clone()];
        assert_eq!(position_of(&twins, &opened, 1), Some(1));
        let hand_written = [legacy("x"), legacy("y")];
        assert_eq!(position_of(&hand_written, &legacy("y"), 1), Some(1));
        assert_eq!(position_of(&hand_written, &legacy("y"), 0), None);
        assert_eq!(position_of(&hand_written, &legacy("z"), 0), None);
    }

    #[test]
    fn rul_20_rul_28_an_edited_twin_is_not_resolved_to_the_other() {
        for twin in [legacy("a"), rule("a")] {
            let edited = Rule {
                enabled: !twin.enabled,
                ..twin.clone()
            };
            let now = [edited, rule("b"), twin.clone()];
            assert_eq!(position_of(&now, &twin, 0), None);
        }
    }

    #[test]
    fn rul_07_toggling_touches_one_rule() {
        let off = toggled(&abc(), 1, false);
        assert!(off[0].enabled && !off[1].enabled && off[2].enabled);
    }

    #[test]
    fn duplicates_sit_below_and_own_no_script() {
        let mut original = abc();
        original[0].transform = true;
        let list = duplicated(&original, 0, "rule-9");
        assert_eq!(names(&list), ["a", "a copy", "b", "c"]);
        assert_eq!(list[1].id.as_deref(), Some("rule-9"));
        assert!(!list[1].transform);
    }

    #[test]
    fn rul_20_saving_replaces_or_appends() {
        assert_eq!(names(&saved(&abc(), Some(1), rule("B"))), ["a", "B", "c"]);
        assert_eq!(names(&saved(&abc(), None, rule("d"))), ["a", "b", "c", "d"]);
        let patch = patch(&[rule("a")]).expect("a patch");
        assert_eq!(patch["rules"][0]["name"], "a");
    }
}
