//! Rules: `TestLink`, `ExportRules`, `ImportRules` (IN-08, DLG-TST, RUL-02).

mod request;
mod trace;
pub(crate) mod transfer;

use wye_api::{Error, json};
use wye_core::Rule;

use super::config::Current;
use super::{Caller, Dict, Result};
use crate::context::{ServiceContext, blocking};

/// Runs `url` with the supplied request `context` against one snapshot from
/// `ctx` and returns a JSON [`wye_api::trace::LinkTrace`] (IN-08, DLG-TST-02).
/// The caller's identity is unused. PIPE-03 expansion runs unless the caller
/// skips it, and SCR-22 script failures only appear in the trace.
///
/// # Errors
///
/// Returns an error when the request context is invalid, the snapshot cannot
/// be loaded, or the trace cannot be generated or encoded.
pub async fn test_link(
    ctx: &ServiceContext,
    _caller: &Caller,
    url: &str,
    context: &Dict,
) -> Result<String> {
    let request = request::from_context(url, context)?;
    let skip_network = request::skip_network(context)?;
    let snapshot = super::config::snapshot(ctx).await?;
    let locale = ctx.environment()?.xdg.locale.clone();
    let hooks = super::link::hooks::LinkHooks::trial(ctx, snapshot.pipeline.config());
    let hooks = if skip_network {
        hooks.without_network()
    } else {
        hooks
    };
    let traced = blocking(move || {
        let catalog = super::inventory::targets::catalog(
            &snapshot.inventory,
            &locale,
            snapshot.pipeline.config(),
            snapshot.pipeline.services(),
        );
        trace::trace(&snapshot, &catalog, &request, hooks.hooks())
    })
    .await?;
    json::encode(&traced)
}

/// `dev.soldunov.wye1.ExportRules` (RUL-02): TOML with rules and scripts.
pub async fn export_rules(ctx: &ServiceContext) -> Result<String> {
    let current = super::config::current(ctx).await?;
    let scripts = transfer::scripts_dir(&current.environment.config);
    let rules = current.config.rules.clone();
    blocking(move || transfer::export(&rules, &scripts)).await?
}

/// `dev.soldunov.wye1.ImportRules` (RUL-02): appends the rules in `text`;
/// returns how many. A failed import leaves no script file behind.
///
/// # Errors
///
/// `InvalidArgs` when `text` has no rule that can be imported, `Failed` when
/// a script cannot be written, and `UpdateConfig`'s errors.
pub async fn import_rules(ctx: &ServiceContext, text: &str) -> Result<u32> {
    let imported = transfer::read(text)?;
    for skipped in &imported.skipped {
        tracing::info!(position = skipped.position, name = ?skipped.name, "rule not imported");
    }
    let current = super::config::current(ctx).await?;
    super::config::check_writable(&current)?;
    let scripts = transfer::scripts_dir(&current.environment.config);
    let existing = current.config.rules.clone();
    let placed = blocking(move || transfer::place(imported.rules, &existing, &scripts)).await??;
    let saved = append(ctx, &current, placed.rules).await;
    if saved.is_err() {
        let written = placed.written;
        blocking(move || transfer::discard(&written)).await?;
    }
    saved
}

/// Save `added` after the rules of `current`; returns how many were added.
///
/// # Errors
///
/// `UpdateConfig`'s errors, `Conflict` when the configuration moved on from
/// `current`.
async fn append(ctx: &ServiceContext, current: &Current, added: Vec<Rule>) -> Result<u32> {
    let count = u32::try_from(added.len()).unwrap_or(u32::MAX);
    let rules: Vec<_> = current.config.rules.iter().cloned().chain(added).collect();
    let rules = serde_json::to_value(&rules)
        .map_err(|error| Error::failed(format!("cannot encode the rules: {error}")))?;
    let patch = serde_json::json!({ "rules": rules });
    super::config::apply_patch(ctx, &patch, current.revision).await?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;
    use crate::api::link::Environment;
    use crate::platform::fake::FakePlatform;

    const FILE: &str = r#"
format = "wye-rules"
version = 1

[[rule]]
name = "GitHub"
target = { picker = true }
url-matchers = [{ kind = "domain", pattern = "github.com" }]
transform = true
script = "export default (url) => url;"
"#;

    #[tokio::test]
    async fn rul02_a_refused_import_leaves_no_script_behind() {
        let home = tempfile::tempdir().expect("temp dir");
        let ctx = ServiceContext::new(FakePlatform::default().platform());
        let root = home.path().to_owned();
        let environment = Environment::from_lookup(move |name| {
            (name == "HOME").then(|| OsString::from(root.clone()))
        })
        .expect("home");
        let config = environment.config.clone();
        ctx.set_environment(environment);
        crate::api::config::current(&ctx).await.expect("loaded");
        std::fs::create_dir_all(config.parent().expect("parent")).expect("dir");
        std::fs::write(&config, "[extras]\nforce-https = true\n").expect("edited");

        let refused = import_rules(&ctx, FILE).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        let script = transfer::scripts_dir(&config).join("rule-1.js");
        assert!(!script.exists(), "no orphan");
    }
}
