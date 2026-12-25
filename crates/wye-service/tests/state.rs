//! Status, UI state and the default browser on a private bus (SET-08,
//! BLK-09, ONB-06, DEF-02, DEF-03, DEF-05, ONB-10, ONB-11,
//! DLG-ABT-02). Skips without `dbus-daemon`.

mod support;

use std::time::Duration;

use support::{Desktop, ONE, Service, TWO, WYE, eventually};
use wye_api::Error;

const MIMEAPPS: &str = "config/mimeapps.list";
const KDEGLOBALS: &str = "config/kdeglobals";
const STATE: &str = "state/wye/state.toml";

fn listing(id: &str) -> String {
    format!("[Default Applications]\nx-scheme-handler/http={id}\nx-scheme-handler/https={id}\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set08_ui_state_is_kept_in_the_state_file() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    wye.update_ui_state(r#"{"lastPage": "rules", "dismissedCallouts": ["apps-read"]}"#)
        .await
        .expect("saved");
    let ui = service.status().await.ui_state;
    assert_eq!(ui.last_page.as_deref(), Some("rules"));
    assert_eq!(ui.dismissed_callouts, ["apps-read"]);
    let file = service.desktop.read(STATE);
    assert!(file.contains("last-settings-page = \"rules\""), "{file}");

    let invalid = wye.update_ui_state(r#"{"onboardingDone": 3}"#).await;
    assert!(matches!(invalid, Err(Error::InvalidArgs(_))), "{invalid:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_the_configuration_file() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let config = service.status().await.config;
    assert!(config.path.ends_with("wye/config.toml"), "{}", config.path);
    assert!(config.writable && config.lossless && config.error.is_none());
    let report = service
        .wye()
        .await
        .get_troubleshooting()
        .await
        .expect("DLG-ABT-02");
    assert!(report.contains("Held keys: fake"), "{report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def02_def05_make_default_and_give_it_back_with_kdeglobals() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    desktop.write(
        KDEGLOBALS,
        "[General]\nBrowserApplication=fake-one.desktop\n",
    );
    service.ctx.set_environment(desktop.environment_on("KDE"));
    let wye = service.wye().await;

    wye.make_default().await.expect("DEF-02");
    assert!(
        desktop
            .read(MIMEAPPS)
            .contains(&format!("x-scheme-handler/https={WYE}"))
    );
    assert!(
        desktop
            .read(KDEGLOBALS)
            .contains(&format!("BrowserApplication={WYE}"))
    );
    let status = service.status().await.default_browser;
    assert!(status.is_default);
    assert_eq!(
        status.previous.map(|app| app.name),
        Some("Fake One".to_owned())
    );
    let state = desktop.read(STATE);
    assert!(
        state.contains("previous-default-browser = \"fake-one.desktop\""),
        "{state}"
    );
    assert!(state.contains("previous-kdeglobals-browser"), "{state}");

    wye.stop_being_default().await.expect("DEF-05");
    assert!(
        desktop
            .read(MIMEAPPS)
            .contains(&format!("x-scheme-handler/https={ONE}"))
    );
    assert!(
        desktop
            .read(KDEGLOBALS)
            .contains(&format!("BrowserApplication={ONE}"))
    );
    let status = service.status().await.default_browser;
    assert!(!status.is_default);
    assert_eq!(status.current.map(|app| app.id), Some(ONE.to_owned()));
    assert!(status.kept_current, "giving it back is not a takeover");
}

/// With an unreadable state file `MakeDefault` fails before it changes
/// anything, so the browser it would replace is never left unrecorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def05_make_default_with_an_unreadable_state_file_changes_nothing() {
    let shown = format!("[[browsers.shown]]\ntarget = {{ app = \"{ONE}\" }}\n");
    let Some(service) = Service::start(&shown).await else {
        return;
    };
    let desktop = &service.desktop;
    // The first scan writes the state; let it finish so it cannot replace
    // the invalid file below.
    service.wye().await.get_targets().await.expect("GetTargets");
    eventually("the first scan is recorded", || async {
        desktop.read(STATE).contains(TWO)
    })
    .await;
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    let kde = "[General]\nBrowserApplication=fake-one.desktop\n";
    desktop.write(KDEGLOBALS, kde);
    let invalid = "previous-default-browser = 3\n";
    desktop.write(STATE, invalid);
    service.ctx.set_environment(desktop.environment_on("KDE"));

    let refused = service.wye().await.make_default().await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(desktop.read(MIMEAPPS), listing(ONE));
    assert_eq!(desktop.read(KDEGLOBALS), kde);
    assert_eq!(desktop.read(STATE), invalid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def05_without_a_remembered_browser_nothing_changes() {
    let Some(service) = Service::start("").await else {
        return;
    };
    service.desktop.write(MIMEAPPS, &listing(WYE));
    let refused = service.wye().await.stop_being_default().await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    assert_eq!(service.desktop.read(MIMEAPPS), listing(WYE));
}

/// DEF-03, ONB-11: one notice offers both actions and Keep dismisses the tray warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_a_takeover_is_notified_once_with_both_answers() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    let wye = service.wye().await;
    wye.make_default().await.expect("DEF-02");
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("the takeover notification", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;
    let shown = service.fakes.notifier.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].body.contains("Fake One took over"),
        "{}",
        shown[0].body
    );
    let actions: Vec<&str> = shown[0]
        .actions
        .iter()
        .map(|(_, label)| label.as_str())
        .collect();
    assert_eq!(actions, ["Make Wye Default", "Keep Fake One"]);

    let menu = tray(&service.wye().await).await;
    assert!(menu.overlay.is_some());
    assert_eq!(menu.items[0].id, "make-default");

    service.fakes.notifier.press(1, &shown[0].actions[1].0);
    eventually("the kept default", || async {
        service.status().await.default_browser.kept_current
    })
    .await;
    let menu = tray(&service.wye().await).await;
    assert_eq!(menu.overlay, None, "ONB-11: dismissed with Keep");
    assert!(
        menu.items.iter().all(|item| item.id != "make-default"),
        "{:?}",
        menu.items
    );
}

/// DEF-03: "Make Wye Default" on a managed `mimeapps.list` says why nothing
/// changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_a_refused_make_default_button_is_explained() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    let notifier = &service.fakes.notifier;
    desktop.install_wye();
    service.wye().await.make_default().await.expect("DEF-02");
    desktop.write("store/mimeapps.list", &listing(ONE));
    let link = desktop.path("config/managed.list");
    std::os::unix::fs::symlink(desktop.path("store/mimeapps.list"), &link).expect("linked");
    std::fs::rename(&link, desktop.path(MIMEAPPS)).expect("managed");
    eventually("the takeover notification", || async {
        notifier.shown().len() == 1
    })
    .await;

    notifier.press(1, &notifier.shown()[0].actions[0].0);
    eventually("the failure to be notified", || async {
        notifier.shown().len() == 2
    })
    .await;
    let failure = &notifier.shown()[1];
    assert_eq!(failure.summary, "Couldn't make Wye the default browser");
    assert!(failure.body.contains("mimeapps.list"), "{}", failure.body);
}

/// ONB-11: "Keep <App>" with a broken state file says the choice was not saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn onb11_a_keep_that_cannot_be_saved_is_explained() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    let notifier = &service.fakes.notifier;
    desktop.install_wye();
    service.wye().await.make_default().await.expect("DEF-02");
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("the takeover notification", || async {
        notifier.shown().len() == 1
    })
    .await;

    desktop.replace(STATE, "kept-default = 3\n");
    notifier.press(1, &notifier.shown()[0].actions[1].0);
    eventually("the failure to be notified", || async {
        notifier.shown().len() == 2
    })
    .await;
    let failure = &notifier.shown()[1];
    assert_eq!(failure.summary, "Couldn't save your default browser choice");
    assert!(failure.body.contains("state.toml"), "{}", failure.body);
}

/// DEF-03: repairing the default while Notify is held closes the late notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_a_takeover_repaired_before_notify_replies_is_retired() {
    let Some(service) = Service::start("").await else {
        return;
    };
    service.desktop.install_wye();
    let wye = service.wye().await;
    wye.make_default().await.expect("make Wye default");
    let release = service.fakes.notifier.hold_next_reply();
    service.desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("Notify called", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;

    let revision_proxy = wye_api::proxy::Wye1Proxy::builder(&service.client)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .expect("uncached Wye proxy");
    let before = revision_proxy.config_revision().await.expect("revision");
    service.desktop.replace(
        "config/wye/config.toml",
        "[general]\nshow-tray-icon = false\n",
    );
    eventually("SET-06 reload while Notify is held", || async {
        revision_proxy.config_revision().await.expect("revision") != before
    })
    .await;

    wye.make_default()
        .await
        .expect("repair while Notify is held");
    assert!(release.send(Ok(())).is_ok(), "Notify had not replied");
    eventually("the late notification was closed", || async {
        service.fakes.notifier.closed() == [1]
    })
    .await;
}

/// DEF-03, ONB-11: a second browser replaces a notice already shown for the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_onb11_a_second_browser_replaces_the_first_takeover_notice() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    let notifier = &service.fakes.notifier;
    desktop.install_wye();
    service
        .wye()
        .await
        .make_default()
        .await
        .expect("make Wye default");
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("first takeover notification", || async {
        notifier.shown().len() == 1
    })
    .await;

    desktop.replace(MIMEAPPS, &listing(TWO));
    eventually("first notice closed and second browser named", || async {
        notifier.closed() == [1]
            && notifier
                .shown()
                .get(1)
                .is_some_and(|notice| notice.body.contains("Fake Two took over"))
    })
    .await;
    notifier.press(2, &notifier.shown()[1].actions[1].0);
    eventually("the newer notice was actionable", || async {
        service.status().await.default_browser.kept_current
    })
    .await;
}

/// DEF-03, ONB-11: a held Notify reply defers the next takeover without losing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_onb11_only_one_takeover_notify_can_be_outstanding() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    let notifier = &service.fakes.notifier;
    desktop.install_wye();
    service
        .wye()
        .await
        .make_default()
        .await
        .expect("make Wye default");
    let release = notifier.hold_next_reply();
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("first takeover notification", || async {
        notifier.shown().len() == 1
    })
    .await;

    let second_reply = notifier.hold_next_reply();
    desktop.replace(MIMEAPPS, &listing(TWO));
    let another_call = tokio::time::timeout(
        Duration::from_millis(1500),
        eventually("a second Notify call", || async {
            notifier.shown().len() > 1
        }),
    )
    .await;
    assert!(another_call.is_err(), "only one outstanding Notify call");
    release.send(Ok(())).expect("the first pending reply");
    eventually("second browser named after the first reply", || async {
        notifier
            .shown()
            .get(1)
            .is_some_and(|notice| notice.body.contains("Fake Two took over"))
    })
    .await;
    notifier.press(2, &notifier.shown()[1].actions[1].0);
    eventually("the newer notice was actionable", || async {
        service.status().await.default_browser.kept_current
    })
    .await;
    second_reply.send(Ok(())).expect("the second pending reply");
    eventually(
        "both retired notices closed after their replies",
        || async { notifier.closed() == [1, 2] },
    )
    .await;
}

/// DEF-03, ONB-11: a takeover fixed another way (here the tray's "Make Wye
/// Default Browser") withdraws its notification, and its stale "Keep"
/// button no longer records a kept default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def03_a_fixed_takeover_withdraws_its_notification() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    let wye = service.wye().await;
    wye.make_default().await.expect("DEF-02");
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("the takeover notification", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;

    wye.activate_tray_item("make-default")
        .await
        .expect("TRAY-18");
    assert!(service.status().await.default_browser.is_default);
    eventually("the notification withdrawn", || async {
        service.fakes.notifier.closed() == [1]
    })
    .await;

    let keep = &service.fakes.notifier.shown()[0].actions[1].0;
    service.fakes.notifier.press(1, keep);
    assert!(service.status().await.default_browser.is_default);
    desktop.replace(MIMEAPPS, &listing(ONE));
    eventually("a second takeover notification", || async {
        service.fakes.notifier.shown().len() == 2
    })
    .await;
    let state = desktop.read(STATE);
    assert!(!state.contains("kept-default"), "{state}");
}

/// DEF-07: while Wye is the default browser, "Also open local HTML files"
/// changes `mimeapps.list` at once. Enabling only adds HTML types while Wye
/// is the HTTPS default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def07_the_html_switch_follows_while_wye_is_the_default() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    install_html_browser(desktop);
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    let wye = service.wye().await;
    let html = |on: bool| format!(r#"{{"general": {{"open-local-html": {on}}}}}"#);

    wye.update_config(&html(true), 0).await.expect("saved");
    assert_eq!(desktop.read(MIMEAPPS), listing(ONE), "not the default");
    wye.update_config(&html(false), 0).await.expect("saved");

    wye.make_default().await.expect("DEF-02");
    assert!(!desktop.read(MIMEAPPS).contains("text/html"));
    wye.update_config(&html(true), 0).await.expect("saved");
    let text = desktop.read(MIMEAPPS);
    assert!(text.contains(&format!("text/html={WYE}\n")), "{text}");
    assert!(
        text.contains(&format!("application/xhtml+xml={WYE}\n")),
        "{text}"
    );

    // Off again: HTML files go back to the browser Wye replaced.
    wye.update_config(&html(false), 0).await.expect("saved");
    let text = desktop.read(MIMEAPPS);
    assert!(text.contains(&format!("text/html={ONE}\n")), "{text}");
    assert!(!text.contains(&format!("text/html={WYE}")), "{text}");
    assert!(
        text.contains(&format!("x-scheme-handler/https={WYE}")),
        "{text}"
    );
}

fn html_switch(on: bool) -> String {
    format!(r#"{{"general": {{"open-local-html": {on}}}}}"#)
}

/// Gives Fake One its local HTML capabilities in the supplied test desktop.
fn install_html_browser(desktop: &Desktop) {
    desktop.write(
        &format!("data/applications/{ONE}"),
        "[Desktop Entry]\nType=Application\nName=Fake One\nExec=fake-one %u\n\
         MimeType=x-scheme-handler/http;x-scheme-handler/https;text/html;application/xhtml+xml;\n",
    );
}

/// DEF-07: turning off HTML releases it even after a browser takes HTTPS.
/// `MakeDefault` also releases stale HTML registrations with the switch off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def07_opt_out_and_make_default_release_stale_html_keys() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    install_html_browser(desktop);
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    let wye = service.wye().await;
    wye.make_default().await.expect("DEF-02");
    wye.update_config(&html_switch(true), 0)
        .await
        .expect("saved");
    assert!(
        desktop
            .read(MIMEAPPS)
            .contains(&format!("text/html={WYE}\n"))
    );

    let taken = desktop
        .read(MIMEAPPS)
        .replace(&format!("{WYE};{ONE};"), ONE);
    assert!(taken.contains(&format!("https={ONE}")), "{taken}");
    desktop.replace(MIMEAPPS, &taken);
    wye.update_config(&html_switch(false), 0)
        .await
        .expect("saved");
    let released = desktop.read(MIMEAPPS);
    for handler in [
        "x-scheme-handler/http",
        "x-scheme-handler/https",
        "text/html",
    ] {
        assert!(
            released.contains(&format!("{handler}={ONE}\n")),
            "{released}"
        );
    }
    assert!(!released.contains(WYE), "{released}");

    desktop.replace(MIMEAPPS, &taken);
    wye.make_default().await.expect("DEF-02");
    let text = desktop.read(MIMEAPPS);
    assert!(text.contains(&format!("text/html={ONE}\n")), "{text}");
    assert!(
        text.contains(&format!("application/xhtml+xml={ONE}\n")),
        "{text}"
    );
    assert!(!text.contains(&format!("text/html={WYE}")), "{text}");
    assert!(!text.contains(&format!("xhtml+xml={WYE}")), "{text}");
    assert!(
        text.contains(&format!("x-scheme-handler/https={WYE}")),
        "{text}"
    );
}

/// DEF-07: another browser that took `http` alone keeps it when the switch
/// goes on: only the HTML types follow.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def07_the_html_switch_leaves_a_taken_over_http_alone() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    let wye = service.wye().await;
    wye.make_default().await.expect("DEF-02");
    let taken = desktop.read(MIMEAPPS).replace(
        &format!("x-scheme-handler/http={WYE};{ONE};"),
        &format!("x-scheme-handler/http={ONE}"),
    );
    assert!(
        taken.contains(&format!("x-scheme-handler/http={ONE}\n")),
        "{taken}"
    );
    desktop.replace(MIMEAPPS, &taken);

    wye.update_config(&html_switch(true), 0)
        .await
        .expect("saved");
    let text = desktop.read(MIMEAPPS);
    assert!(
        text.contains(&format!("x-scheme-handler/http={ONE}\n")),
        "{text}"
    );
    assert!(text.contains(&format!("text/html={WYE}")), "{text}");
}

/// DEF-07: turning HTML off still releases Wye's types after HTTPS changes hands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def07_turning_html_off_after_https_takeover_releases_html() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(ONE));
    let wye = service.wye().await;
    wye.make_default().await.expect("DEF-02");
    wye.update_config(&html_switch(true), 0)
        .await
        .expect("enabled");
    let taken = desktop.read(MIMEAPPS).replace(
        &format!("x-scheme-handler/https={WYE};{ONE};"),
        &format!("x-scheme-handler/https={ONE};"),
    );
    desktop.replace(MIMEAPPS, &taken);
    wye.update_config(&html_switch(false), 0)
        .await
        .expect("disabled");
    let text = desktop.read(MIMEAPPS);
    assert!(
        text.contains(&format!("x-scheme-handler/https={ONE};")),
        "{text}"
    );
    assert!(
        text.contains(&format!("x-scheme-handler/http={WYE};")),
        "{text}"
    );
    for ty in ["text/html", "application/xhtml+xml"] {
        assert!(!text.contains(&format!("{ty}={WYE}")), "{text}");
    }
}

/// DEF-07: on KDE the switch follows `mimeapps.list`, even while Plasma's
/// own setting (which says nothing about HTML files) names another browser.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def07_the_html_switch_follows_mimeapps_on_kde() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let desktop = &service.desktop;
    desktop.install_wye();
    desktop.write(MIMEAPPS, &listing(WYE));
    desktop.write(
        KDEGLOBALS,
        "[General]\nBrowserApplication=fake-one.desktop\n",
    );
    service.ctx.set_environment(desktop.environment_on("KDE"));
    let wye = service.wye().await;

    wye.update_config(&html_switch(true), 0)
        .await
        .expect("saved");
    let text = desktop.read(MIMEAPPS);
    assert!(text.contains(&format!("text/html={WYE}\n")), "{text}");
}

async fn tray(wye: &wye_api::proxy::Wye1Proxy<'_>) -> wye_api::tray::TrayMenu {
    let text = wye.tray().await.expect("the Tray property");
    serde_json::from_str(&text).expect("Tray is JSON")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn onb11_keep_current_default_remembers_the_app() {
    let Some(service) = Service::start("").await else {
        return;
    };
    service.desktop.write(MIMEAPPS, &listing(ONE));
    service
        .wye()
        .await
        .keep_current_default()
        .await
        .expect("kept");
    assert!(
        service
            .desktop
            .read(STATE)
            .contains("kept-default = \"fake-one.desktop\"")
    );
    assert!(service.status().await.default_browser.kept_current);
}

/// KEY-06, DLG-ABT-02: `Status.capabilities` follow the integrations, so a
/// change of them (the probes detected after start) is announced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_is_announced_when_the_integrations_change() {
    use futures_lite::StreamExt as _;

    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    service.status().await;
    let mut changes = wye.receive_status_changed().await;
    service.ctx.update_platform(Clone::clone);
    tokio::time::timeout(std::time::Duration::from_secs(5), changes.next())
        .await
        .expect("Status announced")
        .expect("a change");
}
