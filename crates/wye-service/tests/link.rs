//! The link path on a private bus (IN-01, IN-07, PIPE-01, PIPE-02, PIPE-15,
//! LAUNCH-03, LAUNCH-06, LAUNCH-07, PKS-05, PKS-07): links arrive through
//! `OpenLink` and `org.freedesktop.Application.Open`, and the fake launcher
//! records what would have started. Skips without `dbus-daemon`.

mod support;

use std::collections::HashMap;
use std::time::Duration;

use support::{ONE, Service, TWO, eventually};
use wye_api::proxy::{ApplicationProxy, Wye1Proxy};
use wye_api::{Error, context};
use wye_service::platform::{FocusedApp, Platform};
use wye_service::run::Environment;
use zbus::zvariant::Value;

const URL: &str = "https://example.com/";
const PRIMARY_ONE: &str = "[browsers]\nprimary = { app = \"fake-one.desktop\" }\n";

fn cli() -> HashMap<&'static str, Value<'static>> {
    HashMap::from([(context::ENTRY, Value::from("cli"))])
}

async fn wye(service: &Service) -> Wye1Proxy<'static> {
    Wye1Proxy::new(&service.client).await.expect("proxy")
}

fn argv(program: &str, url: &str) -> Vec<String> {
    vec![program.to_owned(), url.to_owned()]
}

/// PIPE-04 and LAUNCH-06: the cleaned link opens in the browser in its own scope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_link_launches_the_primary_browser_in_its_own_scope() {
    let Some(service) = Service::start(PRIMARY_ONE).await else {
        return;
    };
    wye(&service)
        .await
        .open_link("https://example.com/?utm_source=x", cli())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
    let adopted = service.fakes.scope.adopted();
    assert_eq!(adopted.len(), 1, "LAUNCH-06: the app gets a scope");
    assert_eq!(adopted[0].1, ONE);
}

/// LAUNCH-03: both D-Bus entry points pass activation data to the launcher.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_activation_token_reaches_the_app() {
    let Some(service) = Service::start(PRIMARY_ONE).await else {
        return;
    };
    let mut link = cli();
    link.insert(context::ACTIVATION_TOKEN, Value::from("token-1"));
    wye(&service)
        .await
        .open_link(URL, link)
        .await
        .expect("opened");

    let application = ApplicationProxy::new(&service.client).await.expect("proxy");
    let platform_data = HashMap::from([
        (context::PLATFORM_ACTIVATION_TOKEN, Value::from("token-2")),
        (context::PLATFORM_STARTUP_ID, Value::from("startup-2")),
    ]);
    application
        .open(&[URL], platform_data)
        .await
        .expect("opened");

    let launched = service.fakes.launcher.launched();
    assert_eq!(launched[0].activation.token.as_deref(), Some("token-1"));
    assert_eq!(launched[0].activation.startup_id, None);
    assert_eq!(launched[1].activation.token.as_deref(), Some("token-2"));
    assert_eq!(
        launched[1].activation.startup_id.as_deref(),
        Some("startup-2")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_detects_the_source_from_the_callers_pid() {
    let rule = format!(
        "{PRIMARY_ONE}\n[[rules]]\nname = \"From chat\"\ntarget = {{ app = \"{TWO}\" }}\n\
         url-matchers = [{{ kind = \"domain\", pattern = \"example.com\" }}]\n\
         source-apps = [\"org.example.Chat.desktop\"]\n"
    );
    let Some(service) = Service::start(&rule).await else {
        return;
    };
    // The client connection belongs to this process: make it the chat app.
    service.desktop.process(
        std::process::id(),
        "chat",
        1,
        "/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.example.Chat-1.scope",
    );
    let application = ApplicationProxy::new(&service.client).await.expect("proxy");
    application
        .open(&[URL, "https://example.com/two"], HashMap::new())
        .await
        .expect("opened");
    assert_eq!(
        service.launched(),
        [
            argv("fake-two", URL),
            argv("fake-two", "https://example.com/two")
        ]
    );
}

const APP_SLICE: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice";

/// The service for a handler a launcher started in a unit of its own (KIO on
/// Plasma 6): `systemd --user` (pid 3006) is the handler's parent, the
/// handler is this test process, running in `handler_cgroup`, and the chat
/// app has focus. A rule sends links from the chat app to `fake-two`.
async fn with_chat_focused(handler_cgroup: &str) -> Option<Service> {
    let rule = format!(
        "{PRIMARY_ONE}\n[[rules]]\nname = \"From chat\"\ntarget = {{ app = \"{TWO}\" }}\n\
         url-matchers = [{{ kind = \"domain\", pattern = \"example.com\" }}]\n\
         source-apps = [\"org.example.Chat.desktop\"]\n"
    );
    let service = Service::start(&rule).await?;
    service.desktop.process(
        3006,
        "systemd",
        1,
        "/user.slice/user-1000.slice/user@1000.service/init.scope",
    );
    service
        .desktop
        .process(std::process::id(), "wye", 3006, handler_cgroup);
    service.fakes.focus.set(Some(FocusedApp {
        desktop_id: Some("org.example.Chat".to_owned()),
        ..FocusedApp::default()
    }));
    Some(service)
}

fn from_pid_3006() -> HashMap<&'static str, Value<'static>> {
    let mut link = cli();
    link.insert(context::SOURCE_PID, Value::from(3006_u32));
    link
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handler_in_wyes_own_unit_takes_the_focused_app_as_the_source() {
    // PIPE-01, DEF-08: the handler's parent is `systemd --user`, which names
    // no app; the handler runs in Wye's own unit, so focus stands in.
    let Some(service) = with_chat_focused(&format!(
        "{APP_SLICE}/app-dev.soldunov.wye@0123abcd.service"
    ))
    .await
    else {
        return;
    };
    wye(&service)
        .await
        .open_link(URL, from_pid_3006())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-two", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handler_in_a_timer_unit_does_not_take_the_focused_app() {
    // A timer or `systemd-run` also leaves the parent at `systemd --user`,
    // but focus says nothing about where that link came from.
    let Some(service) = with_chat_focused(&format!("{APP_SLICE}/backup.service")).await else {
        return;
    };
    wye(&service)
        .await
        .open_link(URL, from_pid_3006())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_executable_given_with_the_link_wins_over_focus() {
    let Some(service) = with_chat_focused(&format!(
        "{APP_SLICE}/app-dev.soldunov.wye@0123abcd.service"
    ))
    .await
    else {
        return;
    };
    let mut link = from_pid_3006();
    link.insert(context::SOURCE_EXECUTABLE, Value::from("some-other-app"));
    wye(&service)
        .await
        .open_link(URL, link)
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_source_app_is_used_as_given() {
    let rule = format!(
        "{PRIMARY_ONE}\n[[rules]]\nname = \"From chat\"\ntarget = {{ app = \"{TWO}\" }}\n\
         url-matchers = [{{ kind = \"domain\", pattern = \"example.com\" }}]\n\
         source-apps = [\"org.example.Chat.desktop\"]\n"
    );
    let Some(service) = Service::start(&rule).await else {
        return;
    };
    let mut link = cli();
    link.insert(
        context::SOURCE_DESKTOP_ID,
        Value::from("org.example.Chat.desktop"),
    );
    wye(&service)
        .await
        .open_link(URL, link)
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-two", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_link_is_refused_and_notified() {
    let Some(service) = Service::start(PRIMARY_ONE).await else {
        return;
    };
    let error = wye(&service)
        .await
        .open_link("ftp://example.com/file", cli())
        .await
        .expect_err("PIPE-02: rejected");
    assert!(matches!(error, Error::InvalidArgs(_)), "{error}");
    let shown = service.fakes.notifier.shown();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].summary.contains("can't open"), "{shown:?}");
    assert!(
        shown[0].body.contains("ftp://example.com/file"),
        "{shown:?}"
    );
    assert_eq!(service.launched(), [] as [Vec<String>; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_context_is_invalid_args() {
    let Some(service) = Service::start(PRIMARY_ONE).await else {
        return;
    };
    let link = HashMap::from([(context::FORCE, Value::from("sideways"))]);
    let error = wye(&service)
        .await
        .open_link(URL, link)
        .await
        .expect_err("refused");
    assert!(matches!(error, Error::InvalidArgs(_)), "{error}");
    assert_eq!(
        service.fakes.notifier.shown(),
        [] as [wye_service::platform::Notification; 0]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_launch_offers_other_browsers() {
    let config = format!(
        "[browsers]\nprimary = {{ app = \"term.desktop\" }}\n\n\
         [[browsers.shown]]\ntarget = {{ app = \"{TWO}\" }}\n"
    );
    let Some(service) = Service::start(&config).await else {
        return;
    };
    let own = std::env::current_exe().expect("the test binary");
    service.desktop.write(
        "data/applications/term.desktop",
        &format!(
            "[Desktop Entry]\nType=Application\nName=Term Browser\nExec=\"{}\" %u\n\
             MimeType=x-scheme-handler/https;\n",
            own.display()
        ),
    );
    // The service keeps its inventory; a new entry needs a rescan.
    wye(&service).await.rescan().await.expect("rescanned");
    let error = wye(&service)
        .await
        .open_link(URL, cli())
        .await
        .expect_err("LAUNCH-07: the launch fails");
    assert!(matches!(error, Error::Failed(_)), "{error}");
    let shown = service.fakes.notifier.shown();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].summary.contains("Term Browser"), "{shown:?}");
    assert_eq!(
        shown[0].actions,
        [("open:0".to_owned(), "Open in Fake Two".to_owned())]
    );

    service.fakes.notifier.press(1, "open:0");
    eventually("the alternative to open", || async {
        service.launched() == [argv("fake-two", URL)]
    })
    .await;
}

/// LAUNCH-07: a start failure retries from the web URL for either kind of target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_07_a_failed_start_translates_for_the_alternative() {
    const WEB: &str = "https://store.steampowered.com/app/1/";
    for (app, alternative, name, expected) in [
        ("steam.desktop", ONE, "Fake One", argv("fake-one", WEB)),
        (
            ONE,
            "steam.desktop",
            "Steam",
            argv(
                "steam",
                "steam://openurl/https://store.steampowered.com/app/1/",
            ),
        ),
    ] {
        let config = format!(
            "[browsers]\nprimary = {{ app = \"{app}\" }}\nalternative = {{ app = \"{alternative}\" }}\n",
        );
        let Some(service) = Service::start_with(&config, |desktop| {
            desktop.app("steam.desktop", "Steam", "steam %u", true);
        })
        .await
        else {
            return;
        };
        service.fakes.launcher.fail_next_start("executable missing");
        let error = wye(&service)
            .await
            .open_link(WEB, cli())
            .await
            .expect_err("the start failed");
        assert!(matches!(error, Error::Failed(_)), "{error}");
        let shown = service.fakes.notifier.shown();
        assert_eq!(
            shown[0].actions,
            [("open:0".into(), format!("Open in {name}"))]
        );

        service.fakes.notifier.press(1, "open:0");
        eventually("the alternative to start", || async {
            service.launched().len() == 1
        })
        .await;
        assert_eq!(service.launched(), [expected]);
    }
}

/// LAUNCH-07: profiles of one browser are told apart, in the user's language
/// (DISC-03), in the failure and on its buttons.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_07_a_failed_start_names_the_profiles() {
    const CHROME: &str = "google-chrome.desktop";
    let profile = |id: &str| format!("{{ profile = {{ app = \"{CHROME}\", id = \"{id}\" }} }}");
    let config = format!(
        "[browsers]\nprimary = {}\nalternative = {}\n\n[[browsers.shown]]\ntarget = {{ app = \"{CHROME}\" }}\n",
        profile("Default"),
        profile("Profile 1"),
    );
    let Some(service) = Service::start_with(&config, |desktop| {
        desktop.write(
            &format!("data/applications/{CHROME}"),
            "[Desktop Entry]\nType=Application\nName=Chrome\nName[de]=Krom\nExec=chrome %u\n\
             MimeType=x-scheme-handler/http;x-scheme-handler/https;\n",
        );
        desktop.write(
            "config/google-chrome/Local State",
            r#"{"profile":{"info_cache":{"Default":{"name":"Work"},"Profile 1":{"name":"Home"}}}}"#,
        );
    })
    .await
    else {
        return;
    };
    let environment = service.desktop.environment();
    service.ctx.set_environment(Environment {
        xdg: wye_desktop::XdgDirs {
            locale: wye_desktop::Locale::parse("de_DE.UTF-8").expect("a locale"),
            ..environment.xdg.clone()
        },
        ..environment
    });
    service.fakes.launcher.fail_next_start("executable missing");
    wye(&service)
        .await
        .open_link(URL, cli())
        .await
        .expect_err("the start failed");
    let shown = service.fakes.notifier.shown();
    assert_eq!(shown[0].summary, "Couldn't open Work (Krom)");
    let buttons: Vec<_> = shown[0]
        .actions
        .iter()
        .map(|(_, label)| label.as_str())
        .collect();
    assert_eq!(buttons, ["Open in Home (Krom)", "Open in Krom"]);
}

/// LAUNCH-07: an early exit offers a browser the cleaned web link.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_07_an_early_exit_retries_the_web_link_in_a_browser() {
    const WEB: &str = "https://open.spotify.com/track/abc";
    let config = format!("{PRIMARY_ONE}\n[apps]\nspotify = {{ app = \"spotify.desktop\" }}\n");
    let Some(service) = Service::start_with(&config, |desktop| {
        desktop.app("spotify.desktop", "Spotify", "spotify %u", false);
    })
    .await
    else {
        return;
    };
    service
        .fakes
        .launcher
        .fail_next_early("Spotify exited at once");
    wye(&service)
        .await
        .open_link(WEB, cli())
        .await
        .expect("the process started");
    eventually("the failure to be notified", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;
    let shown = service.fakes.notifier.shown();
    assert!(shown[0].summary.contains("Spotify"), "{shown:?}");
    assert!(shown[0].body.contains("exited at once"), "{shown:?}");
    assert_eq!(
        shown[0].actions,
        [("open:0".into(), "Open in Fake One".into())]
    );

    service.fakes.notifier.press(1, "open:0");
    eventually("the alternative to start", || async {
        service.launched().len() == 2
    })
    .await;
    assert_eq!(
        service.launched(),
        [argv("spotify", "spotify:track:abc"), argv("fake-one", WEB)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_picker_stand_in_opens_the_previous_default() {
    // The state is written before the service starts: the first scan saves
    // the browsers it saw to the same file (SHOWN-09) and could otherwise
    // overwrite a file written behind its back.
    let Some(service) =
        Service::start_with("[browsers]\nprimary = { picker = true }\n", |desktop| {
            desktop.write(
                "state/wye/state.toml",
                "previous-default-browser = \"fake-two.desktop\"\n",
            );
        })
        .await
    else {
        return;
    };
    wye(&service)
        .await
        .open_link(URL, cli())
        .await
        .expect("decided");
    // `OpenLink` answers once the link is decided; the stand-in follows
    // when the UI host turns out to be missing (PIPE-13).
    eventually("the stand-in to open", || async {
        service.launched() == [argv("fake-two", URL)]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locked_screen_opens_the_alternative() {
    // PKS-05: with the picker skipped while locked, the alternative opens.
    let config = format!(
        "[browsers]\nprimary = {{ picker = true }}\nalternative = {{ app = \"{TWO}\" }}\n\n\
         [picker]\nskip-when-locked = true\n"
    );
    let Some(service) = Service::start(&config).await else {
        return;
    };
    service.fakes.lock.set(true);
    wye(&service)
        .await
        .open_link(URL, cli())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-two", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_link_opens_once_the_screen_unlocks() {
    // PKS-07: the alternative is the picker too, so the link waits.
    let config = "[browsers]\nprimary = { picker = true }\n\n[picker]\nskip-when-locked = true\n";
    let Some(service) = Service::start(config).await else {
        return;
    };
    service.fakes.lock.set(true);
    let proxy = wye(&service).await;
    proxy
        .open_link("https://example.com/old", cli())
        .await
        .expect("held");
    proxy.open_link(URL, cli()).await.expect("held");
    assert!(service.launched().is_empty(), "nothing opens while locked");

    service.fakes.lock.set(false);
    eventually("the held link to open", || async {
        !service.launched().is_empty()
    })
    .await;
    // A newer link replaces the held one; "Fake One" sorts first.
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activate_without_a_ui_host_still_answers() {
    // TRAY-05: Settings is asked for; the missing UI host is only logged.
    let Some(service) = Service::start("").await else {
        return;
    };
    let application = ApplicationProxy::new(&service.client).await.expect("proxy");
    application
        .activate(HashMap::new())
        .await
        .expect("answered");
    let error = wye(&service)
        .await
        .show_window("settings", "")
        .await
        .expect_err("no UI host on the private bus");
    assert!(matches!(error, Error::Unavailable(_)), "{error}");
}

/// ADV-11: `advanced.held-keys = "off"` from the configuration in use: the
/// probe is not asked, a held Shift picks nothing, and `Status` says held
/// keys are unavailable (KEY-06).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn held_keys_off_skips_the_probe() {
    let config = format!(
        "[browsers]\nprimary = {{ app = \"{ONE}\" }}\nalternative = {{ app = \"{TWO}\" }}\n\n\
         [advanced]\nheld-keys = \"off\"\n"
    );
    let Some(service) = Service::start(&config).await else {
        return;
    };
    service
        .fakes
        .modifiers
        .set(Some(vec![context::Modifier::Shift]));
    wye(&service)
        .await
        .open_link(URL, cli())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
    assert_eq!(service.status().await.capabilities.held_keys, None);
}

/// Make `service` one a link has just started (DEF-04): the focus, lock and
/// clipboard probes are not in place yet and arrive after `after`.
fn detect_late(service: &Service, after: Duration) {
    let detected = service.fakes.platform();
    service.ctx.update_platform(|platform| Platform {
        focus: Platform::unavailable().focus,
        lock: Platform::unavailable().lock,
        clipboard: Platform::unavailable().clipboard,
        ..platform.clone()
    });
    service.ctx.set_probes_ready(false);
    let ctx = service.ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        ctx.update_platform(|_| detected);
        ctx.set_probes_ready(true);
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn def_04_the_link_that_starts_the_service_waits_for_the_focus_probe() {
    // PIPE-01, DEF-08: without the wait the source is unknown.
    let Some(service) = with_chat_focused(&format!(
        "{APP_SLICE}/app-dev.soldunov.wye@0123abcd.service"
    ))
    .await
    else {
        return;
    };
    detect_late(&service, Duration::from_millis(150));
    wye(&service)
        .await
        .open_link(URL, from_pid_3006())
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-two", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in02_a_starting_service_waits_for_the_clipboard_probe() {
    // IN-02, DEF-04: the call that bus-activates the service is the one read.
    let Some(service) =
        Service::start(&format!("[browsers]\nprimary = {{ app = \"{ONE}\" }}\n")).await
    else {
        return;
    };
    service.fakes.clipboard.copy(URL);
    detect_late(&service, Duration::from_millis(150));
    wye(&service)
        .await
        .open_clipboard(false)
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-one", URL)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pks_05_a_starting_service_does_not_take_the_screen_as_unlocked() {
    // PIPE-12: the lock probe is slower than the wait for the others.
    let config = format!(
        "[browsers]\nprimary = {{ picker = true }}\nalternative = {{ app = \"{TWO}\" }}\n\n\
         [picker]\nskip-when-locked = true\n"
    );
    let Some(service) = Service::start(&config).await else {
        return;
    };
    service.fakes.lock.set(true);
    detect_late(&service, Duration::from_millis(600));
    let mut link = cli();
    link.insert(context::HELD_KNOWN, Value::from(true));
    wye(&service)
        .await
        .open_link(URL, link)
        .await
        .expect("opened");
    assert_eq!(service.launched(), [argv("fake-two", URL)]);
}
