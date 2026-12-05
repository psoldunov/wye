//! Finding the rule an editor opened, when it saves or deletes (RUL-20,
//! RUL-28). The list can change under an open editor (another window, the
//! CLI, a rules import), so the position it had then says nothing by itself:
//! the rule is found again by what it held, then by its ID.

use wye_core::Rule;

/// The rule an editor opened: where it was and what it held. A rule written
/// by hand may have no ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub index: usize,
    pub rule: Rule,
}

/// Why the editor cannot go ahead unasked; its draft stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The rule with this ID holds something else now. Carries it as it is,
    /// so a second try goes ahead.
    Changed(Box<Origin>),
    /// It was removed, or has no ID and no longer reads as it did.
    Missing,
}

impl Refusal {
    /// What the editor tells the user.
    #[must_use]
    pub fn notice(&self) -> &'static str {
        match self {
            Self::Changed(_) => {
                "This rule changed elsewhere while it was open. Try again to go ahead anyway."
            }
            Self::Missing => {
                "This rule is no longer in the list. Save adds what is shown here as a new rule."
            }
        }
    }
}

/// Where the rule `origin` names is in `rules` now.
///
/// # Errors
///
/// [`Refusal`] when it changed, is gone, or cannot be told apart.
pub fn locate(rules: &[Rule], origin: &Origin) -> Result<usize, Refusal> {
    if rules.get(origin.index) == Some(&origin.rule) {
        return Ok(origin.index);
    }
    if let Some(at) = rules.iter().position(|rule| *rule == origin.rule) {
        return Ok(at);
    }
    let Some(id) = origin.rule.id.as_ref() else {
        return Err(Refusal::Missing);
    };
    let mut same = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.id.as_ref() == Some(id));
    match (same.next(), same.next()) {
        (Some((index, rule)), None) => Err(Refusal::Changed(Box::new(Origin {
            index,
            rule: rule.clone(),
        }))),
        _ => Err(Refusal::Missing),
    }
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

    /// The editor opened on `rule` at `index`.
    fn origin(index: usize, rule: Rule) -> Origin {
        Origin { index, rule }
    }

    #[test]
    fn rul_20_a_moved_rule_is_found_where_it_went() {
        let opened = origin(0, rule("a", "A"));
        assert_eq!(
            locate(&[rule("b", "B"), rule("a", "A")], &opened),
            Ok(1),
            "never the rule that took its place"
        );
    }

    #[test]
    fn rul_28_a_removed_rule_names_no_other() {
        let opened = origin(1, rule("b", "B"));
        assert_eq!(
            locate(&[rule("a", "A"), rule("c", "C")], &opened),
            Err(Refusal::Missing)
        );
    }

    #[test]
    fn rul_20_a_rule_changed_elsewhere_is_asked_about_once() {
        let opened = origin(0, rule("a", "A"));
        let rules = [rule("b", "B"), rule("a", "A2")];
        let Err(Refusal::Changed(now)) = locate(&rules, &opened) else {
            panic!("a change is not overwritten unasked");
        };
        assert_eq!(locate(&rules, &now), Ok(1));
    }

    #[test]
    fn rul_20_a_rule_without_an_id_is_matched_whole() {
        let opened = origin(0, rule("", "A"));
        assert_eq!(locate(&[rule("", "B"), rule("", "A")], &opened), Ok(1));
        assert_eq!(
            locate(&[rule("", "A edited")], &opened),
            Err(Refusal::Missing)
        );
    }

    #[test]
    fn rul_20_a_shared_id_identifies_nothing() {
        let opened = origin(0, rule("a", "A"));
        assert_eq!(
            locate(&[rule("a", "X"), rule("a", "Y")], &opened),
            Err(Refusal::Missing)
        );
    }
}
