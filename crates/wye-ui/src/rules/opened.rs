//! The rule list as a rule editor opened it (RUL-20, RUL-28). The list can
//! change under the sheet (another window, the CLI, a rules import): Save and
//! Delete Rule act only while the list holds the rule exactly as opened, and
//! for one that has a twin only while the whole list reads as opened. The Qt
//! twin of `wye-gtk`'s `rules/origin.rs`.

use wye_core::Rule;

use super::ops;

/// Where `rules` hold rule `index` of `opened`, the list as the editor opened
/// it, or `None` when it changed, is gone or cannot be told apart.
///
/// A rule that reads exactly like another, in `opened` or now, is found only
/// while all of `rules` read as opened: after any change a twin may sit where
/// it did, so the same position and content no longer prove it is the same
/// rule. Any other rule
/// is found where it sits now when it did not move; one that moved is
/// followed only when it was the one rule with its ID as the editor opened
/// ([`ops::position_of`]).
#[must_use]
pub fn followed(rules: &[Rule], opened: &[Rule], index: usize) -> Option<usize> {
    let rule = opened.get(index)?;
    let twinned = |list: &[Rule]| list.iter().filter(|other| *other == rule).count() > 1;
    if twinned(opened) || twinned(rules) {
        return (opened == rules).then_some(index);
    }
    ops::position_of(rules, rule, index)
        .filter(|&at| at == index || ops::sole(opened, rule).is_some())
}

/// RUL-20: `rules` with `rule` in place of the one rule `index` of `opened`
/// names, or at the bottom for a new rule (`None`). `None` when that rule
/// changed or is gone ([`followed`]): nothing may be saved then.
#[must_use]
pub fn replaced_in(
    rules: &[Rule],
    opened: Option<(&[Rule], usize)>,
    rule: Rule,
) -> Option<Vec<Rule>> {
    let rule_opened = match opened {
        Some((opened, index)) => {
            followed(rules, opened, index)?;
            Some((opened.get(index)?, index))
        }
        None => None,
    };
    ops::replaced(rules, rule_opened, rule)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A rule named `name` with the ID `id`, or none when it is empty.
    fn rule(id: &str, name: &str) -> Rule {
        let mut value = json!({"name": name});
        if !id.is_empty() {
            value["id"] = json!(id);
        }
        serde_json::from_value(value).expect("a rule")
    }

    #[test]
    fn rul_20_rul_28_a_twin_that_appears_after_opening_stops_the_editor() {
        let opened = [rule("", "A"), rule("b", "B")];
        let with_twin = [rule("", "A"), rule("", "A"), rule("b", "B")];
        assert_eq!(followed(&with_twin, &opened, 0), None);
        assert_eq!(
            replaced_in(&with_twin, Some((&opened, 0)), rule("", "A2")),
            None
        );
        assert_eq!(followed(&opened, &opened, 0), Some(0));
    }

    #[test]
    fn rul_20_a_moved_rule_is_followed_when_its_id_was_its_own() {
        let opened = [rule("a", "A")];
        assert_eq!(
            followed(&[rule("b", "B"), rule("a", "A")], &opened, 0),
            Some(1)
        );
        assert_eq!(
            followed(&[rule("b", "B"), rule("a", "A2")], &opened, 0),
            None
        );
    }

    #[test]
    fn rul_20_rul_28_a_twin_never_inherits_the_removed_rule_s_editor() {
        let twins = [rule("", "t"), rule("", "t")];
        assert_eq!(followed(&twins, &twins, 0), Some(0));
        assert_eq!(followed(&twins, &twins, 1), Some(1));
        assert_eq!(
            followed(&twins[1..], &twins, 0),
            None,
            "the first was removed: the survivor slid into its place"
        );
        assert_eq!(followed(&twins[1..], &twins, 1), None);
        let moved = [rule("", "x"), twins[0].clone(), twins[1].clone()];
        assert_eq!(followed(&moved, &twins, 0), None);
        assert!(replaced_in(&twins[1..], Some((&twins, 0)), rule("", "edited")).is_none());
    }

    #[test]
    fn rul_20_a_shared_id_is_not_followed_once_it_moved() {
        let opened = [rule("a", "A"), rule("a", "A2")];
        let now = [rule("b", "B"), rule("a", "A"), rule("a", "A2")];
        assert_eq!(followed(&now, &opened, 0), None);
    }

    #[test]
    fn rul_20_a_new_rule_goes_to_the_bottom() {
        let list = replaced_in(&[rule("a", "A")], None, rule("b", "B")).expect("a list");
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].name, "B");
    }
}
