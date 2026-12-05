//! Which parts of an answer are still news: reads and actions run side by
//! side, so an earlier read can answer after a later one.

use super::sync::{Known, Update};

/// `update` without the parts read at revisions older than `shown`, so a
/// read from before **Clear History** cannot bring the links back
/// (DLG-HIS-01). Revisions only compare within one run of the service.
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
    use wye_api::history::History;

    use super::*;

    /// An update carrying only a history read at `history` and `config`.
    fn read(history: u64, config: u64) -> Update {
        Update {
            history: Some((History::default(), history, config)),
            targets: None,
        }
    }

    #[test]
    fn dlg_his_01_a_late_read_from_before_a_clear_is_dropped() {
        let shown = Known {
            history: 5,
            inventory: 1,
            config: 2,
        };
        assert!(newer(read(4, 2), shown).history.is_none());
        assert!(newer(read(5, 1), shown).history.is_none());
        assert!(newer(read(5, 2), shown).history.is_some());
        assert!(newer(read(6, 3), shown).history.is_some());
    }
}
