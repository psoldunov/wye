//! Transform scripts: `GetScript`, `SetScript`, `RunScript` and the
//! `ScriptFileChanged` signal (SCR-01 to SCR-09, SCR-20 to SCR-23), and the
//! pipeline's [`Transformer`](wye_core::Transformer) (PIPE-05, PIPE-14).
//!
//! Scripts are files next to `config.toml` ([`files`]); the engine is
//! `wye-script`. The link path gets its transformer from [`transformer`].

mod failures;
mod files;
mod source;
mod trial;
mod watch;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use tokio::sync::watch::Sender;
use tokio::task::JoinHandle;
use wye_api::actions::ScriptScope;
use wye_api::scripts::ScriptRun;
use wye_api::{Error, json};
use wye_script::ScriptTransformer;

pub(crate) use self::files::ScriptFiles;
use self::source::FileScripts;
use super::{Dict, Result};
use crate::context::{ServiceContext, blocking};
use crate::platform::Platform;

/// The pipeline's script hook: `transform.js` and `rules/<id>.js`, read
/// for every run.
pub(crate) type Scripts = ScriptTransformer<FileScripts>;

/// What this topic keeps between calls.
#[derive(Debug, Default)]
pub struct State {
    /// Hash of each script file's text as the watcher last saw it or
    /// `SetScript` wrote it, so only changes made elsewhere are announced
    /// (SCR-08). A scope without a file has no entry.
    seen: Mutex<HashMap<ScriptScope, String>>,
    /// Held while a script is written, and while the watcher reads and
    /// compares one, so it never sees a write that is not recorded yet.
    comparing: tokio::sync::Mutex<()>,
    /// Set once the file watcher runs.
    watching: OnceLock<()>,
    /// The configuration file whose scripts the watcher has read, so that it
    /// notices later edits.
    baselined: Sender<Option<PathBuf>>,
    /// SCR-22 reports in progress, keyed by scope and source hash.
    reporting: Mutex<HashSet<String>>,
}

impl State {
    /// An empty state; the platform is not needed.
    pub(crate) fn new(_platform: &Platform) -> Self {
        Self::default()
    }

    /// The record of what each script held.
    fn seen(&self) -> MutexGuard<'_, HashMap<ScriptScope, String>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Record `text` as `scope`'s current text (`None`: no file, which drops
    /// the entry); true when it differs from what was recorded before.
    fn saw(&self, scope: &ScriptScope, text: Option<&str>) -> bool {
        let Some(text) = text else {
            return self.seen().remove(scope).is_some();
        };
        let hash = failures::script_hash("", text);
        self.seen().insert(scope.clone(), hash.clone()) != Some(hash)
    }

    /// The scripts that had a file when last seen.
    fn known(&self) -> Vec<ScriptScope> {
        self.seen().keys().cloned().collect()
    }

    /// The watcher now notices edits to the scripts beside `config`, or
    /// cannot watch them at all.
    fn ready(&self, config: &Path) {
        self.baselined.send_replace(Some(config.to_path_buf()));
    }

    /// Resolves once [`State::ready`] named `config`. A script read after
    /// this and edited later is announced (SCR-08); one edited before the
    /// watcher's first read would pass for what was there all along, so there
    /// is no time limit: the watcher names the file on every path, a failure
    /// to watch included.
    async fn until_ready(&self, config: &Path) {
        let mut baselined = self.baselined.subscribe();
        let _closed = baselined
            .wait_for(|done| done.as_deref() == Some(config))
            .await;
    }

    /// Replace the record with the texts in `present`.
    fn reset(&self, present: &[(ScriptScope, String)]) {
        *self.seen() = present
            .iter()
            .map(|(scope, text)| (scope.clone(), failures::script_hash("", text)))
            .collect();
    }
}

/// Background work of this topic: the script-file watcher (SCR-08). Empty
/// when it already runs; the first `GetScript` or `SetScript` also starts
/// it.
pub(crate) fn spawn_tasks(ctx: &ServiceContext) -> Vec<JoinHandle<()>> {
    start_watching(ctx).into_iter().collect()
}

/// Start the watcher once; `None` when it already runs.
fn start_watching(ctx: &ServiceContext) -> Option<JoinHandle<()>> {
    ctx.scripts().watching.set(()).ok()?;
    Some(tokio::spawn(watch::run(ctx.clone())))
}

/// The transformer for the link path, over the current environment's
/// script files; `None` without a home directory. Failures notify once per
/// script (SCR-22).
pub(crate) fn transformer(ctx: &ServiceContext) -> Option<Scripts> {
    let files = script_files(ctx).ok()?;
    Some(ScriptTransformer::new(FileScripts::new(ctx, files)))
}

/// The transformer for routing without the service (`wye open` when no
/// service answers): the scripts next to `config_file`; failures are only
/// logged, since notifying them once (SCR-22) needs the service.
pub(crate) fn offline_transformer(config_file: &std::path::Path) -> Scripts {
    ScriptTransformer::new(FileScripts::offline(ScriptFiles::beside(config_file)))
}

/// [`transformer`] for `TestLink` (IN-08): nothing is notified.
pub(crate) fn trial_transformer(ctx: &ServiceContext) -> Option<Scripts> {
    let scripts = transformer(ctx)?;
    Some(ScriptTransformer::new(scripts.sources().clone().quiet()))
}

/// The script files of the current environment.
fn script_files(ctx: &ServiceContext) -> Result<ScriptFiles> {
    Ok(ScriptFiles::beside(&ctx.environment()?.config))
}

/// The configuration file of `ctx`'s environment once the watcher has read
/// the scripts beside it. An environment that changes meanwhile is waited for
/// instead, since the watcher gave up on the old one.
///
/// # Errors
///
/// `Failed` without an environment.
async fn watched_config(ctx: &ServiceContext) -> Result<PathBuf> {
    let mut environments = ctx.environment_changes();
    loop {
        environments.mark_unchanged();
        let config = ctx.environment()?.config.clone();
        tokio::select! {
            () = ctx.scripts().until_ready(&config) => return Ok(config),
            Ok(()) = environments.changed() => {}
        }
    }
}

/// The scope `scope` names.
fn parse_scope(scope: &str) -> Result<ScriptScope> {
    scope
        .parse()
        .map_err(|error: wye_api::UnknownValue| Error::invalid_args(error.to_string()))
}

/// `dev.soldunov.wye1.GetScript`: the script's text; a missing or empty
/// file answers the template (SCR-03).
///
/// # Errors
///
/// `InvalidArgs` for an unknown scope, `Failed` when the file cannot be
/// read.
pub async fn get_script(ctx: &ServiceContext, scope: &str) -> Result<String> {
    let scope = parse_scope(scope)?;
    ctx.environment()?;
    start_watching(ctx);
    let files = ScriptFiles::beside(&watched_config(ctx).await?);
    let text = blocking(move || files.read(&scope)).await??;
    Ok(text
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| wye_script::TEMPLATE.to_owned()))
}

/// `dev.soldunov.wye1.ScriptExists` (SCR-09): whether the scope's file
/// holds more than whitespace, so turning a transform on can open the
/// editor for a script that is still empty.
///
/// # Errors
///
/// `InvalidArgs` for an unknown scope, `Failed` when the file cannot be
/// read.
pub async fn script_exists(ctx: &ServiceContext, scope: &str) -> Result<bool> {
    let scope = parse_scope(scope)?;
    let files = script_files(ctx)?;
    let text = blocking(move || files.read(&scope)).await??;
    Ok(text.is_some_and(|text| !text.trim().is_empty()))
}

/// `dev.soldunov.wye1.SetScript`: save atomically; `ScriptSyntax` when it
/// does not compile (SCR-07).
///
/// # Errors
///
/// `InvalidArgs` for an unknown scope, `ScriptSyntax` (`line:column: text`),
/// `Failed` when the file cannot be written.
pub async fn set_script(ctx: &ServiceContext, scope: &str, source: &str) -> Result<()> {
    let scope = parse_scope(scope)?;
    let files = script_files(ctx)?;
    start_watching(ctx);
    let text = source.to_owned();
    let checked = text.clone();
    blocking(move || wye_script::check(&checked))
        .await?
        .map_err(|error| Error::ScriptSyntax(error.to_string()))?;
    let comparing = ctx.scripts().comparing.lock().await;
    let writing = scope.clone();
    let saved = text.clone();
    blocking(move || files.write(&writing, &saved)).await??;
    let changed = ctx.scripts().saw(&scope, Some(&text));
    if changed {
        failures::source_changed(ctx, &scope, Some(&text)).await;
    }
    drop(comparing);
    tracing::info!(%scope, "script saved");
    Ok(())
}

/// `dev.soldunov.wye1.RunScript` (SCR-04): JSON
/// [`wye_api::scripts::ScriptRun`]. A script that fails is an answer with
/// `ok: false`, not a D-Bus error.
///
/// # Errors
///
/// `InvalidArgs` for a link that does not parse or a bad context value.
pub async fn run_script(
    _ctx: &ServiceContext,
    source: &str,
    url: &str,
    context: &Dict,
) -> Result<String> {
    let (url, input) = trial::input(url, context)?;
    let source = source.to_owned();
    let answer = blocking(move || {
        let run = wye_script::run(&source, &url, &input);
        for line in &run.logs {
            tracing::info!(script = "editor", "console.log: {line}");
        }
        let compile_error = run.result.is_err() && wye_script::check(&source).is_err();
        ScriptRun {
            compile_error,
            ..trial::answer(&url, run)
        }
    })
    .await?;
    json::encode(&answer)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::api::link::Environment;
    use crate::platform::fake::FakePlatform;

    /// A service context over a temporary `home` with no watcher, so the
    /// test sees only what the calls record.
    fn unwatched(home: &std::path::Path) -> ServiceContext {
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let root = home.to_owned();
        let environment = Environment::from_lookup(move |name| {
            (name == "HOME").then(|| OsString::from(root.clone()))
        })
        .expect("home");
        let config = environment.config.clone();
        ctx.set_environment(environment);
        ctx.scripts().watching.set(()).expect("not started");
        ctx.scripts().ready(&config);
        ctx
    }

    #[tokio::test(start_paused = true)]
    async fn scr08_a_read_waits_for_a_slow_watcher() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = unwatched(home.path());
        let config = ctx.environment().expect("environment").config.clone();
        ctx.scripts().baselined.send_replace(None);
        let read = get_script(&ctx, "global");
        tokio::pin!(read);
        let early = tokio::time::timeout(std::time::Duration::from_secs(3600), &mut read).await;
        assert!(early.is_err(), "read before the watcher's baseline");
        ctx.scripts().ready(&config);
        read.await.expect("the template");
    }

    #[tokio::test]
    async fn scr08_reading_a_script_does_not_hide_an_outside_edit() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = unwatched(home.path());
        let scope = ScriptScope::Global;
        set_script(&ctx, "global", wye_script::TEMPLATE)
            .await
            .expect("saved");
        let edited = "export default function transform() {}\n";
        script_files(&ctx)
            .expect("files")
            .write(&scope, edited)
            .expect("edited outside");
        get_script(&ctx, "global").await.expect("read");
        assert!(ctx.scripts().saw(&scope, Some(edited)), "still news");
    }

    #[tokio::test]
    async fn scr08_missing_scripts_are_not_remembered() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = unwatched(home.path());
        get_script(&ctx, "rule:gone").await.expect("the template");
        assert_eq!(
            ctx.scripts().known(),
            [] as [wye_api::actions::ScriptScope; 0]
        );
        let scope = ScriptScope::Rule("gone".to_owned());
        assert!(ctx.scripts().saw(&scope, Some("x")));
        assert!(ctx.scripts().saw(&scope, None), "the removal is news once");
        assert!(!ctx.scripts().saw(&scope, None));
        assert_eq!(
            ctx.scripts().known(),
            [] as [wye_api::actions::ScriptScope; 0]
        );
    }
}
