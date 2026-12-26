//! `wye-ui --self-test [SURFACE] --snapshots DIR`: the self-test, one case at
//! a time, saving a PNG of every visible window after each case.
//!
//! A dev tool, not a gate: the child renders with the software Quick backend
//! (grabs come back empty on the offscreen platform otherwise) and the
//! desktop's platform theme, and its Qt warnings are ignored. Each case's
//! files are named `<surface>-<NN>-<slug>.png`, plus `-w<M>` for the second
//! and later windows (`cpp/wye_shim.cpp`, `saveWindowSnapshots`).

use std::path::Path;

use wye_ui_model::snapshot_name;

use crate::surface::Surface;

use super::fixtures::Case;

/// How long a snapshot child may take: every case waits for its render.
pub const TIMEOUT_SECS: u64 = 300;

/// The platform theme a snapshot child uses unless `QT_QPA_PLATFORMTHEME`
/// names another: the desktop's colour scheme, fonts and icon theme
/// (`kdeglobals`), as in a real session.
const DEFAULT_THEME: &str = "kde";

/// Plugin directories searched before `QT_PLUGIN_PATH` in a snapshot child.
/// The dev shell sets it to its own `plasma-integration`: the desktop's copy
/// of the `kde` theme is usually built against another Qt or libstdc++ and
/// does not load.
const EXTRA_PLUGIN_PATH: &str = "WYE_SNAPSHOT_QT_PLUGIN_PATH";

/// Environment of a snapshot child, on top of the self-test's own.
/// `QT_QUICK_BACKEND` is always `software`: under `QT_QPA_PLATFORM=offscreen`
/// `grabWindow` needs it.
pub fn environment() -> Vec<(&'static str, String)> {
    let var = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let theme = var("QT_QPA_PLATFORMTHEME").unwrap_or_else(|| DEFAULT_THEME.to_owned());
    let mut environment = vec![
        ("QT_QUICK_BACKEND", "software".to_owned()),
        ("QT_QPA_PLATFORMTHEME", theme),
    ];
    if let Some(extra) = var(EXTRA_PLUGIN_PATH) {
        let path = match var("QT_PLUGIN_PATH") {
            Some(path) => format!("{extra}:{path}"),
            None => extra,
        };
        environment.push(("QT_PLUGIN_PATH", path));
    }
    environment
}

/// The path prefix in `dir` of the snapshots of each of `surface`'s `cases`
/// ([`snapshot_name::prefix`]).
pub fn prefixes(dir: &Path, surface: Surface, cases: &[Case]) -> Vec<String> {
    cases
        .iter()
        .enumerate()
        .map(|(index, case)| {
            snapshot_name::prefix(
                dir,
                surface.name(),
                index,
                &case.action,
                &case.key,
                &case.argument,
            )
        })
        .collect()
}
