//! The transform script editor (16-script-editor.md).
//!
//! - [`opening`]: the script a request names, the title, the self-test's data.
//! - [`session`]: which answers still apply, unread disk changes and reopening (SCR-08, SCR-10).
//! - [`document`]: saved against edited text (SCR-07).
//! - [`editing`]: the indent Return adds (SCR-02).
//! - [`readiness`]: the first run waits for the script and the link.
//! - [`result`]: what a `RunScript` answer shows (SCR-04).

use std::collections::HashMap;

use wye_api::{Error, context, proxy::Wye1Proxy};
use zbus::zvariant::Value;

pub mod document;
pub mod editing;
pub mod opening;
pub mod readiness;
pub mod result;
pub mod session;

/// Test `source` on `url` through `proxy`, with `app` when selected and
/// `rule` when editing a named rule (SCR-04).
///
/// # Errors
///
/// Returns the service's error when it cannot run the test.
pub async fn run(
    proxy: &Wye1Proxy<'_>,
    source: &str,
    url: &str,
    app: &str,
    rule: Option<&str>,
) -> Result<String, Error> {
    let mut context = HashMap::new();
    if !app.is_empty() {
        context.insert(context::SOURCE_DESKTOP_ID, Value::from(app));
    }
    if let Some(rule) = rule {
        context.insert(context::RULE, Value::from(rule));
    }
    proxy.run_script(source, url, context).await
}
