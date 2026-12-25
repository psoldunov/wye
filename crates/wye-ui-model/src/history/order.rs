//! Which parts of an answer are still news: reads and actions run side by
//! side, so an earlier read can answer after a later one.

use super::sync::{Known, Update};

/// `update` without the parts read at revisions older than `shown`, so a
/// read from before **Clear History** or **Delete Entry** cannot bring the
/// links back (DLG-HIS-01, DLG-HIS-03). Revisions only compare within one
/// run of the service: whoever follows a new one forgets `shown` and drops
/// the updates asked of the old one.
#[must_use]
pub fn newer(update: Update, shown: Known) -> Update {
    Update {
        history: update
            .history
            .filter(|(_, history, config)| *history >= shown.history && *config >= shown.config),
        targets: update
            .targets
            .filter(|(_, inventory)| *inventory >= shown.inventory),
    }
}

#[cfg(test)]
mod tests {
    use wye_api::history::{History, HistoryEntry};
    use wye_api::json;
    use wye_api::targets::TargetInventory;

    use super::super::sync::Snapshot;
    use super::*;

    /// An update with the history `text`, read at `history` and `config`.
    fn read(text: &str, history: u64, config: u64) -> Update {
        let read: History = json::decode("history", text).expect("history");
        Update {
            history: Some((read, history, config)),
            targets: None,
        }
    }

    /// `snapshot` after `update` arrived, as the window takes it.
    fn arrived(update: Update, snapshot: &Snapshot) -> Snapshot {
        newer(update, snapshot.known).apply(snapshot)
    }

    #[test]
    fn dlg_his_01_a_late_read_from_before_a_clear_is_dropped() {
        let full = r#"{"enabled": true, "entries": [{"id": 4}]}"#;
        let empty = r#"{"enabled": true, "entries": []}"#;
        let cleared = arrived(read(empty, 5, 2), &Snapshot::default());
        let late = arrived(read(full, 4, 2), &cleared);
        assert!(late.history.entries.is_empty(), "the links stay gone");
        assert_eq!(late.known, cleared.known);
        let older_configuration = arrived(read(full, 5, 1), &cleared);
        assert_eq!(older_configuration.history.entries, [] as [HistoryEntry; 0]);
        let next = arrived(read(full, 6, 2), &cleared);
        assert_eq!(next.history.entries.len(), 1, "a newer read counts");
    }

    #[test]
    fn dlg_his_01_each_part_of_a_late_answer_is_judged_alone() {
        let shown = Known {
            history: 5,
            inventory: 3,
            config: 2,
        };
        let targets = |revision| Update {
            history: None,
            targets: Some((TargetInventory::default(), revision)),
        };
        assert!(newer(targets(2), shown).targets.is_none());
        assert!(newer(targets(3), shown).targets.is_some());
        let mixed = Update {
            targets: targets(4).targets,
            ..read(r#"{"enabled": true, "entries": []}"#, 4, 2)
        };
        let kept = newer(mixed, shown);
        assert!(kept.history.is_none());
        assert!(kept.targets.is_some());
    }
}
