//! A service in memory, for the tests of everything that calls [`Api`].

use std::sync::{Mutex, MutexGuard};

use serde_json::{Value, json};
use wye_api::Error;
use wye_core::merge_patch;

use super::Step;
use crate::settings::save::ConfigApi;
use crate::settings::sync::{Api, Delta};

/// The service: what it holds and the calls it got.
#[derive(Default)]
pub(crate) struct Fake(Mutex<State>);

/// What the service holds, and how it misbehaves.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) config: Value,
    pub(crate) revision: u64,
    pub(crate) inventory: u64,
    pub(crate) targets: Value,
    pub(crate) ui: Value,
    pub(crate) is_default: bool,
    /// Writes whose patch or name holds this text are refused as `ReadOnly`.
    pub(crate) refuses: Option<&'static str>,
    /// Writes whose patch or name holds this text are never answered.
    pub(crate) stalls: Option<&'static str>,
    /// Rules get an ID as they are saved (RUL-25).
    pub(crate) names_rules: bool,
    calls: Vec<String>,
}

impl Fake {
    /// A service holding `config` at `revision`, with an empty inventory.
    pub(crate) fn with(config: Value, revision: u64) -> Self {
        Self(Mutex::new(State {
            config,
            revision,
            inventory: 1,
            targets: json!({"targets": []}),
            ui: json!({}),
            ..State::default()
        }))
    }

    /// The service's state, to change or read.
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("lock")
    }

    /// Someone else writes `patch` (a hand edit, the CLI, another window).
    pub(crate) fn external(&self, patch: &Value) {
        let mut state = self.state();
        state.config = merge_patch::apply(&state.config, patch);
        state.revision += 1;
    }

    /// The calls so far, forgotten here. The two revision properties are left
    /// out.
    pub(crate) fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.state().calls)
    }

    /// The writes among [`Self::calls`].
    pub(crate) fn writes(&self) -> Vec<String> {
        let mut calls = self.calls();
        calls.retain(|call| call != "status" && !call.starts_with("get-"));
        calls
    }

    /// Run the call of `step` and every one that follows, handing the answers
    /// to `answered`. Returns all steps as one.
    pub(crate) async fn settle(
        &self,
        mut step: Step,
        mut answered: impl FnMut(i32, Result<Option<Delta>, Error>) -> Step,
    ) -> Step {
        while let Some(call) = step.call.take() {
            let id = call.id;
            let answer = call.run(self).await;
            step = step.then(answered(id, answer));
        }
        step
    }

    /// Note a write called `name`, and refuse it or leave it unanswered when
    /// the test says so.
    ///
    /// # Errors
    ///
    /// `ReadOnly` for a refused write.
    async fn write(&self, name: String) -> Result<(), Error> {
        let (refused, stalled) = {
            let mut state = self.state();
            let named = |text: Option<&str>| text.is_some_and(|text| name.contains(text));
            let fate = (named(state.refuses), named(state.stalls));
            state.calls.push(name);
            fate
        };
        if stalled {
            std::future::pending::<()>().await;
        }
        if refused {
            return Err(Error::ReadOnly("home-manager".into()));
        }
        Ok(())
    }

    /// Note a read called `name`; returns the state to answer it from.
    fn read(&self, name: &str) -> MutexGuard<'_, State> {
        let mut state = self.state();
        state.calls.push(name.to_owned());
        state
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the fake service answers at once; the trait's methods are async"
)]
impl ConfigApi for Fake {
    async fn get_config(&self) -> Result<(String, u64), Error> {
        let state = self.read("get-config");
        Ok((state.config.to_string(), state.revision))
    }

    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        self.write(format!("update {patch} @{base}")).await?;
        let mut state = self.state();
        if base != 0 && base != state.revision {
            return Err(Error::Conflict("stale".into()));
        }
        let patch: Value = serde_json::from_str(patch).expect("a patch");
        state.config = merge_patch::apply(&state.config, &patch);
        if state.names_rules
            && let Some(rules) = state.config["rules"].as_array_mut()
        {
            for rule in rules {
                rule["id"] = rule["name"].clone();
            }
        }
        state.revision += 1;
        Ok(state.revision)
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the fake service answers at once; the trait's methods are async"
)]
impl Api for Fake {
    async fn status(&self) -> Result<String, Error> {
        let state = self.read("status");
        let status = json!({
            "config": {"writable": true},
            "uiState": state.ui,
            "defaultBrowser": {"isDefault": state.is_default}
        });
        Ok(status.to_string())
    }

    async fn config_revision(&self) -> Result<u64, Error> {
        Ok(self.state().revision)
    }

    async fn inventory_revision(&self) -> Result<u64, Error> {
        Ok(self.state().inventory)
    }

    async fn get_targets(&self) -> Result<String, Error> {
        Ok(self.read("get-targets").targets.to_string())
    }

    async fn get_services(&self) -> Result<String, Error> {
        drop(self.read("get-services"));
        Ok(r#"{"services": []}"#.to_owned())
    }

    async fn update_ui_state(&self, patch: &str) -> Result<(), Error> {
        self.write(format!("ui-state {patch}")).await?;
        let mut state = self.state();
        let patch: Value = serde_json::from_str(patch).expect("a patch");
        state.ui = merge_patch::apply(&state.ui, &patch);
        Ok(())
    }

    async fn make_default(&self) -> Result<(), Error> {
        self.write("make-default".to_owned()).await?;
        self.state().is_default = true;
        Ok(())
    }

    async fn keep_current_default(&self) -> Result<(), Error> {
        self.write("keep-default".to_owned()).await
    }

    async fn rescan(&self) -> Result<(), Error> {
        self.write("rescan".to_owned()).await
    }

    async fn stop_being_default(&self) -> Result<(), Error> {
        self.write("stop-being-default".to_owned()).await
    }

    async fn quit(&self) -> Result<(), Error> {
        self.write("quit".to_owned()).await
    }
}
