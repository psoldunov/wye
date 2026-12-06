//! The rule an editor opened (RUL-20, RUL-28). The list can change under the
//! sheet (another window, the CLI, a rules import): Save and Delete Rule act
//! only while the list holds the rule exactly as opened
//! ([`ops::position_of`]); once it does not, Reload may show it as it is now.

use wye_core::Rule;

use super::ops;

/// The rule an editor opened: where it was and what it held. A rule written
/// by hand may have no ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    index: usize,
    rule: Rule,
    /// No other rule had its ID then, so the ID still names it once it moved
    /// or changed.
    sole_id: bool,
    /// How many rules read exactly like it then, itself included.
    copies: usize,
}

impl Origin {
    /// Rule `index` of `rules` as an editor opens it; `None` when there is
    /// none.
    #[must_use]
    pub fn of(rules: &[Rule], index: usize) -> Option<Self> {
        let rule = rules.get(index)?.clone();
        let sole_id = ops::sole(rules, &rule).is_some();
        let copies = copies(rules, &rule);
        Some(Self {
            index,
            rule,
            sole_id,
            copies,
        })
    }

    /// The rule and its position as opened, for [`ops::replaced`].
    #[must_use]
    pub fn opened(&self) -> (&Rule, usize) {
        (&self.rule, self.index)
    }

    /// The name of the rule as it was opened.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.rule.name
    }

    /// Where `rules` hold the rule, only while it reads as it did when
    /// opened ([`ops::position_of`]). A rule that shared its ID as the editor
    /// opened is not followed once it moved: what reads like it elsewhere may
    /// be its twin. Nor is one of several rules that read alike once there
    /// are fewer of them, since the one that went may be the one opened
    /// (RUL-20, RUL-28).
    #[must_use]
    pub fn position(&self, rules: &[Rule]) -> Option<usize> {
        ops::position_of(rules, &self.rule, self.index)
            .filter(|&at| at == self.index || self.sole_id)
            .filter(|_| copies(rules, &self.rule) >= self.copies)
    }

    /// Where Reload finds the rule as `rules` hold it now: the one rule with
    /// its ID, and only when it was the one rule with that ID as the editor
    /// opened too. An ID that was or became shared names no rule.
    #[must_use]
    pub fn reload_position(&self, rules: &[Rule]) -> Option<usize> {
        ops::sole(rules, &self.rule).filter(|_| self.sole_id)
    }
}

/// How many of `rules` read exactly like `rule`.
fn copies(rules: &[Rule], rule: &Rule) -> usize {
    rules.iter().filter(|other| *other == rule).count()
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

    /// The editor opened on rule `index` of `rules`.
    fn opened(rules: &[Rule], index: usize) -> Origin {
        Origin::of(rules, index).expect("a rule to open")
    }

    #[test]
    fn rul_20_a_moved_rule_is_found_where_it_went() {
        let origin = opened(&[rule("a", "A")], 0);
        assert_eq!(origin.position(&[rule("b", "B"), rule("a", "A")]), Some(1));
    }

    #[test]
    fn rul_20_a_rule_changed_elsewhere_is_only_reloaded() {
        let origin = opened(&[rule("a", "A")], 0);
        let now = [rule("b", "B"), rule("a", "A2")];
        assert_eq!(origin.position(&now), None, "never saved or deleted over");
        assert_eq!(origin.reload_position(&now), Some(1));
        assert_eq!(origin.reload_position(&[rule("b", "B")]), None);
    }

    #[test]
    fn rul_28_a_shared_id_names_no_rule() {
        let origin = opened(&[rule("a", "A"), rule("a", "B")], 0);
        let rest = [rule("a", "B")];
        assert_eq!(origin.position(&rest), None);
        assert_eq!(origin.reload_position(&rest), None, "shared when opened");
        let sole = opened(&[rule("a", "A")], 0);
        assert_eq!(
            sole.reload_position(&[rule("a", "X"), rule("a", "Y")]),
            None,
            "shared now"
        );
    }

    #[test]
    fn rul_20_rul_28_a_twin_left_behind_is_not_followed() {
        let origin = opened(&[rule("a", "A"), rule("a", "A")], 0);
        let now = [rule("c", "C"), rule("b", "A"), rule("a", "A")];
        assert_eq!(origin.position(&now), None, "the twin, not the one opened");
        assert_eq!(
            origin.position(&[rule("a", "A")]),
            None,
            "one of the two went, maybe the one opened"
        );
        assert_eq!(
            origin.position(&[rule("a", "A"), rule("c", "C"), rule("a", "A")]),
            Some(0)
        );
    }

    #[test]
    fn rul_20_a_rule_without_an_id_is_never_reloaded() {
        let origin = opened(&[rule("", "A")], 0);
        assert_eq!(origin.position(&[rule("", "A"), rule("", "B")]), Some(0));
        assert_eq!(origin.position(&[rule("", "B"), rule("", "A")]), None);
        assert_eq!(origin.reload_position(&[rule("", "A edited")]), None);
    }
}
