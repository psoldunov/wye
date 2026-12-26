//! Writing and deleting the host manifests of every detected browser
//! (BEXT-04), through `wye_desktop::native_messaging`: `wye extension
//! install|remove` and `wye-native-host --install|--remove` both run it.
//!
//! The service writes the manifests itself at every start; `remove`
//! records `extension-host-removed` in the state file so it stops, and
//! `install` clears it again. Both hold the state lock across the flag and
//! the manifests, so a service refresh never interleaves with them.

use std::io::{self, Write};
use std::path::Path;

use wye_desktop::native_messaging::{self, Manifest, NativeMessagingError, Outcome};
use wye_desktop::state::{State, StateLock};
use wye_desktop::xdg::XdgDirs;

const UNSUPPORTED: &str =
    "Flatpak and Snap browsers are not supported: their sandbox cannot start the host.";

const OPTED_OUT: &str =
    "Wye will not write them again when it starts, until `wye extension install`.";

/// Write a manifest naming the host for every browser found, list them on
/// `out`, and let the service keep them current again (the state file at
/// `state`).
///
/// # Errors
///
/// If locking, locating the host next to `current_exe` or on the search
/// path, reading or saving the state, or writing the report fails.
/// Browser manifest failures keep the opt-in and report completed work.
pub fn install(
    out: &mut impl Write,
    xdg: &XdgDirs,
    state: &Path,
    current_exe: Option<&Path>,
) -> Result<(), String> {
    let lock = StateLock::acquire(state).map_err(|error| error.to_string())?;
    let host = native_messaging::find_host(xdg, current_exe).ok_or_else(|| {
        format!(
            "cannot find {} on PATH or next to this program",
            native_messaging::HOST_PROGRAM
        )
    })?;
    set_removed(&lock, false)?;
    let (written, failure) = match native_messaging::install(xdg, &host) {
        Ok(written) => (written, None),
        Err(NativeMessagingError::Unwritten { done, failed }) => {
            (done, Some(format!("cannot write {failed}")))
        }
        Err(error) => return Err(error.to_string()),
    };
    drop(lock);
    if failure.is_none() || !written.is_empty() {
        report(out, &written, "No supported browser was found.")
            .map_err(|error| io_error(&error))?;
    }
    writeln!(out, "{UNSUPPORTED}").map_err(|error| io_error(&error))?;
    failure.map_or(Ok(()), Err)
}

/// Record the refresh opt-out at `state`, remove Wye's manifests in `xdg`,
/// and list completed removals and skipped symlinks on `out` (BEXT-04).
///
/// # Errors
///
/// If the state file cannot be updated, the report cannot be written, or
/// any manifest could not be deleted. A partial removal keeps the opt-out.
pub fn remove(out: &mut impl Write, xdg: &XdgDirs, state: &Path) -> Result<(), String> {
    let lock = StateLock::acquire(state).map_err(|error| error.to_string())?;
    set_removed(&lock, true)?;
    let (removed, failure) = match native_messaging::remove(xdg) {
        Ok(removed) => (removed, None),
        Err(NativeMessagingError::Unremoved { done, failed }) => {
            (done, Some(format!("cannot remove {failed}")))
        }
        Err(error) => return Err(error.to_string()),
    };
    drop(lock);
    if failure.is_none() || !removed.is_empty() {
        report(out, &removed, "No manifest was installed.").map_err(|error| io_error(&error))?;
    }
    writeln!(out, "{OPTED_OUT}").map_err(|error| io_error(&error))?;
    failure.map_or(Ok(()), Err)
}

/// Record whether the user removed the manifests (BEXT-04) through `lock`,
/// which the caller holds across the manifest changes too. The state file is
/// only written when `removed` changes it. An unreadable file is an error and
/// is left as it is.
fn set_removed(lock: &StateLock, removed: bool) -> Result<(), String> {
    let current = lock.load().map_err(|error| error.to_string())?;
    if current.extension_host_removed == removed {
        return Ok(());
    }
    lock.save(&State {
        extension_host_removed: removed,
        ..current
    })
    .map_err(|error| error.to_string())
}

/// Writes one line on `out` per manifest in `manifests`, or writes `none`
/// when there are no outcomes to report.
///
/// # Errors
///
/// Returns any output write error.
fn report(out: &mut impl Write, manifests: &[Manifest], none: &str) -> io::Result<()> {
    if manifests.is_empty() {
        return writeln!(out, "{none}");
    }
    manifests.iter().try_for_each(|manifest| {
        let browser = manifest.browser;
        let path = manifest.path.display();
        match manifest.outcome {
            Outcome::Written | Outcome::Current => writeln!(out, "Installed for {browser}: {path}"),
            Outcome::Removed => writeln!(out, "Removed for {browser}: {path}"),
            Outcome::Symlink => writeln!(
                out,
                "Left alone for {browser} (a symlink, managed elsewhere): {path}"
            ),
            Outcome::ReadOnly => writeln!(
                out,
                "Left alone for {browser} (read-only, managed elsewhere): {path}"
            ),
        }
    })
}

fn io_error(error: &io::Error) -> String {
    format!("cannot write the report: {error}")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use wye_desktop::xdg::Locale;

    use super::*;

    /// An executable host in `root/bin`.
    fn host(root: &Path) {
        fs::create_dir_all(root.join("bin")).expect("bin");
        let host = root.join("bin/wye-native-host");
        fs::write(&host, "").expect("host");
        fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).expect("executable");
    }

    /// Writes `state` to the state file `path`.
    fn save(path: &Path, state: &State) {
        let lock = StateLock::acquire(path).expect("locked");
        lock.save(state).expect("saved");
    }

    /// Records in the state file `path` that the user removed the manifests.
    fn opt_out(path: &Path) {
        let state = State {
            extension_host_removed: true,
            ..State::default()
        };
        save(path, &state);
    }

    /// XDG directories under `root`, with `root/bin` as the search path.
    fn xdg(root: &Path) -> XdgDirs {
        let home = root.join("home");
        XdgDirs {
            config_home: home.join(".config"),
            config_dirs: Vec::new(),
            data_home: home.join(".local/share"),
            data_dirs: Vec::new(),
            current_desktops: Vec::new(),
            search_path: vec![root.join("bin")],
            locale: Locale::none(),
            home,
        }
    }

    #[test]
    fn remove_reports_partial_failure_and_keeps_the_opt_out_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        fs::create_dir_all(xdg.home.join(".mozilla")).expect("firefox");
        let state = root.path().join("state/wye/state.toml");
        install(&mut Vec::new(), &xdg, &state, None).expect("installed");
        let blocked = xdg
            .config_home
            .join("chromium/NativeMessagingHosts/dev.soldunov.wye.json");
        fs::create_dir_all(&blocked).expect("directory in place of manifest");
        let firefox = xdg.home.join(".mozilla/native-messaging-hosts");
        let other = firefox.join("another-host.json");
        fs::write(&other, "{}").expect("unrelated manifest");

        let mut out = Vec::new();
        let error = remove(&mut out, &xdg, &state).expect_err("partial removal");

        assert!(error.contains(&blocked.display().to_string()), "{error}");
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(text.contains("Removed for Firefox: "), "{text}");
        assert!(text.contains(OPTED_OUT), "{text}");
        assert!(!firefox.join("dev.soldunov.wye.json").exists());
        assert_eq!(fs::read_to_string(other).expect("kept manifest"), "{}");
        assert!(blocked.is_dir());
        assert!(State::load(&state).expect("loads").extension_host_removed);
    }

    #[test]
    fn install_and_remove_report_each_browser_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        fs::create_dir_all(xdg.home.join(".mozilla/firefox")).expect("firefox");
        host(root.path());

        let state = root.path().join("state/wye/state.toml");

        let mut out = Vec::new();
        install(&mut out, &xdg, &state, None).expect("installed");
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(text.starts_with("Installed for Firefox: "), "{text}");
        assert!(text.contains("Flatpak"));
        assert!(!state.exists(), "nothing to record");
        let manifest = xdg
            .home
            .join(".mozilla/native-messaging-hosts/dev.soldunov.wye.json");
        let written = fs::read_to_string(&manifest).expect("manifest");
        assert!(
            written.contains(
                &root
                    .path()
                    .join("bin/wye-native-host")
                    .display()
                    .to_string()
            )
        );

        let mut out = Vec::new();
        remove(&mut out, &xdg, &state).expect("removed");
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(text.starts_with("Removed for Firefox"), "{text}");
        assert!(text.contains("wye extension install"), "{text}");
        assert!(!manifest.exists());
    }

    /// A symlinked manifest is reported as left alone, not as installed or
    /// removed, and survives both (BEXT-04).
    #[test]
    fn a_symlinked_manifest_is_reported_left_alone_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        let hosts = xdg.home.join(".mozilla/native-messaging-hosts");
        fs::create_dir_all(&hosts).expect("hosts");
        let target = root.path().join("managed.json");
        fs::write(&target, "{}").expect("target");
        let link = hosts.join("dev.soldunov.wye.json");
        std::os::unix::fs::symlink(&target, &link).expect("linked");
        let state = root.path().join("state/wye/state.toml");
        let expected = format!(
            "Left alone for Firefox (a symlink, managed elsewhere): {}\n",
            link.display()
        );

        let mut out = Vec::new();
        install(&mut out, &xdg, &state, None).expect("installed");
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(text.starts_with(&expected), "{text}");

        let mut out = Vec::new();
        remove(&mut out, &xdg, &state).expect("removed");
        let text = String::from_utf8(out).expect("UTF-8");
        assert!(text.starts_with(&expected), "{text}");
        assert!(
            fs::symlink_metadata(&link)
                .expect("still there")
                .file_type()
                .is_symlink()
        );
    }

    /// `remove` opts out of the manifests the service writes at start, and
    /// the opt-out survives restarts until `install` (BEXT-04).
    #[test]
    fn remove_opts_out_and_install_opts_back_in_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        let state = root.path().join("state/wye/state.toml");
        let kept = State {
            onboarding_done: true,
            ..State::default()
        };
        save(&state, &kept);

        remove(&mut Vec::new(), &xdg, &state).expect("removed");
        let removed = State::load(&state).expect("loads");
        assert!(removed.extension_host_removed);
        assert!(removed.onboarding_done, "other keys are kept");

        install(&mut Vec::new(), &xdg, &state, None).expect("installed");
        assert_eq!(State::load(&state).expect("loads"), kept);
    }

    #[test]
    fn install_requires_the_state_lock_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        let firefox = xdg.home.join(".mozilla");
        fs::create_dir_all(&firefox).expect("firefox");
        let state = root.path().join("state.toml");
        fs::create_dir(root.path().join("state.toml.lock")).expect("block lock acquisition");

        let error = install(&mut Vec::new(), &xdg, &state, None).expect_err("lock failed");

        assert!(error.contains("cannot lock"), "{error}");
        assert!(!firefox.join("native-messaging-hosts").exists());
    }

    #[test]
    fn install_leaves_manifests_alone_when_state_cannot_be_updated_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        let firefox = xdg.home.join(".mozilla");
        let hosts = firefox.join("native-messaging-hosts");
        fs::create_dir_all(&hosts).expect("firefox hosts");
        let manifest = hosts.join("dev.soldunov.wye.json");
        let original = r#"{"path": "/previous/wye-native-host"}"#;
        fs::write(&manifest, original).expect("previous manifest");
        let state = root.path().join("state.toml");

        fs::write(&state, "[").expect("invalid state");
        let error = install(&mut Vec::new(), &xdg, &state, None).expect_err("invalid state");
        assert!(error.contains("not a valid state file"), "{error}");
        assert_eq!(
            fs::read_to_string(&manifest).expect("kept manifest"),
            original
        );

        fs::remove_file(&state).expect("remove fixture state");
        let managed = root.path().join("managed.toml");
        opt_out(&managed);
        std::os::unix::fs::symlink(&managed, &state).expect("managed state");
        let error = install(&mut Vec::new(), &xdg, &state, None).expect_err("managed state");
        assert!(error.contains("cannot write"), "{error}");
        assert_eq!(
            fs::read_to_string(manifest).expect("kept manifest"),
            original
        );
        assert!(
            State::load(&state)
                .expect("kept preference")
                .extension_host_removed
        );
    }

    #[test]
    fn install_reports_partial_writes_and_keeps_the_opt_in_bext_04() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        host(root.path());
        let blocked = xdg
            .config_home
            .join("chromium/NativeMessagingHosts/dev.soldunov.wye.json");
        fs::create_dir_all(&blocked).expect("directory in place of manifest");
        let firefox = xdg.home.join(".mozilla");
        fs::create_dir_all(&firefox).expect("firefox");
        let state = root.path().join("state.toml");
        opt_out(&state);

        let mut out = Vec::new();
        let error = install(&mut out, &xdg, &state, None).expect_err("partial install");

        assert!(error.contains(&blocked.display().to_string()), "{error}");
        let report = String::from_utf8(out).expect("UTF-8");
        assert!(report.contains("Installed for Firefox: "), "{report}");
        assert!(
            firefox
                .join("native-messaging-hosts/dev.soldunov.wye.json")
                .is_file()
        );
        assert!(!State::load(&state).expect("loads").extension_host_removed);
    }

    #[test]
    fn without_the_host_nothing_is_written() {
        let root = tempfile::tempdir().expect("temp dir");
        let xdg = xdg(root.path());
        let state = root.path().join("state.toml");
        opt_out(&state);
        let error = install(&mut Vec::new(), &xdg, &state, None).expect_err("no host");
        assert!(error.contains("wye-native-host"));
        assert!(
            State::load(&state).expect("loads").extension_host_removed,
            "a failed install keeps the opt-out"
        );
    }
}
