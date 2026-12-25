use super::*;
use crate::edits::fake::Fake;

/// A service at configuration `revision` and inventory revision 7.
fn at(revision: u64) -> Fake {
    let api = Fake::with(serde_json::json!({}), revision);
    api.state().inventory = 7;
    api
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime")
        .block_on(future)
}

#[test]
fn polling_reads_only_what_moved() {
    let api = at(3);
    let quiet = block_on(poll(
        &api,
        Known {
            config: 3,
            inventory: 7,
            inventory_config: 3,
        },
    ))
    .expect("poll");
    assert!(quiet.config.is_none() && quiet.inventory.is_none());
    assert_eq!(api.calls(), ["status"]);
    let all = block_on(poll(&api, Known::default())).expect("poll");
    assert_eq!(all.config.as_ref().map(|(_, r)| *r), Some(3));
    assert_eq!(all.inventory.as_ref().map(|i| i.revision), Some(7));
    assert_eq!(all.inventory.as_ref().map(|i| i.config_revision), Some(3));
}

#[test]
fn a_config_move_alone_reads_the_inventory_again() {
    // TGT-06, APP-10: the targets name the configuration's custom apps, which
    // the inventory revision does not count
    let api = at(4);
    let delta = block_on(poll(
        &api,
        Known {
            config: 3,
            inventory: 7,
            inventory_config: 3,
        },
    ))
    .expect("poll");
    assert_eq!(delta.config.as_ref().map(|(_, r)| *r), Some(4));
    let inventory = delta.inventory.expect("targets and services read");
    assert_eq!((inventory.revision, inventory.config_revision), (7, 4));
    assert_eq!(
        api.calls(),
        ["status", "get-config", "get-targets", "get-services"]
    );
}

#[test]
fn a_delta_knows_the_revisions_it_brought() {
    let delta = Delta {
        status: "{}".into(),
        config: Some(("{}".into(), 9)),
        inventory: None,
    };
    assert_eq!(
        delta.known(Known {
            config: 1,
            inventory: 4,
            inventory_config: 1,
        }),
        Known {
            config: 9,
            inventory: 4,
            inventory_config: 1,
        }
    );
    let with_inventory = Delta {
        status: "{}".into(),
        config: None,
        inventory: Some(Inventory {
            targets: "{}".into(),
            services: "{}".into(),
            revision: 5,
            config_revision: 9,
        }),
    };
    assert_eq!(
        with_inventory.known(Known::default()),
        Known {
            config: 0,
            inventory: 5,
            inventory_config: 9,
        }
    );
}

#[test]
fn actions_parse_from_their_names() {
    assert_eq!(Action::parse("rescan"), Some(Action::Rescan));
    assert_eq!(Action::parse("nope"), None);
}

#[test]
fn a_delta_applies_to_a_snapshot() {
    let delta = Delta {
        status: r#"{"config":{"writable":true}}"#.into(),
        config: Some((r#"{"general":{}}"#.into(), 2)),
        inventory: Some(Inventory {
            targets: r#"{"targets":[]}"#.into(),
            services: r#"{"services":[]}"#.into(),
            revision: 5,
            config_revision: 2,
        }),
    };
    let next = delta.apply(&Snapshot::default()).expect("applies");
    assert!(next.writable());
    assert_eq!((next.revision, next.inventory_revision), (2, 5));
}
