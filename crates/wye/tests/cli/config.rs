//! `wye config`.

use crate::support::{Desktop, PRIMARY_ONE};

#[test]
fn path_is_the_default_action() {
    let desktop = Desktop::new();
    let expected = format!("{}\n", desktop.config_path().display());
    assert_eq!(desktop.wye(&["config"]).expect_code(0).stdout, expected);
    assert_eq!(
        desktop.wye(&["config", "path"]).expect_code(0).stdout,
        expected
    );
}

/// A missing file is reported as such, and is no error.
#[test]
fn check_without_a_file() {
    let run = Desktop::new().wye(&["config", "check"]).expect_code(0);
    assert!(
        run.stdout.ends_with(": not found, defaults apply\n"),
        "{run:#?}"
    );
}

/// A file with nothing to report is confirmed by path.
#[test]
fn check_a_clean_file() {
    let desktop = Desktop::with_config(PRIMARY_ONE);
    assert_eq!(
        desktop.wye(&["config", "check"]).expect_code(0).stdout,
        format!("{}: OK\n", desktop.config_path().display())
    );
}

/// Warnings exit 1 and parse errors exit 2, each naming what is wrong.
#[test]
fn check_reports_warnings_and_parse_errors() {
    for (config, code, named) in [
        ("unknown-key = 1\n", 1, "unknown-key"),
        ("[browsers\n", 2, "invalid configuration"),
    ] {
        let run = Desktop::with_config(config)
            .wye(&["config", "check"])
            .expect_code(code);
        assert!(run.stdout.contains(named), "{run:#?}");
    }
}
