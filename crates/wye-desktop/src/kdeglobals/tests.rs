use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::*;
use crate::test_support::Fixture;

fn wye() -> DesktopId {
    DesktopId::new("dev.soldunov.wye.desktop").unwrap()
}

fn kde() -> (Fixture, XdgDirs) {
    let fx = Fixture::new();
    let mut xdg = fx.xdg.clone();
    xdg.current_desktops = vec!["KDE".into()];
    (fx, xdg)
}

fn read(xdg: &XdgDirs) -> String {
    fs::read_to_string(path(xdg)).unwrap_or_default()
}

/// What `kdeglobals` holds now, as [`preview`] reports it before setting Wye.
fn replaced(xdg: &XdgDirs) -> Option<String> {
    match preview(xdg, &wye()).unwrap() {
        Plan::Set { previous } => previous,
        Plan::Keep => panic!("expected a change"),
    }
}

/// Sets `id` as the browser in `xdg` using the planned browser change.
///
/// # Errors
///
/// As [`preview`] and [`apply`].
///
/// # Panics
///
/// If the browser setting changes after planning the write.
fn set_browser(xdg: &XdgDirs, id: &DesktopId) -> Result<(), DefaultBrowserError> {
    let plan = preview(xdg, id)?;
    assert!(apply(xdg, id, &plan)?);
    Ok(())
}

#[test]
fn def_05_plasma_applies_only_the_value_it_planned_to_replace() {
    let (fx, xdg) = holding(SAMPLE);
    let plan = preview(&xdg, &wye()).unwrap();
    let changed = SAMPLE.replace("firefox.desktop", "chromium.desktop");
    fx.write("home/.config/kdeglobals", &changed);
    assert!(!apply(&xdg, &wye(), &plan).unwrap());
    assert_eq!(read(&xdg), changed);

    let plan = preview(&xdg, &wye()).unwrap();
    let changed = changed.replace("BreezeDark", "BreezeLight");
    fx.write("home/.config/kdeglobals", &changed);
    assert!(apply(&xdg, &wye(), &plan).unwrap());
    assert_eq!(
        read(&xdg),
        changed.replace("chromium.desktop", "dev.soldunov.wye.desktop")
    );
}

/// A KDE desktop whose `kdeglobals` holds `text`.
fn holding(text: &str) -> (Fixture, XdgDirs) {
    let (fx, xdg) = kde();
    fx.write("home/.config/kdeglobals", text);
    (fx, xdg)
}

/// Sets Wye as the browser; returns the value [`preview`] reported as
/// replaced and what `kdeglobals` holds afterwards.
fn set_wye(xdg: &XdgDirs) -> (Option<String>, String) {
    let previous = replaced(xdg);
    set_browser(xdg, &wye()).unwrap();
    (previous, read(xdg))
}

/// A KDE desktop whose `kdeglobals` is a symlink, as a dotfile manager
/// leaves it, to a store file holding `text`; returns that file's path last.
fn managed(text: &str) -> (Fixture, XdgDirs, PathBuf) {
    let (fx, xdg) = kde();
    let target = fx.write("store/kdeglobals", text);
    fs::create_dir_all(path(&xdg).parent().unwrap()).unwrap();
    symlink(&target, path(&xdg)).unwrap();
    (fx, xdg, target)
}

/// A [`managed`] `kdeglobals` holding `text`, after Wye was set as the
/// browser, which must succeed.
fn set_over_managed(text: &str) -> (Fixture, XdgDirs) {
    let (fx, xdg, _target) = managed(text);
    set_browser(&xdg, &wye()).unwrap();
    (fx, xdg)
}

const SAMPLE: &str = "[General]\nColorScheme=BreezeDark\nBrowserApplication=firefox.desktop\nfont=Noto Sans,10\n\n[KDE]\nwidgetStyle=Breeze\n";

// DEF-02
#[test]
fn sets_the_browser_and_returns_the_previous_value() {
    let (fx, xdg) = kde();
    fx.write("home/.config/kdeglobals", SAMPLE);
    assert_eq!(browser(&xdg).as_deref(), Some("firefox.desktop"));
    assert_eq!(replaced(&xdg).as_deref(), Some("firefox.desktop"));
    set_browser(&xdg, &wye()).unwrap();
    assert_eq!(
        read(&xdg),
        SAMPLE.replace("firefox.desktop", "dev.soldunov.wye.desktop"),
        "only the value changed"
    );
    assert_eq!(browser(&xdg).as_deref(), Some("dev.soldunov.wye.desktop"));
}

#[test]
fn creates_the_file_and_group_when_missing() {
    let (_fx, xdg) = kde();
    assert_eq!(replaced(&xdg), None);
    set_browser(&xdg, &wye()).unwrap();
    assert_eq!(
        read(&xdg),
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n"
    );
}

/// The key is appended to `[General]`, leaving later groups alone.
#[test]
fn adds_the_key_to_an_existing_group_without_the_key() {
    let (_fx, xdg) = holding("[General]\nfont=Noto\n\n[KDE]\nx=1\n");
    let expected =
        "[General]\nfont=Noto\nBrowserApplication=dev.soldunov.wye.desktop\n\n[KDE]\nx=1\n";
    assert_eq!(set_wye(&xdg), (None, expected.to_owned()));
}

/// The `[$e]` flag stays on the key and is reported with the replaced value.
#[test]
fn keeps_the_expand_flag_of_an_existing_key() {
    let (_fx, xdg) = holding("[General]\nBrowserApplication[$e]=!/usr/bin/firefox\n");
    assert_eq!(browser(&xdg).as_deref(), Some("!/usr/bin/firefox"));
    let (previous, after) = set_wye(&xdg);
    assert_eq!(previous.as_deref(), Some("[$e]!/usr/bin/firefox"));
    assert_eq!(
        after,
        "[General]\nBrowserApplication[$e]=dev.soldunov.wye.desktop\n"
    );
}

/// DEF-05: restoring a marked value brings back its expand flag.
#[test]
fn def_05_a_restored_value_keeps_its_expand_flag() {
    let (fx, xdg) = kde();
    fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n",
    );
    restore_browser(&xdg, &wye(), Some("[$e]!$HOME/bin/mybrowser")).unwrap();
    assert_eq!(
        read(&xdg),
        "[General]\nBrowserApplication[$e]=!$HOME/bin/mybrowser\n"
    );
}

#[test]
fn setting_twice_is_a_no_op_that_keeps_the_remembered_previous_value() {
    let (fx, xdg) = kde();
    fx.write("home/.config/kdeglobals", SAMPLE);
    set_browser(&xdg, &wye()).unwrap();
    let after_first = read(&xdg);
    assert_eq!(preview(&xdg, &wye()).unwrap(), Plan::Keep);
    set_browser(&xdg, &wye()).unwrap();
    assert_eq!(read(&xdg), after_first);
}

#[test]
fn only_kde_is_touched() {
    let fx = Fixture::new();
    assert_eq!(fx.xdg.current_desktops, vec!["GNOME"]);
    fx.write("home/.config/kdeglobals", SAMPLE);
    set_browser(&fx.xdg, &wye()).unwrap();
    assert_eq!(read(&fx.xdg), SAMPLE);
    let mut mixed = fx.xdg.clone();
    mixed.current_desktops = vec!["ubuntu".into(), "kde".into()];
    assert!(is_kde(&mixed), "the desktop name is matched ignoring case");
    assert!(!is_kde(&fx.xdg));
}

#[test]
fn def_05_what_wye_wrote_on_plasma_is_taken_back_from_another_desktop() {
    let fx = Fixture::new();
    fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=dev.soldunov.wye.desktop\n",
    );
    restore_browser(&fx.xdg, &wye(), Some("firefox.desktop")).unwrap();
    assert_eq!(
        read(&fx.xdg),
        "[General]\nBrowserApplication=firefox.desktop\n"
    );
}

// DEF-05
#[test]
fn restores_the_previous_value() {
    let (fx, xdg) = kde();
    fx.write("home/.config/kdeglobals", SAMPLE);
    let previous = replaced(&xdg);
    set_browser(&xdg, &wye()).unwrap();
    restore_browser(&xdg, &wye(), previous.as_deref()).unwrap();
    assert_eq!(read(&xdg), SAMPLE, "byte for byte as before");
}

#[test]
fn restoring_without_a_previous_value_removes_the_key() {
    let (fx, xdg) = kde();
    fx.write(
        "home/.config/kdeglobals",
        "[General]\nfont=Noto\n\n[KDE]\nx=1\n",
    );
    set_browser(&xdg, &wye()).unwrap();
    restore_browser(&xdg, &wye(), None).unwrap();
    assert_eq!(read(&xdg), "[General]\nfont=Noto\n\n[KDE]\nx=1\n");
    assert_eq!(browser(&xdg), None);
}

#[test]
fn restoring_leaves_a_browser_the_user_chose_since() {
    let (fx, xdg) = kde();
    fx.write("home/.config/kdeglobals", SAMPLE);
    set_browser(&xdg, &wye()).unwrap();
    fx.write(
        "home/.config/kdeglobals",
        &SAMPLE.replace("firefox.desktop", "chromium.desktop"),
    );
    restore_browser(&xdg, &wye(), Some("firefox.desktop")).unwrap();
    assert_eq!(browser(&xdg).as_deref(), Some("chromium.desktop"));

    let (_fx2, empty) = kde();
    restore_browser(&empty, &wye(), None).unwrap();
    assert!(!path(&empty).exists(), "no file, nothing to restore");
}

#[test]
fn other_keys_and_groups_survive_a_round_trip() {
    let (fx, xdg) = kde();
    let original = "# comment\n[General]\nBrowserApplication=a.desktop\nBrowserApplication=b.desktop\n[Other]\nBrowserApplication=keep-me.desktop\n";
    fx.write("home/.config/kdeglobals", original);
    set_browser(&xdg, &wye()).unwrap();
    assert!(read(&xdg).contains("[Other]\nBrowserApplication=keep-me.desktop\n"));
    restore_browser(&xdg, &wye(), Some("a.desktop")).unwrap();
    assert!(read(&xdg).contains("[Other]\nBrowserApplication=keep-me.desktop\n"));
    assert!(read(&xdg).starts_with("# comment\n[General]\nBrowserApplication=a.desktop\n"));
}

/// A symlinked `kdeglobals` naming another browser is refused and untouched.
#[test]
fn a_managed_file_is_not_replaced() {
    let (_fx, xdg, target) = managed(SAMPLE);
    assert!(matches!(
        set_browser(&xdg, &wye()),
        Err(DefaultBrowserError::Managed { .. })
    ));
    assert_eq!(fs::read_to_string(&target).unwrap(), SAMPLE);
    assert!(
        fs::symlink_metadata(path(&xdg))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// DEF-02: with no browser key to override, the managed file is not written.
#[test]
fn def_02_a_managed_file_that_names_no_browser_is_left_to_mimeapps() {
    let (_fx, xdg) = set_over_managed("[General]\nfont=Noto\n");
    assert_eq!(read(&xdg), "[General]\nfont=Noto\n");
}

/// Setting succeeds without a write; restoring would need one and is refused.
#[test]
fn a_managed_file_that_already_names_wye_needs_no_write_to_set_but_cannot_be_restored() {
    let (_fx, xdg) = set_over_managed("[General]\nBrowserApplication=dev.soldunov.wye.desktop\n");
    assert!(matches!(
        restore_browser(&xdg, &wye(), None),
        Err(DefaultBrowserError::Managed { .. })
    ));
}

#[test]
fn def_05_set_and_expand_restore_respect_the_kconfig_writer_lock() {
    let (fx, xdg) = holding(SAMPLE);
    let plan = preview(&xdg, &wye()).unwrap();
    let lock = fx.write("home/.config/kdeglobals.lock", "other writer");
    assert!(
        matches!(apply(&xdg, &wye(), &plan), Err(DefaultBrowserError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock)
    );
    assert_eq!(read(&xdg), SAMPLE);

    let wye_text = SAMPLE.replace("firefox.desktop", "dev.soldunov.wye.desktop");
    fx.write("home/.config/kdeglobals", &wye_text);
    assert!(
        matches!(restore_browser(&xdg, &wye(), Some("[$e]!/bin/firefox")),
        Err(DefaultBrowserError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock)
    );
    assert_eq!(read(&xdg), wye_text);
    fs::remove_file(&lock).unwrap();

    restore_browser(&xdg, &wye(), Some("[$e]!/bin/firefox")).unwrap();
    assert!(read(&xdg).contains("BrowserApplication[$e]=!/bin/firefox"));
    assert!(read(&xdg).contains("ColorScheme=BreezeDark"));
    assert!(!lock.exists());
}

#[test]
fn def_02_an_empty_immutable_setting_leaves_plasma_on_mime_defaults() {
    for text in [
        "[General]\nBrowserApplication[$i]=\n",
        "[General][$i]\nColorScheme=Breeze\n",
        "[$i]\n[General]\nColorScheme=Breeze\n",
    ] {
        let (_fx, xdg) = holding(text);
        set_browser(&xdg, &wye()).unwrap();
        assert_eq!(read(&xdg), text);
        assert!(browser(&xdg).is_none());
    }
}

#[test]
fn def_05_unset_cannot_change_a_wholly_immutable_kconfig_file() {
    let source = "[$i]\n[General]\nBrowserApplication=dev.soldunov.wye.desktop\n";
    let (_fx, xdg) = holding(source);
    assert!(matches!(
        restore_browser(&xdg, &wye(), None),
        Err(DefaultBrowserError::Managed { .. })
    ));
    assert_eq!(read(&xdg), source);
}

#[test]
fn def_02_an_expired_kconfig_lock_can_only_be_replaced_after_its_writer_leaves() {
    let (fx, xdg) = holding(SAMPLE);
    let lock = fx.write("home/.config/kdeglobals.lock", "other writer");
    let writer = OpenOptions::new().write(true).open(&lock).unwrap();
    flock(&writer, FlockOperation::LockExclusive).unwrap();
    let expired = std::time::SystemTime::now() - KCONFIG_STALE_LOCK * 2;
    writer
        .set_times(fs::FileTimes::new().set_modified(expired))
        .unwrap();
    let plan = preview(&xdg, &wye()).unwrap();
    assert!(
        matches!(apply(&xdg, &wye(), &plan), Err(DefaultBrowserError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock)
    );
    drop(writer);

    assert!(apply(&xdg, &wye(), &plan).unwrap());
    assert_eq!(browser(&xdg).as_deref(), Some(wye().as_str()));
    assert!(!lock.exists());
}

/// DEF-02: a lock left by a dead local process is recovered immediately.
#[test]
fn def_02_a_fresh_lock_with_a_dead_local_pid_is_recovered() {
    let (fx, xdg) = kde();
    let lock = fx.write("home/.config/kdeglobals.lock", "2147483647\ngone\n\n\n");
    set_browser(&xdg, &wye()).unwrap();
    assert!(!lock.exists());
    assert_eq!(browser(&xdg).as_deref(), Some(wye().as_str()));
}

/// DEF-03: a higher-level file lock preserves an inherited browser.
#[test]
fn def_03_a_file_lock_preserves_the_value_from_a_lower_layer() {
    let (fx, mut xdg) = kde();
    let managed = fx.write(
        "etc/xdg/kdeglobals",
        "[$i]\n[General]\nColorScheme=Breeze\n",
    );
    fx.write(
        "etc/xdg-low/kdeglobals",
        "[General]\nBrowserApplication=firefox.desktop\n",
    );
    xdg.config_dirs.push(fx.path("etc/xdg-low"));
    assert_eq!(browser(&xdg).as_deref(), Some("firefox.desktop"));
    let refused = set_browser(&xdg, &wye());
    assert!(matches!(refused, Err(DefaultBrowserError::Managed { path }) if path == managed));
    assert!(!path(&xdg).exists());
}

/// DEF-05: an explicitly empty local browser masks the inherited choice.
#[test]
fn def_05_an_explicit_empty_local_browser_still_masks_the_inherited_value() {
    let (fx, xdg) = kde();
    let local = fx.write(
        "home/.config/kdeglobals",
        "[General]\nBrowserApplication=\n",
    );
    fx.write(
        "etc/xdg/kdeglobals",
        "[General]\nBrowserApplication=firefox.desktop\n",
    );
    assert_eq!(browser(&xdg), None);
    let (previous, _) = set_wye(&xdg);
    assert_eq!(previous.as_deref(), Some(""));

    restore_browser(&xdg, &wye(), previous.as_deref()).unwrap();

    assert_eq!(browser(&xdg), None);
    assert_eq!(
        fs::read_to_string(local).unwrap(),
        "[General]\nBrowserApplication=\n"
    );
}
