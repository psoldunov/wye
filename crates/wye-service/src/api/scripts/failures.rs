//! SCR-22: a script that fails while opening a link is reported once, until
//! the script changes. A key per reported script (its scope and a hash of
//! its text) is kept in the state file (`script-errors-notified`), one per
//! scope, once its notification was delivered.

use wye_api::actions::ScriptScope;

use crate::context::ServiceContext;
use crate::platform::Notification;

/// Keys kept; older ones are forgotten (and may be reported again).
const MAX_REMEMBERED: usize = 64;

/// One failed run, as reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    /// "The global transform script" or "The transform script of rule “X”".
    pub script: String,
    /// The script that failed, as [`key`] writes it.
    pub key: String,
    /// The error, with its line.
    pub message: String,
}

/// What the state file remembers of the script of `scope` holding `source`.
pub(crate) fn key(scope: &str, source: &str) -> String {
    format!("{}{}", prefix(scope), script_hash(scope, source))
}

/// The [`key`] scope of a failure to load the script of `scope`.
pub(crate) fn load_label(scope: &str) -> String {
    format!("load:{scope}")
}

/// How every [`key`] of `scope` begins; a rule ID has no `=`.
fn prefix(scope: &str) -> String {
    format!("{scope}=")
}

/// A stable hash of `scope` and `source` (FNV-1a, 64 bits), so the state
/// file stays valid across Rust versions.
pub(crate) fn script_hash(scope: &str, source: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hash = scope
        .bytes()
        .chain(std::iter::once(0))
        .chain(source.bytes())
        .fold(OFFSET, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        });
    format!("{hash:016x}")
}

/// Notify about `failure` unless this script was already reported. A
/// notification that cannot be shown is not remembered, so the next failing
/// run tries again. Without a state file nothing is notified, since every
/// failure would notify.
pub(crate) async fn report(ctx: &ServiceContext, failure: Failure) {
    let _one_at_a_time = ctx.scripts().reporting.lock().await;
    let key = failure.key.clone();
    let mut first = false;
    let recorded = change_reported(ctx, |keys| {
        if keys.contains(&key) {
            return keys.to_vec();
        }
        first = true;
        remember(keys, &key)
    })
    .await;
    if let Err(error) = recorded {
        tracing::warn!(%error, "cannot record the script failure; not notifying");
        return;
    }
    if !first {
        return;
    }
    let notification = Notification {
        summary: "Transform script failed".to_owned(),
        body: format!(
            "{} failed, so the link opened unchanged: {}",
            failure.script, failure.message
        ),
        ..Notification::default()
    };
    if let Err(error) = ctx.platform().notifier.notify(&notification).await {
        tracing::warn!(%error, "cannot show the script failure");
        let undone = change_reported(ctx, |keys| without(keys, |kept| kept == failure.key)).await;
        if let Err(error) = undone {
            tracing::warn!(%error, "cannot forget the undelivered failure");
        }
    }
}

/// SCR-22: the script of `scope` now holds `text` (`None`: no file), which
/// was read, so a report about any other text of it, or about a failure to
/// load it, no longer silences a later failure.
pub(crate) async fn source_changed(ctx: &ServiceContext, scope: &ScriptScope, text: Option<&str>) {
    let _one_at_a_time = ctx.scripts().reporting.lock().await;
    let scope = scope.to_string();
    let current = text.map(|text| key(&scope, text));
    let ran = prefix(&scope);
    let loaded = prefix(&load_label(&scope));
    let forgotten = change_reported(ctx, |keys| {
        without(keys, |kept| {
            kept.starts_with(&loaded)
                || (kept.starts_with(&ran) && Some(kept) != current.as_deref())
        })
    })
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(%error, "cannot forget the reported script failure");
    }
}

/// Replace the reported keys in the state file with what `change` makes of
/// them.
///
/// # Errors
///
/// `Failed` when the state file cannot be read or written.
async fn change_reported(
    ctx: &ServiceContext,
    change: impl FnOnce(&[String]) -> Vec<String>,
) -> Result<(), wye_api::Error> {
    crate::api::state::update(ctx, |state| {
        Ok(wye_desktop::State {
            script_errors_notified: change(&state.script_errors_notified),
            ..state.clone()
        })
    })
    .await
    .map(drop)
}

/// `keys` except the ones `unwanted` picks.
fn without(keys: &[String], unwanted: impl Fn(&str) -> bool) -> Vec<String> {
    keys.iter().filter(|key| !unwanted(key)).cloned().collect()
}

/// `keys` with `key` as the only one of its scope, newest last, at most
/// [`MAX_REMEMBERED`].
fn remember(keys: &[String], key: &str) -> Vec<String> {
    let scope = key.split_once('=').map_or(key, |(scope, _)| scope);
    let prefix = prefix(scope);
    let others = without(keys, |kept| kept.starts_with(&prefix));
    let skip = (others.len() + 1).saturating_sub(MAX_REMEMBERED);
    others
        .into_iter()
        .skip(skip)
        .chain(std::iter::once(key.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::api::link::Environment;
    use crate::platform::Platform;

    #[tokio::test]
    async fn scr22_an_undelivered_report_is_not_remembered() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = ServiceContext::new(Platform::unavailable());
        let root = home.path().to_owned();
        let environment = Environment::from_lookup(move |name| {
            (name == "HOME").then(|| OsString::from(root.clone()))
        })
        .expect("home");
        ctx.set_environment(environment);
        let failure = Failure {
            script: "The global transform script".to_owned(),
            key: key("global", "broken"),
            message: "nope".to_owned(),
        };
        report(&ctx, failure).await;
        let state = crate::api::state::load(&ctx).await.expect("state");
        assert!(state.script_errors_notified.is_empty(), "tried again later");
    }

    #[tokio::test]
    async fn scr22_a_repaired_script_may_fail_to_load_again() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = ServiceContext::new(Platform::unavailable());
        let root = home.path().to_owned();
        let environment = Environment::from_lookup(move |name| {
            (name == "HOME").then(|| OsString::from(root.clone()))
        })
        .expect("home");
        ctx.set_environment(environment);
        let load = key(&load_label("global"), "not UTF-8");
        let other = key(&load_label("rule:a"), "not UTF-8");
        change_reported(&ctx, |_| vec![load.clone(), other.clone()])
            .await
            .expect("recorded");
        source_changed(&ctx, &ScriptScope::Global, Some("repaired")).await;
        let state = crate::api::state::load(&ctx).await.expect("state");
        assert_eq!(state.script_errors_notified, [other]);
    }

    #[test]
    fn hashes_are_stable_and_depend_on_scope_and_text() {
        assert_eq!(script_hash("global", ""), script_hash("global", ""));
        assert_eq!(script_hash("global", "a").len(), 16);
        assert_ne!(script_hash("global", "a"), script_hash("global", "b"));
        assert_ne!(script_hash("global", "a"), script_hash("rule:x", "a"));
        // Known FNV-1a value, so a change of algorithm is noticed.
        assert_eq!(script_hash("", ""), "af63bd4c8601b7df");
    }

    #[test]
    fn old_keys_are_forgotten() {
        let full: Vec<String> = (0..MAX_REMEMBERED).map(|n| format!("rule:{n}=x")).collect();
        let next = remember(&full, "global=new");
        assert_eq!(next.len(), MAX_REMEMBERED);
        assert_eq!(next.first().map(String::as_str), Some("rule:1=x"));
        assert_eq!(next.last().map(String::as_str), Some("global=new"));
        assert_eq!(remember(&[], "global=a"), ["global=a"]);
    }

    #[test]
    fn scr22_one_report_is_kept_per_script() {
        let first = remember(&[], &key("rule:a", "broken"));
        let both = remember(&first, &key("rule:ab", "broken"));
        let edited = remember(&both, &key("rule:a", "other"));
        assert_eq!(edited, [key("rule:ab", "broken"), key("rule:a", "other")]);
    }
}
