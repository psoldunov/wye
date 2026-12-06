//! The configuration on a private bus (SET-06, TRAY-11, KEY-04, GEN-01,
//! risk 16): `GetConfig`, `UpdateConfig` and its errors, `SetPrimary`,
//! `GetDefaults`, reload on file change, and the autostart entry. Skips
//! without `dbus-daemon`.

mod support;

use serde_json::Value;
use support::{ONE, Service, eventually};
use wye_api::Error;

const CONFIG: &str = "config/wye/config.toml";
const AUTOSTART: &str = "config/autostart/dev.soldunov.wye.desktop";

/// Reads the configuration JSON and revision over the bus for `service`.
async fn config_json(service: &Service) -> (Value, u64) {
    let (text, revision) = service.wye().await.get_config().await.expect("GetConfig");
    (serde_json::from_str(&text).expect("JSON"), revision)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_config_returns_the_file_in_its_own_shape() {
    let Some(service) = Service::start("[general]\nlaunch-at-login = false\n").await else {
        return;
    };
    let (config, revision) = config_json(&service).await;
    assert_eq!(config["general"]["launch-at-login"], Value::Bool(false));
    assert!(revision >= 1, "0 is reserved for 'skip the check'");
    assert_eq!(
        service
            .wye()
            .await
            .config_revision()
            .await
            .expect("property"),
        revision
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_update_config_saves_and_bumps_the_revision() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    let (_, before) = config_json(&service).await;
    let after = wye
        .update_config(r#"{"extras": {"force-https": true}}"#, before)
        .await
        .expect("saved");
    assert_eq!(after, before + 1);
    assert!(service.desktop.read(CONFIG).contains("force-https = true"));
    let (config, revision) = config_json(&service).await;
    assert_eq!(config["extras"]["force-https"], Value::Bool(true));
    assert_eq!(revision, after);

    // The same change again writes nothing and keeps the revision.
    assert_eq!(
        wye.update_config(r#"{"extras": {"force-https": true}}"#, 0)
            .await
            .expect("no-op"),
        after
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_a_stale_revision_is_a_conflict() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    let (_, revision) = config_json(&service).await;
    wye.update_config(r#"{"extras": {"force-https": true}}"#, revision)
        .await
        .expect("saved");
    let stale = wye
        .update_config(r#"{"extras": {"force-https": false}}"#, revision)
        .await;
    assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
}

/// A service that restarted does not count its revisions from the start
/// again, so a revision its predecessor handed out is a conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_a_revision_of_the_service_before_is_a_conflict() {
    let Some(before) = Service::start("").await else {
        return;
    };
    let (_, old) = config_json(&before).await;
    drop(before);
    let Some(after) = Service::start("").await else {
        return;
    };
    let (_, fresh) = config_json(&after).await;
    assert!(
        fresh < (1 << 53),
        "the revision fits in a JavaScript integer"
    );
    let stale = after
        .wye()
        .await
        .update_config(r#"{"extras": {"force-https": true}}"#, old)
        .await;
    assert!(matches!(stale, Err(Error::Conflict(_))), "{stale:?}");
}

/// An edit on disk the service has not reloaded yet is never overwritten:
/// a patch against the old revision is a conflict, and the edit stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_an_unseen_edit_on_disk_is_a_conflict() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    let (_, revision) = config_json(&service).await;
    std::fs::write(
        service.desktop.path(CONFIG),
        "[extras]\nforce-https = true\n",
    )
    .expect("edited");
    let refused = wye
        .update_config(r#"{"general": {"launch-at-login": false}}"#, revision)
        .await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    assert!(service.desktop.read(CONFIG).contains("force-https = true"));
    let (config, now) = config_json(&service).await;
    assert_eq!(config["extras"]["force-https"], Value::Bool(true));
    assert!(now > revision);
}

/// Revision 0 skips the check, but still patches the file as it is now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_an_unchecked_patch_keeps_an_unseen_edit() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    config_json(&service).await;
    std::fs::write(
        service.desktop.path(CONFIG),
        "[extras]\nforce-https = true\n",
    )
    .expect("edited");
    wye.update_config(r#"{"general": {"launch-at-login": false}}"#, 0)
        .await
        .expect("saved");
    let text = service.desktop.read(CONFIG);
    assert!(text.contains("force-https = true"), "{text}");
    assert!(text.contains("launch-at-login = false"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_a_symlinked_file_is_read_only() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let store = service.desktop.path("store-config.toml");
    std::fs::write(&store, "[extras]\nforce-https = true\n").expect("written");
    let config = service.desktop.path(CONFIG);
    std::fs::remove_file(&config).expect("removed");
    std::os::unix::fs::symlink(&store, &config).expect("linked");
    // A new environment makes the service read the file again.
    service.ctx.set_environment(service.desktop.environment());

    let refused = service
        .wye()
        .await
        .update_config(r#"{"extras": {"force-https": false}}"#, 0)
        .await;
    assert!(matches!(refused, Err(Error::ReadOnly(_))), "{refused:?}");
    let status = service.status().await;
    assert!(!status.config.writable);
    assert_eq!(
        std::fs::read_to_string(&store).expect("read"),
        "[extras]\nforce-https = true\n",
        "the linked file is untouched"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_a_file_with_unknown_keys_is_not_lossless() {
    let Some(service) = Service::start("surprise = 1\n").await else {
        return;
    };
    let refused = service
        .wye()
        .await
        .update_config(r#"{"extras": {"force-https": true}}"#, 0)
        .await;
    assert!(matches!(refused, Err(Error::NotLossless(_))), "{refused:?}");
    assert_eq!(service.desktop.read(CONFIG), "surprise = 1\n");
    assert!(!service.status().await.config.lossless);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_an_invalid_patch_lists_its_problems() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    let wrong_type = wye
        .update_config(r#"{"general": {"launch-at-login": "yes"}}"#, 0)
        .await;
    assert!(
        matches!(wrong_type, Err(Error::InvalidArgs(_))),
        "{wrong_type:?}"
    );
    let not_json = wye.update_config("{", 0).await;
    assert!(
        matches!(not_json, Err(Error::InvalidArgs(_))),
        "{not_json:?}"
    );
    let default_primary = wye.set_primary(r#"{"default": true}"#).await;
    let Err(Error::InvalidArgs(message)) = default_primary else {
        panic!("accepted Default as the primary browser: {default_primary:?}");
    };
    assert!(message.contains("browsers.primary"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tray11_set_primary_replaces_the_target() {
    let Some(service) = Service::start("").await else {
        return;
    };
    service
        .wye()
        .await
        .set_primary(&format!(r#"{{"app": "{ONE}"}}"#))
        .await
        .expect("set");
    let (config, _) = config_json(&service).await;
    assert_eq!(
        config["browsers"]["primary"],
        serde_json::json!({"app": ONE})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn key04_get_defaults_returns_one_section() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye = service.wye().await;
    let keys: Value =
        serde_json::from_str(&wye.get_defaults("picker.keys").await.expect("defaults"))
            .expect("JSON");
    assert!(keys.get("open").is_some(), "{keys}");
    let unknown = wye.get_defaults("nowhere").await;
    assert!(matches!(unknown, Err(Error::InvalidArgs(_))), "{unknown:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_an_edited_file_is_reloaded() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let (_, before) = config_json(&service).await;
    service
        .desktop
        .replace(CONFIG, "[extras]\nforce-https = true\n");
    eventually("the edited file is reloaded", || async {
        let (config, revision) = config_json(&service).await;
        revision > before && config["extras"]["force-https"] == Value::Bool(true)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn risk16_a_broken_file_keeps_the_last_good_configuration() {
    let Some(service) = Service::start("[extras]\nforce-https = true\n").await else {
        return;
    };
    let (_, before) = config_json(&service).await;
    service.desktop.replace(CONFIG, "[extras\n");
    eventually("the error is reported", || async {
        service.status().await.config.error.is_some()
    })
    .await;
    let (config, revision) = config_json(&service).await;
    assert!(revision > before);
    assert_eq!(config["extras"]["force-https"], Value::Bool(true));
    eventually("the broken configuration warning is sent", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;
    let shown = service.fakes.notifier.shown();
    assert_eq!(shown.len(), 1, "one notification: {shown:?}");
    assert!(shown[0].summary.contains("configuration"));
    // Saving now would overwrite what the user is editing.
    let refused = service.wye().await.update_config("{}", 0).await;
    assert!(matches!(refused, Err(Error::NotLossless(_))), "{refused:?}");
}

/// SET-06: repairing the config reloads it while the earlier warning awaits its reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set06_a_pending_warning_does_not_block_reloading_a_repaired_config() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let (_, before) = config_json(&service).await;
    let release = service.fakes.notifier.hold_next_reply();
    service.desktop.replace(CONFIG, "[extras\n");
    eventually("Notify called for the broken config", || async {
        !service.fakes.notifier.shown().is_empty()
    })
    .await;
    service
        .desktop
        .replace(CONFIG, "[extras]\nforce-https = true\n");
    eventually("repaired config loaded", || async {
        let (config, revision) = config_json(&service).await;
        revision > before && config["extras"]["force-https"] == Value::Bool(true)
    })
    .await;
    assert!(release.send(Ok(())).is_ok(), "Notify had not replied");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gen01_launch_at_login_follows_the_setting() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let wye_path = service.desktop.path("bin/wye");
    service.ctx.set_wye_executable(wye_path.clone());
    let wye = service.wye().await;
    wye.update_config(r#"{"general": {"launch-at-login": true}}"#, 0)
        .await
        .expect("saved");
    let entry = service.desktop.read(AUTOSTART);
    assert!(
        entry.contains(&format!("Exec={} service --activate", wye_path.display())),
        "{entry}"
    );
    wye.update_config(r#"{"general": {"launch-at-login": false}}"#, 0)
        .await
        .expect("saved");
    assert!(!service.desktop.path(AUTOSTART).exists());
}

/// GEN-01: while login start is managed outside Wye (`WYE_LOGIN_MANAGED`)
/// the autostart entry is never written; an entry Wye wrote itself is
/// removed, anything else stays; `Status` says who starts Wye.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gen01_managed_login_start_leaves_only_foreign_autostart_entries() {
    let Some(service) = Service::start("").await else {
        return;
    };
    let status = service.status().await;
    assert!(!status.login_managed && !status.login_managed_on);
    let wye_path = service.desktop.path("bin/wye");
    service.ctx.set_wye_executable(wye_path.clone());
    let wye = service.wye().await;
    wye.update_config(r#"{"general": {"launch-at-login": true}}"#, 0)
        .await
        .expect("saved");
    assert!(service.desktop.path(AUTOSTART).exists(), "Wye's own entry");

    service.ctx.set_login_managed(Some(false));
    wye.update_config(r#"{"general": {"launch-at-login": false}}"#, 0)
        .await
        .expect("saved");
    assert!(
        !service.desktop.path(AUTOSTART).exists(),
        "Wye's entry removed"
    );
    let status = service.status().await;
    assert!(status.login_managed && !status.login_managed_on);

    service.ctx.set_login_managed(Some(true));
    wye.update_config(r#"{"general": {"launch-at-login": true}}"#, 0)
        .await
        .expect("saved");
    assert!(!service.desktop.path(AUTOSTART).exists(), "never written");
    assert!(service.status().await.login_managed_on);

    let entry = service.desktop.path(AUTOSTART);
    std::fs::create_dir_all(entry.parent().expect("parent")).expect("dir");
    std::fs::write(&entry, "[Desktop Entry]\nExec=/usr/bin/other\n").expect("written");
    wye.update_config(r#"{"general": {"launch-at-login": false}}"#, 0)
        .await
        .expect("saved");
    assert!(entry.exists(), "not Wye's, so not removed");
}
