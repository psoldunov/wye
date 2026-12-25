//! Deletions waiting for the service (RUL-06): Undo is offered only for one
//! the service saved, so its time starts then, and a refused delete never
//! offers to restore what someone else removed. wye-gtk offers its toast the
//! same way (`rules/mod.rs` there).

use std::collections::HashMap;

use wye_ui_model::rules::ops::Removed;

/// The rules taken out of the list by patches not yet answered.
#[derive(Debug, Default)]
pub struct Deletions {
    /// What the patch just built takes out, until its save has a number.
    built: Option<Removed>,
    /// What each numbered save takes out.
    sent: HashMap<i32, Removed>,
}

impl Deletions {
    /// A patch that takes `removed` out of the list was built.
    pub fn build(&mut self, removed: Removed) {
        self.built = Some(removed);
    }

    /// The patch just built went out as save `ticket`: 0 means it is in place
    /// already, a negative number that it never left. Returns what Undo can be
    /// offered for now.
    pub fn sent(&mut self, ticket: i32) -> Option<Removed> {
        let removed = self.built.take()?;
        if ticket > 0 {
            self.sent.insert(ticket, removed);
            return None;
        }
        (ticket == 0).then_some(removed)
    }

    /// Save `ticket` was answered; `ok` says the service took it. Returns what
    /// Undo can be offered for now.
    pub fn answered(&mut self, ticket: i32, ok: bool) -> Option<Removed> {
        self.sent.remove(&ticket).filter(|_| ok)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wye_ui_model::rules::ops;

    use super::*;

    /// What deleting the only rule of a list takes out.
    fn one() -> Removed {
        let rule = serde_json::from_value(json!({"name": "a", "id": "a"})).expect("a rule");
        ops::removed(&[rule], 0).1
    }

    #[test]
    fn rul_06_undo_is_offered_only_once_the_deletion_is_saved() {
        let mut deletions = Deletions::default();
        deletions.build(one());
        assert!(deletions.sent(7).is_none(), "still on its way");
        assert!(deletions.answered(8, true).is_none(), "another save");
        assert!(deletions.answered(7, true).is_some());
        assert!(deletions.answered(7, true).is_none(), "offered once");
    }

    #[test]
    fn rul_06_a_refused_deletion_offers_no_undo() {
        let mut deletions = Deletions::default();
        deletions.build(one());
        deletions.sent(3);
        assert!(deletions.answered(3, false).is_none());
        deletions.build(one());
        assert!(deletions.sent(-1).is_none(), "never sent");
        deletions.build(one());
        assert!(deletions.sent(0).is_some(), "a fixture saves at once");
    }
}
