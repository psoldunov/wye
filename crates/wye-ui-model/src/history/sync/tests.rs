use std::sync::Mutex;

use super::*;

/// A service in memory: revisions, canned replies, calls recorded.
struct Fake {
    calls: Mutex<Vec<String>>,
    history_revision: u64,
    inventory_revision: u64,
    config_revision: u64,
    read_only: bool,
    /// Every read of the history fails.
    unreadable: bool,
}

impl Fake {
    /// A service at `history_revision` and `inventory_revision`, with
    /// `ConfigRevision` 9, that refuses nothing.
    fn at(history_revision: u64, inventory_revision: u64) -> Self {
        Self {
            calls: Mutex::default(),
            history_revision,
            inventory_revision,
            config_revision: 9,
            read_only: false,
            unreadable: false,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock").clone()
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("lock").push(call.into());
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the fake service answers at once; the trait's methods are async"
)]
impl Api for Fake {
    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.record(format!("update {patch} @{base}"));
        if self.read_only {
            return Err(Error::ReadOnly("home-manager".into()));
        }
        Ok(base + 1)
    }

    async fn history_revision(&self) -> Result<u64, Error> {
        Ok(self.history_revision)
    }

    async fn config_revision(&self) -> Result<u64, Error> {
        Ok(self.config_revision)
    }

    async fn inventory_revision(&self) -> Result<u64, Error> {
        Ok(self.inventory_revision)
    }

    /// One entry, unless the history is `unreadable`.
    async fn get_history(&self) -> Result<String, Error> {
        self.record("get-history");
        if self.unreadable {
            return Err(Error::failed("no answer"));
        }
        Ok(r#"{"enabled": true, "entries": [{"id": 4}]}"#.to_owned())
    }

    async fn get_targets(&self) -> Result<String, Error> {
        self.record("get-targets");
        Ok(r#"{"targets": []}"#.to_owned())
    }

    async fn clear_history(&self) -> Result<(), Error> {
        self.record("clear");
        Ok(())
    }

    async fn delete_history_entry(&self, id: u64) -> Result<(), Error> {
        self.record(format!("delete {id}"));
        Ok(())
    }

    async fn reopen_history_entry(&self, id: u64, how: &str) -> Result<(), Error> {
        self.record(format!("reopen {id} {how}"));
        Ok(())
    }

    async fn show_window(&self, window: &str, argument: &str) -> Result<(), Error> {
        self.record(format!("show {window} {argument}"));
        Ok(())
    }
}

/// DLG-HIS-01: the poll costs three property reads.
#[tokio::test]
async fn nothing_is_read_while_both_revisions_are_known() {
    let fake = Fake::at(3, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    assert_eq!(poll(&fake, known).await.expect("poll"), None);
    assert_eq!(fake.calls(), [] as [String; 0]);
}

#[tokio::test]
async fn a_new_history_revision_reads_the_history_only() {
    let fake = Fake::at(4, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    let update = poll(&fake, known).await.expect("poll").expect("update");
    assert_eq!(fake.calls(), ["get-history"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(next.history.entries.len(), 1);
    assert_eq!(next.known.history, 4);
    assert_eq!(next.known.inventory, 0);
}

/// DLG-HIS-04: switching history off moves `ConfigRevision` only, and the
/// window must turn to "History Is Off".
#[tokio::test]
async fn a_configuration_change_reads_the_history_again() {
    let fake = Fake::at(3, 2);
    let known = Known {
        history: 3,
        inventory: 2,
        config: 8,
    };
    let update = poll(&fake, known).await.expect("poll").expect("update");
    assert_eq!(fake.calls(), ["get-history"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(next.known.config, 9);
    assert_eq!(next.known.history, 3);
}

#[tokio::test]
async fn the_first_poll_reads_everything() {
    let fake = Fake::at(1, 1);
    let update = poll(&fake, Known::default())
        .await
        .expect("poll")
        .expect("update");
    assert_eq!(fake.calls(), ["get-history", "get-targets"]);
    let next = update.apply(&Snapshot::default());
    assert_eq!(
        next.known,
        Known {
            history: 1,
            inventory: 1,
            config: 9,
        }
    );
}

#[test]
fn an_update_keeps_what_it_does_not_name() {
    let base = Snapshot {
        history: History {
            enabled: true,
            entries: Vec::new(),
        },
        known: Known {
            history: 1,
            inventory: 5,
            config: 9,
        },
        ..Snapshot::default()
    };
    let update = Update {
        history: None,
        targets: Some((TargetInventory::default(), 6)),
    };
    let next = update.apply(&base);
    assert!(next.history.enabled);
    assert_eq!(next.known.inventory, 6);
    assert_eq!(next.known.history, 1);
}

/// DLG-HIS-01, DLG-HIS-03.
#[tokio::test]
async fn the_actions_call_the_service_and_reload() {
    let known = Known {
        history: 3,
        inventory: 2,
        config: 9,
    };
    for (action, first) in [
        (Action::Clear, "clear"),
        (Action::Delete(7), "delete 7"),
        (Action::Reopen(7, Reopen::Picker), "reopen 7 picker"),
        (
            Action::Reopen(7, Reopen::SameTarget),
            "reopen 7 same-target",
        ),
    ] {
        let fake = Fake::at(4, 2);
        let next = run(&fake, action, known).await.expect("run");
        assert_eq!(fake.calls(), [first], "{first}");
        assert_eq!(next, Some(known), "{first}");
        let update = poll(&fake, known).await.expect("poll");
        assert_eq!(fake.calls(), [first, "get-history"], "{first}");
        assert!(update.is_some());
    }
}

/// SET-06: a read that fails after a change went through is not the change's
/// failure.
#[tokio::test]
async fn a_change_succeeds_when_the_read_after_it_fails() {
    let mut fake = Fake::at(4, 2);
    fake.unreadable = true;
    let next = run(&fake, Action::Clear, Known::default())
        .await
        .expect("cleared")
        .expect("something to read");
    assert_eq!(fake.calls(), ["clear"]);
    assert!(poll(&fake, next).await.is_err());
}

/// DLG-HIS-04, ADV-09.
#[tokio::test]
async fn turning_history_on_patches_the_configuration_and_reads_everything() {
    let fake = Fake::at(1, 1);
    let known = Known {
        history: 1,
        inventory: 1,
        config: 9,
    };
    let next = run(&fake, Action::TurnOn, known)
        .await
        .expect("run")
        .expect("something to read");
    poll(&fake, next).await.expect("poll");
    assert_eq!(
        fake.calls(),
        [
            r#"update {"advanced":{"history":true}} @0"#,
            "get-history",
            "get-targets"
        ]
    );
}

#[tokio::test]
async fn a_read_only_configuration_refuses_turning_history_on() {
    let mut fake = Fake::at(1, 1);
    fake.read_only = true;
    let result = run(&fake, Action::TurnOn, Known::default()).await;
    assert!(matches!(result, Err(Error::ReadOnly(_))), "{result:?}");
}

/// DLG-HIS-03.
#[tokio::test]
async fn create_rule_opens_the_rule_editor_with_the_prefill() {
    let fake = Fake::at(1, 1);
    let prefill = r#"{"domain":"github.com","sourceApp":null}"#.to_owned();
    let next = run(
        &fake,
        Action::CreateRule {
            prefill: prefill.clone(),
        },
        Known::default(),
    )
    .await
    .expect("run");
    assert_eq!(next, None);
    assert_eq!(fake.calls(), [format!("show rule-editor {prefill}")]);
}
