//! Global shortcuts and the tray-menu popup: `GetShortcuts`, `SetShortcut`,
//! `ConfigureShortcuts`, `ToggleMenu` (KEY-40, KEY-41, ADV-05 to ADV-07,
//! TRAY-08).
//!
//! `ToggleMenu` lives here because the toggle-menu shortcut is its main
//! caller; it shows the UI host's popup (decision 4). A shortcut press
//! arrives from the platform's [`ShortcutProvider`] and runs the same code
//! as `ToggleMenu` and `OpenClipboard`.
//!
//! [`ShortcutProvider`]: crate::platform::ShortcutProvider

mod menu;

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Mutex, broadcast::Receiver};
use tokio::task::JoinHandle;
use wye_api::Error;
use wye_api::json;
use wye_api::shortcuts::{
    CLIPBOARD_ALTERNATIVE, CLIPBOARD_PRIMARY, ShortcutBinding, ShortcutMechanism, Shortcuts,
    TOGGLE_MENU,
};
use wye_core::keybinding::KeyBinding;

pub use self::menu::toggle_menu;
use super::{Caller, Result};
use crate::context::ServiceContext;
use crate::platform::shortcuts::{ACTIONS, Preferred, ShortcutAction, action, preferred};
use crate::platform::{BoundShortcut, PendingBind, PlatformError};

/// Current approvals, keyed by action for independent providers and by
/// `None` for the portal's shared batch.
pub(crate) type State = Mutex<BTreeMap<Option<&'static str>, Arc<Batch>>>;

/// The changes awaiting one approval.
pub(crate) type Batch = BTreeMap<&'static str, Provisional>;

/// The provisional trigger for an action and the preference it superseded.
#[derive(Clone, Debug)]
pub(crate) struct Provisional {
    asked: Option<String>,
    previous: Option<String>,
}

/// `dev.soldunov.wye1.GetShortcuts`: JSON [`wye_api::shortcuts::Shortcuts`],
/// one entry per action with the trigger the mechanism reports (KEY-40) and
/// the command to bind by hand (KEY-41).
pub async fn get_shortcuts(ctx: &ServiceContext) -> Result<String> {
    let provider = &ctx.platform().shortcuts;
    let bound = provider
        .bindings()
        .await
        .inspect_err(|error| tracing::debug!(%error, "cannot list the global shortcuts"))
        .unwrap_or_default();
    json::encode(&Shortcuts {
        mechanism: mechanism(provider.mechanism()),
        bindings: ACTIONS
            .iter()
            .map(|action| binding(action, &bound))
            .collect(),
    })
}

/// `dev.soldunov.wye1.SetShortcut`: save `binding` as the preferred trigger
/// of the action `action_id` in `ctx` (ADV-05 to ADV-07) and bind it. An empty binding
/// clears the preference. On the portal the desktop has the last word: a
/// trigger the user chose in its settings stays (KEY-40).
///
/// # Errors
///
/// `InvalidArgs` for an unknown action or a binding Wye cannot read,
/// `Unavailable` without a mechanism (KEY-41), the configuration's errors
/// when it cannot be saved, and the mechanism's when it cannot bind, after
/// which the previous preference is restored. A bind still waiting for the user
/// succeeds provisionally. A refused portal batch restores all its still-current
/// provisional preferences.
pub async fn set_shortcut(ctx: &ServiceContext, action_id: &str, binding: &str) -> Result<()> {
    let action = action(action_id)
        .ok_or_else(|| Error::invalid_args(format!("unknown shortcut action `{action_id}`")))?;
    let stored = stored_binding(binding)?;
    let provider = &ctx.platform().shortcuts;
    if provider.mechanism().is_none() {
        return Err(Error::Unavailable(format!(
            "this session has no global shortcuts; bind `{}` in its settings",
            action.command
        )));
    }
    let mut changes = ctx.shortcuts().lock().await;
    let key = provider
        .accepted_preferences()
        .is_none()
        .then_some(action.id);
    let (saved, revision) = saved_preferences(ctx).await?;
    let mut batch = changes
        .get(&key)
        .map_or_else(Batch::new, |batch| (**batch).clone());
    let previous = batch
        .get(action.id)
        .filter(|change| change.asked.as_ref() == saved.get(action.id))
        .map_or_else(
            || saved.get(action.id).cloned(),
            |change| change.previous.clone(),
        );
    save_preferences(ctx, [(action.id, stored.as_deref())], revision).await?;
    batch.insert(
        action.id,
        Provisional {
            asked: stored.clone(),
            previous,
        },
    );
    changes.remove(&key);
    match provider
        .bind(action.id, stored.as_deref().unwrap_or_default())
        .await
    {
        Ok(None) => {}
        Ok(Some(pending)) => {
            let batch = Arc::new(batch);
            changes.insert(key, Arc::clone(&batch));
            tokio::spawn(settle(ctx.clone(), key, action, pending, batch));
        }
        Err(error) => {
            restore(ctx, &batch).await;
            return Err(Error::from(error));
        }
    }
    Ok(())
}

/// Wait for the desktop's answer to `pending`. Restore `batch` in `ctx`
/// on refusal if it is still the latest under `key`. The initiating
/// `action` identifies the individual binding on non-batch providers (ADV-05).
async fn settle(
    ctx: ServiceContext,
    key: Option<&'static str>,
    action: &'static ShortcutAction,
    pending: PendingBind,
    batch: Arc<Batch>,
) {
    let answer = pending
        .await
        .map_err(|error| PlatformError::Failed(error.to_string()))
        .and_then(|bound| bound);
    let mut changes = ctx.shortcuts().lock().await;
    if !changes
        .get(&key)
        .is_some_and(|latest| Arc::ptr_eq(latest, &batch))
    {
        return;
    }
    changes.remove(&key);
    if let Err(error) = answer {
        tracing::warn!(%error, action = action.id, "the shortcut was refused");
        restore(&ctx, &batch).await;
    }
}

/// Read the saved shortcut preferences and configuration revision in `ctx`.
///
/// # Errors
///
/// When the configuration cannot be read.
async fn saved_preferences(ctx: &ServiceContext) -> Result<(Preferred, u64)> {
    let current = super::config::current(ctx).await?;
    Ok((preferred(&current.config.shortcuts), current.revision))
}

/// Save the shortcut `changes` together in `ctx` at `revision`.
/// A value of `None` clears the preference for its action ID.
///
/// # Errors
///
/// The configuration's errors when it cannot be saved.
async fn save_preferences<'a>(
    ctx: &ServiceContext,
    changes: impl IntoIterator<Item = (&'static str, Option<&'a str>)>,
    revision: u64,
) -> Result<()> {
    let shortcuts: serde_json::Map<String, serde_json::Value> = changes
        .into_iter()
        .map(|(id, trigger)| (id.to_owned(), serde_json::json!(trigger)))
        .collect();
    let patch = serde_json::json!({ "shortcuts": shortcuts });
    super::config::apply_patch(ctx, &patch, revision).await?;
    Ok(())
}

/// Undo a refused `batch` in `ctx`. Restore only unchanged provisional
/// values on disk, but discard every refused trigger from the portal's live
/// preferences. The shortcuts turn stays held through the rebind.
async fn restore(ctx: &ServiceContext, batch: &Batch) {
    let provider = &ctx.platform().shortcuts;
    let accepted = provider.accepted_preferences();
    let overrides: Vec<_> = batch
        .iter()
        .map(|(&id, change)| {
            let previous = accepted
                .as_ref()
                .map_or(change.previous.as_ref(), |prefs| prefs.get(id));
            (id, previous.map(String::as_str))
        })
        .collect();
    let restored = restore_saved_preferences(ctx, batch, &overrides).await;
    let live = if accepted.is_some() {
        &overrides
    } else {
        &restored
    };
    if live.is_empty() {
        return;
    }
    match provider.bind_overrides(live).await {
        Ok(None) => {}
        Ok(Some(pending)) => {
            tokio::spawn(report_restore(pending));
        }
        Err(error) => tracing::warn!(%error, "cannot bind the previous shortcuts again"),
    }
}

/// Apply `overrides` in one revision-checked config write in `ctx` for the
/// actions still saved as asked by `batch`. Return the overrides applied.
async fn restore_saved_preferences<'a>(
    ctx: &ServiceContext,
    batch: &Batch,
    overrides: &[(&'static str, Option<&'a str>)],
) -> Vec<(&'static str, Option<&'a str>)> {
    loop {
        let (saved, revision) = match saved_preferences(ctx).await {
            Ok(saved) => saved,
            Err(error) => {
                tracing::warn!(%error, "cannot read the saved shortcuts");
                return Vec::new();
            }
        };
        let matching: Vec<_> = overrides
            .iter()
            .copied()
            .filter(|(id, _)| {
                batch
                    .get(id)
                    .is_some_and(|change| saved.get(id) == change.asked.as_ref())
            })
            .collect();
        if matching.is_empty() {
            return matching;
        }
        match save_preferences(ctx, matching.iter().copied(), revision).await {
            Ok(()) => return matching,
            Err(Error::Conflict(_)) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot put the saved shortcuts back");
                return Vec::new();
            }
        }
    }
}

/// Log a refused or interrupted rollback bind following `pending`.
async fn report_restore(pending: PendingBind) {
    match pending.await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "cannot bind the previous shortcuts again"),
        Err(error) => tracing::warn!(%error, "the shortcut rollback bind stopped"),
    }
}

/// `dev.soldunov.wye1.ConfigureShortcuts` (KEY-40 "Change…"): the
/// mechanism's own dialog.
///
/// # Errors
///
/// `Unavailable` when the mechanism has none.
pub async fn configure_shortcuts(ctx: &ServiceContext) -> Result<()> {
    ctx.platform()
        .shortcuts
        .configure()
        .await
        .map_err(Error::from)
}

/// The task that runs each shortcut press of the service `ctx`. It listens
/// from the moment this returns, so no press is missed while it starts.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    let presses = ctx.platform().shortcuts.activations();
    vec![tokio::spawn(run_presses(ctx.clone(), presses))]
}

/// Run the action of each of `presses` until the mechanism goes away.
async fn run_presses(ctx: ServiceContext, mut presses: Receiver<String>) {
    loop {
        match presses.recv().await {
            Ok(id) => {
                tokio::spawn(press(ctx.clone(), id));
            }
            Err(RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "global shortcut presses were dropped");
            }
            Err(RecvError::Closed) => return,
        }
    }
}

/// Run the action of the press of shortcut `id` (TRAY-08, IN-03, IN-04).
async fn press(ctx: ServiceContext, id: String) {
    let result = match id.as_str() {
        TOGGLE_MENU => toggle_menu(&ctx).await,
        CLIPBOARD_PRIMARY => {
            super::clipboard::open_clipboard(&ctx, &Caller::default(), false).await
        }
        CLIPBOARD_ALTERNATIVE => {
            super::clipboard::open_clipboard(&ctx, &Caller::default(), true).await
        }
        other => {
            tracing::debug!(id = other, "press of an unknown shortcut");
            return;
        }
    };
    if let Err(error) = result {
        tracing::info!(%error, id, "global shortcut did nothing");
    }
}

/// The wire name of a platform's mechanism. A mechanism other than X11
/// key grabs owns the bindings the way the portal does.
fn mechanism(name: Option<&str>) -> ShortcutMechanism {
    match name {
        None => ShortcutMechanism::None,
        Some(name) if name == ShortcutMechanism::X11.as_str() => ShortcutMechanism::X11,
        Some(_) => ShortcutMechanism::Portal,
    }
}

fn binding(action: &ShortcutAction, bound: &[BoundShortcut]) -> ShortcutBinding {
    ShortcutBinding {
        action: action.id.to_owned(),
        description: action.description.to_owned(),
        trigger: bound
            .iter()
            .find(|shortcut| shortcut.action == action.id)
            .and_then(|shortcut| shortcut.trigger.clone()),
        command: action.command.to_owned(),
    }
}

/// `binding` in the configuration's form (KEY-03), or `None` when empty.
fn stored_binding(binding: &str) -> Result<Option<String>> {
    let binding = binding.trim();
    if binding.is_empty() {
        return Ok(None);
    }
    binding
        .parse::<KeyBinding>()
        .map(|parsed| Some(parsed.stored()))
        .map_err(|error| Error::invalid_args(format!("shortcut `{binding}`: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mechanisms_map_to_their_wire_names() {
        assert_eq!(mechanism(None), ShortcutMechanism::None);
        assert_eq!(mechanism(Some("portal")), ShortcutMechanism::Portal);
        assert_eq!(mechanism(Some("x11")), ShortcutMechanism::X11);
    }

    #[test]
    fn bindings_are_stored_in_canonical_form_key_03() {
        assert_eq!(
            stored_binding(" control+ALT+W ").expect("reads"),
            Some("Ctrl+Alt+w".to_owned())
        );
        assert_eq!(stored_binding("").expect("reads"), None);
        assert!(stored_binding("Hyper+w").is_err());
    }

    #[test]
    fn an_unbound_action_still_names_its_command_key_41() {
        let entry = binding(&ACTIONS[1], &[]);
        assert_eq!(entry.action, CLIPBOARD_PRIMARY);
        assert_eq!(entry.trigger, None);
        assert_eq!(entry.command, "wye clipboard");
    }
}
