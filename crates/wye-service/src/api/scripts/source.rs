//! The pipeline's scripts, read from disk for every link (PIPE-05,
//! PIPE-14), with `console.log` going to Wye's log (SCR-20) and failures
//! reported once (SCR-22).

use wye_api::actions::ScriptScope as ApiScope;
use wye_core::ScriptScope;
use wye_core::hooks::{ScriptError, TransformContext};
use wye_script::{Run, ScriptSource};

use super::failures::{self, Failure};
use super::files::ScriptFiles;
use crate::context::ServiceContext;

/// Reads `transform.js` and `rules/<id>.js`.
#[derive(Debug, Clone)]
pub(crate) struct FileScripts {
    files: ScriptFiles,
    /// Where failures are reported; `None` for trial runs (`TestLink`),
    /// which must not notify.
    reporter: Option<Reporter>,
}

#[derive(Debug, Clone)]
struct Reporter {
    ctx: ServiceContext,
    runtime: tokio::runtime::Handle,
}

impl FileScripts {
    /// Scripts that report failures through `ctx`. Reporting needs a Tokio
    /// runtime; outside one, failures are only logged.
    pub(crate) fn new(ctx: &ServiceContext, files: ScriptFiles) -> Self {
        let reporter = tokio::runtime::Handle::try_current()
            .ok()
            .map(|runtime| Reporter {
                ctx: ctx.clone(),
                runtime,
            });
        Self { files, reporter }
    }

    /// Scripts that only log their failures, for routing without the
    /// service.
    pub(crate) fn offline(files: ScriptFiles) -> Self {
        Self {
            files,
            reporter: None,
        }
    }

    /// The same scripts, without notifications.
    pub(crate) fn quiet(self) -> Self {
        Self {
            reporter: None,
            ..self
        }
    }

    /// Log an `error` for `scope` and `context`, and notify once per `label`
    /// and `fingerprint` when reporting is enabled (SCR-22).
    fn report_failure(
        &self,
        scope: ScriptScope,
        context: &TransformContext<'_>,
        label: &str,
        fingerprint: &str,
        error: &ScriptError,
    ) {
        tracing::warn!(script = %label, %error, "transform script failed");
        let Some(reporter) = &self.reporter else {
            return;
        };
        let failure = Failure {
            script: describe(scope, context),
            key: failures::key(label, fingerprint),
            message: error.to_string(),
        };
        let ctx = reporter.ctx.clone();
        reporter
            .runtime
            .spawn(async move { failures::report(&ctx, failure).await });
    }
}

/// The API scope of the script the pipeline asks for: `scope`, named after
/// the rule in `context` for a per-rule script.
///
/// # Errors
///
/// When that rule has no ID of its own, so no script file is its.
fn api_scope(scope: ScriptScope, context: &TransformContext<'_>) -> Result<ApiScope, ScriptError> {
    match scope {
        ScriptScope::Global => Ok(ApiScope::Global),
        ScriptScope::Rule => context
            .rule
            .and_then(|rule| rule.id)
            .map(|id| ApiScope::Rule(id.to_owned()))
            .ok_or_else(|| {
                ScriptError::new(
                    "the rule has no ID of its own (none, or the same one as another rule), \
                     so no script file is its; give each rule its own ID",
                )
            }),
    }
}

/// How the user knows the script.
fn describe(scope: ScriptScope, context: &TransformContext<'_>) -> String {
    match (scope, context.rule) {
        (ScriptScope::Rule, Some(rule)) => {
            format!("The transform script of rule \u{201c}{}\u{201d}", rule.name)
        }
        _ => "The global transform script".to_owned(),
    }
}

impl ScriptSource for FileScripts {
    /// Read the script for `scope` and `context`, returning `None` if absent.
    ///
    /// # Errors
    ///
    /// Reports and returns an error when the scope is invalid or the file cannot be read.
    fn source(
        &self,
        scope: ScriptScope,
        context: &TransformContext<'_>,
    ) -> Result<Option<String>, ScriptError> {
        let resolved = api_scope(scope, context);
        let result = resolved
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|resolved| {
                self.files
                    .read(resolved)
                    .map_err(|error| ScriptError::new(error.to_string()))
            });
        if let Err(error) = &result {
            let script = resolved.map_or_else(
                |_| describe(scope, context),
                |resolved| resolved.to_string(),
            );
            self.report_failure(
                scope,
                context,
                &failures::load_label(&script),
                &error.message,
                error,
            );
        }
        result
    }

    /// Log output from `run` and report execution failures for `scope`,
    /// `context` and `source`.
    fn ran(&self, scope: ScriptScope, context: &TransformContext<'_>, source: &str, run: &Run) {
        let label = api_scope(scope, context)
            .map_or_else(|_| scope.label().to_owned(), |scope| scope.to_string());
        for line in &run.logs {
            tracing::info!(script = %label, "console.log: {line}");
        }
        if let Err(error) = &run.result {
            self.report_failure(scope, context, &label, source, error);
        }
    }
}

#[cfg(test)]
mod tests {
    use wye_core::hooks::RuleRef;
    use wye_core::pipeline::EntryPoint;
    use wye_core::{Modifiers, SourceApp};

    use super::*;

    fn context<'a>(source: &'a SourceApp, rule: Option<RuleRef<'a>>) -> TransformContext<'a> {
        TransformContext {
            entry: EntryPoint::Handler,
            source,
            held: Modifiers::NONE,
            rule,
        }
    }

    /// RUL-25: `wye-api` reads a rule ID in a D-Bus scope by the rule the
    /// configuration applies to it; neither crate depends on the other.
    #[test]
    fn rul_25_scopes_and_the_configuration_accept_the_same_rule_ids() {
        let longest = "x".repeat(wye_core::rule::MAX_RULE_ID_LEN);
        let too_long = format!("{longest}x");
        let ids = [
            "", "gh", "A-z_09", "a.b", "a b", "a/b", "..", "ü", "a:b", &longest, &too_long,
        ];
        for id in ids {
            assert_eq!(
                format!("rule:{id}").parse::<ApiScope>().is_ok(),
                wye_core::rule::is_valid_rule_id(id),
                "{id:?}"
            );
        }
    }

    #[test]
    fn scopes_follow_the_rule_id() {
        let source = SourceApp::default();
        let rule = RuleRef {
            id: Some("gh"),
            name: "GitHub",
        };
        assert_eq!(
            api_scope(ScriptScope::Rule, &context(&source, Some(rule))),
            Ok(ApiScope::Rule("gh".into()))
        );
        assert_eq!(
            api_scope(ScriptScope::Global, &context(&source, None)),
            Ok(ApiScope::Global)
        );
        let unnamed = RuleRef { id: None, ..rule };
        assert!(api_scope(ScriptScope::Rule, &context(&source, Some(unnamed))).is_err());
        assert_eq!(
            describe(ScriptScope::Rule, &context(&source, Some(rule))),
            "The transform script of rule \u{201c}GitHub\u{201d}"
        );
    }

    /// Run the global script over a link, as the pipeline would.
    fn transform(scripts: &wye_script::ScriptTransformer<FileScripts>) {
        use wye_core::Transformer as _;
        let url = url::Url::parse("https://example.com/").expect("url");
        let source = SourceApp::default();
        let _outcome = scripts.transform(ScriptScope::Global, &url, &context(&source, None));
    }

    /// Scripts without the 50 ms limit (SCR-21), which a busy test machine
    /// can hit and which is not what these tests are about.
    fn patient(scripts: FileScripts) -> wye_script::ScriptTransformer<FileScripts> {
        let limits = wye_script::Limits {
            time: std::time::Duration::from_secs(10),
            ..wye_script::Limits::default()
        };
        wye_script::ScriptTransformer::with_limits(scripts, limits)
    }

    /// The notifications once `expected` arrived (or 5 s passed) and a
    /// quiet spell showed no more are coming.
    async fn shown_after_quiet(
        fakes: &crate::platform::fake::FakePlatform,
        expected: usize,
    ) -> usize {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while fakes.notifier.shown().len() < expected && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        fakes.notifier.shown().len()
    }

    /// SCR-22: report execution and load failures once, and keep trials quiet.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scr_22_failures_notify_once_per_script() {
        let home = tempfile::tempdir().expect("temp dir");
        let root = home.path().to_path_buf();
        let environment = crate::api::link::Environment::from_lookup(|name| match name {
            "HOME" => Some(root.clone().into_os_string()),
            "XDG_CONFIG_HOME" => Some(root.join("config").into_os_string()),
            "XDG_STATE_HOME" => Some(root.join("state").into_os_string()),
            _ => None,
        })
        .expect("home");
        let fakes = crate::platform::fake::FakePlatform::new();
        let ctx = ServiceContext::new(fakes.platform());
        ctx.set_environment(environment.clone());
        let files = ScriptFiles::beside(&environment.config);
        let failing = ApiScope::Global;
        files
            .write(&failing, "export default function transform() { nope(); }")
            .expect("written");
        let scripts = patient(FileScripts::new(&ctx, files.clone()));

        transform(&scripts);
        transform(&scripts);
        assert_eq!(shown_after_quiet(&fakes, 1).await, 1);
        let shown = fakes.notifier.shown();
        assert!(
            shown[0].body.contains("The global transform script failed"),
            "{:?}",
            shown[0]
        );
        assert!(shown[0].body.contains("ReferenceError"), "{:?}", shown[0]);

        let quiet = patient(FileScripts::new(&ctx, files.clone()).quiet());
        files
            .write(&failing, "export default function transform() { again(); }")
            .expect("written");
        transform(&quiet);
        assert_eq!(shown_after_quiet(&fakes, 1).await, 1);

        transform(&scripts);
        assert_eq!(shown_after_quiet(&fakes, 2).await, 2);
        let state = wye_desktop::State::load(&environment.state).expect("state");
        assert_eq!(state.script_errors_notified.len(), 1, "one per script");

        files
            .write(&failing, "export default function transform() { nope(); }")
            .expect("restored");
        transform(&scripts);
        assert_eq!(shown_after_quiet(&fakes, 3).await, 3, "changed back");

        let path = files.path(&failing).expect("global script path");
        std::fs::remove_file(&path).expect("remove script");
        std::fs::create_dir(&path).expect("replace script with an unreadable directory");
        transform(&quiet);
        assert_eq!(shown_after_quiet(&fakes, 3).await, 3);

        transform(&scripts);
        transform(&scripts);
        assert_eq!(shown_after_quiet(&fakes, 4).await, 4);
        assert!(fakes.notifier.shown()[3].body.contains("cannot read"));
        let state = wye_desktop::State::load(&environment.state).expect("state");
        assert_eq!(
            state.script_errors_notified.len(),
            2,
            "and one for the read"
        );
    }
}
