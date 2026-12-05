//! `wye open` (IN-01, IN-07).

use crate::support::{Desktop, ONE, PRIMARY_ONE, TWO};

const LINK: &str = "https://example.com/";

/// Opens [`LINK`] in `desktop` and asserts a clean exit, `notice` on stderr
/// and the link reaching `browser`.
fn opens_with_notice(desktop: &Desktop, notice: &str, browser: &str) {
    let run = desktop.wye(&["open", LINK]).expect_code(0);
    assert!(run.stderr.contains(notice), "{run:#?}");
    assert_eq!(desktop.wait_for_log(browser), format!("{LINK}\n"));
}

/// Tracking parameters are stripped on the way to the primary browser only.
#[test]
fn cleans_the_link_and_opens_the_primary_browser() {
    let desktop = Desktop::with_config(PRIMARY_ONE);
    let run = desktop
        .wye(&["open", "https://github.com/x?utm_source=a&id=1"])
        .expect_code(0);
    assert_eq!(run.stderr, "");
    assert_eq!(desktop.wait_for_log(ONE), "https://github.com/x?id=1\n");
    assert!(desktop.never_launched(TWO));
}

#[test]
fn a_rule_picks_the_browser() {
    let desktop = Desktop::new();
    desktop.config(&format!(
        "{PRIMARY_ONE}\n[[rules]]\nname = \"GitHub\"\ntarget = {{ app = \"{TWO}\" }}\n\
         url-matchers = [{{ kind = \"domain\", pattern = \"github.com\" }}]\n"
    ));
    desktop
        .wye(&["open", "https://github.com/x"])
        .expect_code(0);
    assert_eq!(desktop.wait_for_log(TWO), "https://github.com/x\n");
    assert!(desktop.never_launched(ONE));
}

#[test]
fn alternative_opens_the_alternative_browser() {
    let desktop = Desktop::new();
    desktop.config(&format!(
        "{PRIMARY_ONE}alternative = {{ app = \"{TWO}\" }}\n"
    ));
    desktop
        .wye(&["open", "--alternative", "https://example.com/"])
        .expect_code(0);
    assert_eq!(desktop.wait_for_log(TWO), "https://example.com/\n");
}

#[test]
fn pick_conflicts_with_alternative() {
    let desktop = Desktop::new();
    desktop
        .wye(&["open", "--pick", "--alternative", "https://example.com/"])
        .expect_code(2);
}

/// PIPE-13: with no service to show the picker, a browser takes the link.
#[test]
fn without_the_service_the_picker_falls_back_to_a_browser_pipe_13() {
    opens_with_notice(
        &Desktop::new(),
        "no picker could be shown; opened in Fake One",
        ONE,
    );
}

/// The fallback browser is the recorded previous default.
#[test]
fn the_fallback_prefers_the_previous_default() {
    let desktop = Desktop::new();
    desktop.write(
        "state/wye/state.toml",
        "previous-default-browser = \"fake-two.desktop\"\n",
    );
    opens_with_notice(&desktop, "opened in Fake Two", TWO);
}

/// An unparsable config is reported and the defaults route the link.
#[test]
fn a_broken_config_still_opens_links() {
    opens_with_notice(&Desktop::with_config("[browsers\n"), "using defaults", ONE);
}

#[test]
fn a_broken_stderr_never_stops_a_link() {
    // A broken config and the picker stand-in both write to stderr, which
    // fails on /dev/full; the link still opens and the exit code is clean.
    let desktop = Desktop::new();
    desktop.config("[browsers\n");
    desktop.write("state/wye/state.toml", "previous-default-browser = 3\n");
    desktop
        .wye_with_broken_stderr(&["open", "https://example.com/"])
        .expect_code(0);
    assert_eq!(desktop.wait_for_log(ONE), "https://example.com/\n");

    desktop.wye_with_broken_stderr(&["open"]).expect_code(0);
    desktop
        .wye_with_broken_stderr(&["open", "mailto:x"])
        .expect_code(2);
}

#[test]
fn config_warnings_stay_quiet() {
    let desktop = Desktop::new();
    desktop.config(&format!("unknown-key = 1\n{PRIMARY_ONE}"));
    let run = desktop
        .wye(&["open", "https://example.com/"])
        .expect_code(0);
    assert_eq!(run.stderr, "");
    desktop.wait_for_log(ONE);
}

/// An unsupported scheme exits 2 and starts no browser.
#[test]
fn unsupported_links_are_rejected() {
    let desktop = Desktop::with_config(PRIMARY_ONE);
    let run = desktop.wye(&["open", "mailto:x"]).expect_code(2);
    assert!(
        run.stderr.contains("can't open this kind of link"),
        "{run:#?}"
    );
    assert!(desktop.never_launched(ONE));
}

#[test]
fn other_links_open_when_one_is_rejected() {
    let desktop = Desktop::new();
    desktop.config(PRIMARY_ONE);
    desktop
        .wye(&["open", "mailto:x", "https://example.com/"])
        .expect_code(2);
    assert_eq!(desktop.wait_for_log(ONE), "https://example.com/\n");
}

#[test]
fn no_link_is_not_an_error() {
    let desktop = Desktop::new();
    let run = desktop.wye(&["open"]).expect_code(0);
    assert_eq!(run.stderr, "wye: no link given\n");
}

#[test]
fn a_missing_browser_is_a_launch_error() {
    let desktop = Desktop::new();
    desktop.config(PRIMARY_ONE);
    std::fs::remove_file(desktop.path("bin/fake-one")).unwrap();
    let run = desktop
        .wye(&["open", "https://example.com/"])
        .expect_code(1);
    assert!(run.stderr.starts_with("wye: "), "{run:#?}");
}
