use serde_json::json;

use super::fake::Fake;
use super::*;

/// A window that read `api`, by the rules `edits` follows.
async fn opened(api: &Fake, mut edits: Edits) -> Edits {
    let step = Step {
        call: edits.refresh(),
        ..Step::default()
    };
    let step = settle(api, &mut edits, step).await;
    assert!(matches!(step.read, Some(Ok(()))), "{:?}", step.read);
    api.calls();
    edits
}

/// Run every call `step` leads to; returns all steps as one.
async fn settle(api: &Fake, edits: &mut Edits, step: Step) -> Step {
    api.settle(step, |id, answer| edits.answered(id, answer))
        .await
}

/// A configuration edit of the general key `name`, which is no list.
fn general(name: &str) -> Write {
    Write::Config(json!({"general": {name: true}}))
}

/// The rules named `names`.
fn rules(names: &[&str]) -> Value {
    json!({"rules": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()})
}

/// The last page `edits` shows.
fn page(edits: &Edits) -> Option<&str> {
    edits.shown().status.ui_state.last_page.as_deref()
}

#[tokio::test]
async fn onb_03_a_list_built_on_a_refused_one_is_refused_without_a_call() {
    let api = Fake::with(rules(&["a"]), 3);
    let mut edits = opened(&api, Edits::first_run()).await;
    api.state().refuses = Some("refused");
    let (_, step) = edits.edit(Write::Config(rules(&["a", "refused"])));
    let (behind, _) = edits.edit(Write::Config(rules(&["a", "refused", "b"])));
    let step = settle(&api, &mut edits, step).await;
    assert_eq!(api.writes().len(), 1, "the second list never goes out");
    assert_eq!(step.ended.last(), Some(&(behind, false)));
    assert!(
        matches!(step.refused, Some(Error::ReadOnly(_))),
        "the reason is the first one's: {:?}",
        step.refused
    );
    assert_eq!(api.state().config, rules(&["a"]));
    assert_eq!(edits.shown().config, rules(&["a"]));
}

#[tokio::test]
async fn set_06_an_edit_shows_at_once_and_a_refusal_takes_it_back() {
    let api = Fake::with(json!({}), 3);
    let mut edits = opened(&api, Edits::default()).await;
    api.state().refuses = Some("tray");
    let (id, step) = edits.edit(general("tray"));
    assert!(step.changed);
    assert_eq!(edits.shown().config, json!({"general": {"tray": true}}));
    let call = step.call.expect("sent at once");
    let answer = call.run(&api).await;
    let step = edits.answered(id, answer);
    assert!(step.changed && step.refused.is_some());
    assert_eq!(step.ended, [(id, false)]);
    assert_eq!(edits.shown().config, json!({}), "before any read");
}

#[tokio::test]
async fn set_06_edits_go_out_one_at_a_time_and_the_read_follows_the_last() {
    let api = Fake::with(json!({}), 3);
    let mut edits = opened(&api, Edits::default()).await;
    let (_, step) = edits.edit(general("a"));
    assert!(edits.edit(general("b")).1.call.is_none(), "waits");
    assert!(edits.edit(general("c")).1.call.is_none());
    assert!(!edits.is_idle());
    let step = settle(&api, &mut edits, step).await;
    assert!(edits.is_idle());
    assert!(step.ended.iter().all(|(_, saved)| *saved));
    assert_eq!(
        api.calls(),
        [
            r#"update {"general":{"a":true}} @0"#,
            r#"update {"general":{"b":true}} @0"#,
            r#"update {"general":{"c":true}} @0"#,
            "status",
            "get-config",
            "get-targets",
            "get-services",
        ]
    );
}

#[tokio::test]
async fn set_06_a_refusal_in_settings_drops_the_configuration_edits_behind_it() {
    let api = Fake::with(json!({}), 3);
    let mut edits = opened(&api, Edits::default()).await;
    api.state().refuses = Some("first");
    let (first, step) = edits.edit(general("first"));
    let (page_edit, _) = edits.edit(Write::UiState(json!({"lastPage": "rules"})));
    let (dropped, _) = edits.edit(general("second"));
    let step = settle(&api, &mut edits, step).await;
    assert_eq!(
        step.ended,
        [(first, false), (dropped, false), (page_edit, true)]
    );
    assert_eq!(api.state().config, json!({}));
    assert_eq!(page(&edits), Some("rules"));
}

#[tokio::test]
async fn set_06_a_first_run_edit_without_a_list_outlives_a_refusal() {
    let api = Fake::with(json!({}), 3);
    let mut edits = opened(&api, Edits::first_run()).await;
    api.state().refuses = Some("first");
    let (_, step) = edits.edit(general("first"));
    let (second, _) = edits.edit(general("second"));
    let step = settle(&api, &mut edits, step).await;
    assert_eq!(step.ended.last(), Some(&(second, true)));
    assert_eq!(edits.shown().config, json!({"general": {"second": true}}));
}

#[tokio::test]
async fn set_06_only_a_list_is_written_on_the_revision_read() {
    let api = Fake::with(json!({}), 3);
    let mut edits = opened(&api, Edits::default()).await;
    let (_, step) = edits.edit(general("a"));
    let step = settle(&api, &mut edits, step).await;
    assert!(step.refused.is_none());
    let (_, step) = edits.edit(Write::Config(json!({"rules": []})));
    let step = settle(&api, &mut edits, step).await;
    assert!(step.refused.is_none());
    assert_eq!(
        api.writes(),
        [
            r#"update {"general":{"a":true}} @0"#,
            r#"update {"rules":[]} @4"#
        ]
    );
}

/// What becomes of `patch`, built while the service held `built_from`, once
/// someone else wrote `external`: whether it was saved, and what the service
/// holds.
async fn raced(built_from: Value, external: &Value, patch: Value) -> (bool, Value) {
    let api = Fake::with(built_from, 3);
    let mut edits = opened(&api, Edits::default()).await;
    api.external(external);
    let (_, step) = edits.edit(Write::Config(patch));
    let step = settle(&api, &mut edits, step).await;
    let saved = match step.refused {
        None => true,
        Some(Error::Conflict(reason)) if reason == CHANGED_ELSEWHERE => false,
        Some(error) => panic!("refused for another reason: {error:?}"),
    };
    let held = api.state().config.clone();
    assert_eq!(edits.shown().config, held, "read again either way");
    (saved, held)
}

#[tokio::test]
async fn set_06_a_list_is_sent_again_only_while_nobody_else_changed_it() {
    let tray = json!({"general": {"tray": false}});
    let (saved, held) = raced(rules(&["a"]), &tray, rules(&["b"])).await;
    assert!(saved, "another key changed");
    assert_eq!(
        held,
        json!({"general": {"tray": false}, "rules": [{"name": "b"}]})
    );
    let (saved, _) = raced(json!({}), &tray, rules(&["new"])).await;
    assert!(saved, "there never was a list");
    let by_hand = rules(&["a", "by hand"]);
    let (saved, held) = raced(rules(&["a"]), &by_hand, rules(&["b"])).await;
    assert!(!saved, "the list changed");
    assert_eq!(held, by_hand);
    let (saved, held) = raced(json!({}), &by_hand, rules(&["new"])).await;
    assert!(!saved, "a list was added");
    assert_eq!(held, by_hand);
}

#[tokio::test]
async fn set_06_a_list_is_checked_against_another_service_too() {
    let api = Fake::with(rules(&["a"]), 3);
    let mut edits = opened(&api, Edits::default()).await;
    let restarted = Fake::with(rules(&["a", "by hand"]), 900);
    let (_, step) = edits.edit(Write::Config(rules(&["b"])));
    assert!(edits.refresh().is_none(), "the write is on its way");
    let step = settle(&restarted, &mut edits, step).await;
    assert!(step.refused.is_some());
    assert_eq!(edits.shown().config, rules(&["a", "by hand"]));
}

#[tokio::test]
async fn rul_25_a_list_behind_one_the_service_rewrote_is_refused() {
    let api = Fake::with(rules(&["a"]), 3);
    let mut edits = opened(&api, Edits::default()).await;
    api.state().names_rules = true;
    let (_, step) = edits.edit(Write::Config(rules(&["a", "b"])));
    let (behind, _) = edits.edit(Write::Config(rules(&["b", "a"])));
    let step = settle(&api, &mut edits, step).await;
    assert_eq!(step.ended.last(), Some(&(behind, false)));
    assert_eq!(edits.shown().config, api.state().config);
}

#[tokio::test]
async fn set_06_an_overtaken_read_is_ignored() {
    let api = Fake::with(json!({"at": 1}), 1);
    let mut edits = Edits::default();
    let old = edits.poll().expect("a read");
    let old = (old.id, old.run(&api).await);
    api.external(&json!({"at": 2}));
    let new = edits.poll().expect("a newer read");
    let step = edits.answered(new.id, new.run(&api).await);
    assert!(step.changed && matches!(step.read, Some(Ok(()))));
    let step = edits.answered(old.0, old.1);
    assert!(!step.changed && step.read.is_none());
    assert_eq!(edits.shown().config, json!({"at": 2}));

    let early = edits.poll().expect("a read");
    let early = (early.id, early.run(&api).await);
    let (id, _) = edits.edit(general("tray"));
    assert!(edits.poll().is_none(), "not during a write");
    let step = edits.answered(early.0, early.1);
    assert!(step.read.is_none(), "it does not have the edit");
    let step = edits.answered(id, Ok(None));
    assert!(edits.answered(id, Ok(None)).ended.is_empty(), "once");
    assert!(step.call.is_some(), "read after the write");
}

#[tokio::test]
async fn set_06_a_poll_that_finds_nothing_new_changes_nothing() {
    let api = Fake::with(json!({}), 1);
    let mut edits = opened(&api, Edits::default()).await;
    let call = edits.poll().expect("a read");
    let step = edits.answered(call.id, call.run(&api).await);
    assert!(!step.changed && matches!(step.read, Some(Ok(()))));
    assert_eq!(api.calls(), ["status"]);
    let call = edits.poll().expect("a read");
    let step = edits.answered(call.id, Err(Error::failed("gone")));
    assert!(matches!(step.read, Some(Err(_))));
    assert!(step.call.is_none(), "a failed read is not repeated");
}

#[tokio::test(start_paused = true)]
async fn set_06_a_write_nobody_answers_is_refused_in_time() {
    let api = Fake::with(json!({}), 1);
    let mut edits = opened(&api, Edits::first_run()).await;
    api.state().stalls = Some("stalled");
    let (_, step) = edits.edit(general("stalled"));
    let (behind, _) = edits.edit(general("behind"));
    let started = tokio::time::Instant::now();
    let step = settle(&api, &mut edits, step).await;
    assert_eq!(started.elapsed(), WRITE_LIMIT);
    assert!(matches!(step.refused, Some(Error::Failed(_))));
    assert_eq!(step.ended.last(), Some(&(behind, true)));
}

#[tokio::test]
async fn set_08_the_last_page_survives_a_refused_save_and_a_read() {
    let api = Fake::with(json!({}), 1);
    let mut edits = opened(&api, Edits::default()).await;
    api.state().refuses = Some("tray");
    let (tray, step) = edits.edit(general("tray"));
    let _ = edits.edit(Write::UiState(json!({"lastPage": "browsers"})));
    let _ = edits.edit(Write::UiState(json!({"lastPage": "rules"})));
    let answer = step.call.expect("sent").run(&api).await;
    let step = edits.answered(tray, answer);
    assert_eq!(page(&edits), Some("rules"), "still on its way");
    let _ = settle(&api, &mut edits, step).await;
    assert_eq!(page(&edits), Some("rules"));
    assert_eq!(api.state().ui, json!({"lastPage": "rules"}));
}

#[tokio::test]
async fn def_02_the_default_browser_shows_only_once_wye_is_it() {
    let api = Fake::with(json!({}), 1);
    let mut edits = opened(&api, Edits::first_run()).await;
    let is_default = |edits: &Edits| edits.shown().status.default_browser.is_default;
    let (id, step) = edits.edit(Write::MakeDefault);
    assert!(!step.changed && !is_default(&edits));
    let answer = step.call.expect("sent").run(&api).await;
    let step = edits.answered(id, answer);
    assert!(step.changed && is_default(&edits));
    let (id, _) = edits.edit(Write::KeepDefault);
    let _ = edits.answered(id, Ok(None));
    assert!(edits.shown().status.default_browser.kept_current);
}

#[tokio::test]
async fn a_fixture_takes_edits_at_once_and_ends_every_call() {
    let api = Fake::with(json!({"from": "service"}), 1);
    let mut edits = Edits::default();
    let read = edits.poll().expect("a read");
    let fixture = json!({"config": {"from": "fixture"}}).to_string();
    edits.load_fixture(&Fixture::parse(&fixture).expect("fixture"));
    let step = edits.answered(read.id, read.run(&api).await);
    assert!(!step.changed && step.read.is_none());
    assert!(edits.poll().is_none() && edits.refresh().is_none());
    let (id, step) = edits.edit(general("tray"));
    assert_eq!(step.ended, [(id, true)]);
    assert!(step.changed && step.call.is_none() && edits.is_idle());
    assert_eq!(
        edits.shown().config,
        json!({"from": "fixture", "general": {"tray": true}})
    );
}

#[test]
fn set_06_array_paths_escape_keys_and_stop_at_arrays() {
    let paths = array_paths(&json!({
        "rules": [{"x": []}],
        "picker": {"keys": {"open": ["Return"], "a/b": []}, "size": 1}
    }));
    assert_eq!(
        paths,
        ["/picker/keys/a~1b", "/picker/keys/open", "/rules"],
        "sorted as serde_json's map keeps them"
    );
}
