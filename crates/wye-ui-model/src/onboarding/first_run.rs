//! What first run changes on the service, and how its walk-through ends:
//! every choice is stored as it is made ([`Edits`]), Done waits for the choices
//! on their way and stays open when one was refused (ONB-05), and closing the
//! window early counts as done without waiting (ONB-06).
//!
//! The host runs the calls and acts on each [`Step`] as for [`Edits`], then
//! reads [`FirstRun::end`].

use serde_json::{Value, json};
use wye_api::Error;

use super::choices;
use super::shell::ShellState;
use crate::edits::{Call, Edits, Step, Write};
use crate::settings::fixture::Fixture;
use crate::settings::snapshot::Snapshot;
use crate::settings::sync::Delta;

/// Where the end of the walk-through stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum End {
    /// The user is making choices.
    #[default]
    Editing,
    /// Done was pressed; something is still to be answered.
    Waiting,
    /// Done is being saved.
    Saving,
    /// The walk-through is over: Done was saved, or the window closed.
    Closed,
}

/// The first-run window's edits and its end.
#[derive(Debug)]
pub struct FirstRun {
    edits: Edits,
    end: End,
    /// The edit that ends first run, once it was made.
    finish: Option<i32>,
    /// A choice was refused and the user has not acknowledged it.
    unseen: bool,
    /// GNOME Shell is enabling Wye's extension (ONB-04).
    enabling: bool,
    /// What GNOME Shell said about Wye's extension.
    shell: ShellState,
    /// The pre-checked browsers are to be stored once they are read (ONB-03).
    seed_due: bool,
}

impl Default for FirstRun {
    /// A walk-through nothing was chosen in yet.
    fn default() -> Self {
        Self {
            edits: Edits::first_run(),
            end: End::Editing,
            finish: None,
            unseen: false,
            enabling: false,
            shell: ShellState::Unknown,
            seed_due: false,
        }
    }
}

impl FirstRun {
    /// Start over: the window opens (ONB-01). Returns the read of what it
    /// shows; writes of the last walk-through still end in order.
    pub fn restart(&mut self) -> Option<Call> {
        self.end = End::Editing;
        self.unseen = false;
        self.seed_due = false;
        self.edits.refresh()
    }

    /// What the window shows.
    #[must_use]
    pub const fn shown(&self) -> &Snapshot {
        self.edits.shown()
    }

    /// Where the end of the walk-through stands.
    #[must_use]
    pub const fn end(&self) -> End {
        self.end
    }

    /// Whether a refusal is still to be acknowledged.
    #[must_use]
    pub const fn is_refused(&self) -> bool {
        self.unseen
    }

    /// Whether every write is answered, GNOME Shell's included.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.edits.is_idle() && !self.enabling
    }

    /// Read what moved on the service, as [`Edits::poll`]; nothing once the
    /// walk-through is over.
    pub fn poll(&mut self) -> Option<Call> {
        if self.end == End::Closed {
            return None;
        }
        self.edits.poll()
    }

    /// Read everything, as [`Edits::refresh`]: another service answers. Nothing
    /// once the walk-through is over.
    pub fn refresh(&mut self) -> Option<Call> {
        if self.end == End::Closed {
            return None;
        }
        self.edits.refresh()
    }

    /// Take the `answer` to the call `id`, as [`Edits::answered`]. A failed read
    /// is not reported over a refusal the user has not seen.
    pub fn answered(&mut self, id: i32, answer: Result<Option<Delta>, Error>) -> Step {
        let step = self.edits.answered(id, answer);
        let mut step = self.follow(step);
        if self.unseen
            && let Some(Err(error)) = &step.read
        {
            tracing::warn!(%error, "first-run read failed");
            step.read = None;
        }
        step
    }

    /// Show what `fixture` says, as [`Edits::load_fixture`].
    pub fn load_fixture(&mut self, fixture: &Fixture) {
        self.edits.load_fixture(fixture);
    }

    /// Store a choice of the user. Ignored once Done was pressed or the window
    /// closed.
    pub fn choose(&mut self, write: Write) -> Step {
        if self.end != End::Editing {
            return Step::default();
        }
        let (_, step) = self.edits.edit(write);
        self.follow(step)
    }

    /// ONB-03: store the pre-checked browsers unless the user has a list, now
    /// or after the read that brings them.
    pub fn seed(&mut self) -> Step {
        self.seed_due = true;
        self.follow(Step::default())
    }

    /// ONB-05: Done was pressed.
    pub fn done(&mut self) -> Step {
        if self.end == End::Editing {
            self.end = End::Waiting;
        }
        self.follow(Step::default())
    }

    /// ONB-06: the window closed. First run is over once the choices already
    /// made are answered.
    pub fn close(&mut self) -> Step {
        let owed = matches!(self.end, End::Editing | End::Waiting);
        self.end = End::Closed;
        if owed { self.finish() } else { Step::default() }
    }

    /// The user has seen why a choice was refused, so Done can go on.
    pub fn acknowledge(&mut self) {
        self.unseen = false;
    }

    /// What GNOME Shell said about Wye's extension.
    #[must_use]
    pub const fn shell(&self) -> ShellState {
        self.shell
    }

    /// Show `state` without asking GNOME Shell (self-test).
    pub const fn set_shell(&mut self, state: ShellState) {
        self.shell = state;
    }

    /// ONB-04: **Enable** was pressed. Returns whether to ask GNOME Shell now;
    /// [`Self::shell_answered`] takes the answer. A fixture enables at once.
    pub fn enable_shell(&mut self) -> bool {
        if self.edits.is_offline() {
            self.shell = ShellState::Enabled;
            return false;
        }
        if self.end != End::Editing || self.enabling {
            return false;
        }
        self.enabling = true;
        true
    }

    /// Take GNOME Shell's `answer`: to **Enable** when `enabling`, else to the
    /// question about the extension. Only a failed **Enable** is a refusal.
    pub fn shell_answered(&mut self, enabling: bool, answer: Result<ShellState, Error>) -> Step {
        let mut step = Step {
            changed: true,
            ..Step::default()
        };
        self.enabling &= !enabling;
        match answer {
            Ok(state) => self.shell = state,
            Err(error) if enabling => step.refused = Some(error),
            Err(error) => {
                tracing::info!(%error, "GNOME Shell did not describe Wye's extension");
                self.shell = ShellState::Unknown;
            }
        }
        self.follow(step)
    }

    /// `step`, with what it leads to: the owed browsers go out, Done is saved
    /// once nothing is left to wait for, and nothing is read after the end.
    fn follow(&mut self, step: Step) -> Step {
        let mut step = self.note(step);
        if let Some(patch) = self.owed_seed() {
            let (_, seeding) = self.edits.edit(Write::Config(patch));
            step = step.then(self.note(seeding));
        }
        let held = self.seed_due && self.edits.is_reading();
        if self.end == End::Waiting && self.is_idle() && !held {
            if self.unseen {
                self.end = End::Editing;
            } else {
                self.end = End::Saving;
                step = step.then(self.finish());
            }
        }
        if self.end == End::Closed && self.edits.is_idle() {
            step.call = None;
        }
        step
    }

    /// Make the edit that ends first run (ONB-06).
    fn finish(&mut self) -> Step {
        let done = Write::UiState(json!({"onboardingDone": true}));
        let (id, step) = self.edits.edit(done);
        self.finish = Some(id);
        self.note(step)
    }

    /// Note in `step` a refusal the user is to see, and whether Done was saved.
    fn note(&mut self, step: Step) -> Step {
        self.unseen |= step.refused.is_some();
        let finished = step.ended.iter().find(|(id, _)| Some(*id) == self.finish);
        if let (End::Saving, Some((_, saved))) = (self.end, finished) {
            self.end = if *saved { End::Closed } else { End::Editing };
        }
        step
    }

    /// The patch that stores the pre-checked browsers, once: while it is owed
    /// and there are browsers to store. A list of the user's own ends it.
    fn owed_seed(&mut self) -> Option<Value> {
        if !self.seed_due || !matches!(self.end, End::Editing | End::Waiting) {
            return None;
        }
        let patch = choices::seed_patch(self.shown());
        self.seed_due = patch.is_none() && !choices::has_own_list(self.shown());
        patch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edits::fake::Fake;

    /// The call that ends first run.
    const FINISH: &str = r#"ui-state {"onboardingDone":true}"#;

    /// A service with one browser and no shown list.
    fn service() -> Fake {
        let api = Fake::with(json!({}), 3);
        api.state().targets = json!({"targets": [
            {"target": {"app": "a.desktop"}, "kind": "app", "name": "A"}
        ]});
        api
    }

    /// Run every call `step` leads to; returns all steps as one.
    async fn settle(api: &Fake, window: &mut FirstRun, step: Step) -> Step {
        api.settle(step, |id, answer| window.answered(id, answer))
            .await
    }

    /// A window that read `api`.
    async fn opened(api: &Fake) -> FirstRun {
        let mut window = FirstRun::default();
        let step = Step {
            call: window.restart(),
            ..Step::default()
        };
        let _ = settle(api, &mut window, step).await;
        api.calls();
        window
    }

    /// The choice of the launch switch.
    fn launch() -> Write {
        Write::Config(choices::launch_patch(false))
    }

    #[tokio::test]
    async fn onb_05_done_waits_for_the_choices_and_closes_once_it_is_saved() {
        let api = service();
        let mut window = opened(&api).await;
        let step = window.choose(launch());
        assert!(window.done().call.is_none(), "the choice is on its way");
        assert_eq!(window.end(), End::Waiting);
        assert!(window.choose(launch()).ended.is_empty(), "ignored");
        let _ = settle(&api, &mut window, step).await;
        assert_eq!(window.end(), End::Closed);
        assert_eq!(api.calls().last().map(String::as_str), Some(FINISH));
        assert!(window.poll().is_none() && window.refresh().is_none());
        assert!(window.close().call.is_none(), "closing owes nothing");
    }

    #[tokio::test]
    async fn onb_05_a_refused_choice_keeps_done_open_until_it_is_seen() {
        let api = service();
        let mut window = opened(&api).await;
        api.state().refuses = Some("launch");
        let step = window.choose(launch());
        let _ = window.done();
        let step = settle(&api, &mut window, step).await;
        assert!(step.refused.is_some() && window.is_refused());
        assert_eq!(window.end(), End::Editing);
        assert!(window.done().call.is_none(), "still unseen");
        assert_eq!(window.end(), End::Editing);
        window.acknowledge();
        let step = window.done();
        assert_eq!(window.end(), End::Saving);
        let _ = settle(&api, &mut window, step).await;
        assert_eq!(window.end(), End::Closed);
    }

    #[tokio::test]
    async fn onb_05_a_refused_done_returns_to_editing() {
        let api = service();
        let mut window = opened(&api).await;
        api.state().refuses = Some("onboardingDone");
        let step = window.done();
        let _ = settle(&api, &mut window, step).await;
        assert!(window.is_refused());
        assert_eq!(window.end(), End::Editing);
    }

    #[tokio::test]
    async fn onb_04_onb_05_done_waits_for_gnome_shell() {
        let mut window = opened(&service()).await;
        assert!(window.enable_shell());
        assert!(!window.enable_shell(), "one at a time");
        let gone = Err(Error::failed("gone"));
        assert!(window.shell_answered(false, gone).refused.is_none());
        assert!(!window.is_idle());
        assert!(window.done().call.is_none());
        let enabled = Ok(ShellState::Enabled);
        assert!(window.shell_answered(true, enabled).call.is_some());
        assert_eq!(window.shell(), ShellState::Enabled);
        assert_eq!(window.end(), End::Saving);

        let mut window = opened(&service()).await;
        window.enable_shell();
        let _ = window.done();
        let step = window.shell_answered(true, Err(Error::failed("no")));
        assert!(step.refused.is_some() && step.call.is_none());
        assert!(window.is_refused());
        assert_eq!(window.end(), End::Editing);
    }

    #[tokio::test]
    async fn onb_06_closing_early_ends_first_run_behind_the_choices() {
        let api = service();
        let mut window = opened(&api).await;
        api.state().refuses = Some("launch");
        let step = window.choose(launch());
        assert!(window.close().call.is_none(), "waits for the choice");
        assert!(window.close().call.is_none(), "once");
        let step = settle(&api, &mut window, step).await;
        assert!(step.refused.is_some(), "for a message of its own");
        let calls = api.calls();
        assert_eq!(calls.len(), 2, "no read follows: {calls:?}");
        assert_eq!(calls[1], FINISH);
        assert!(window.restart().is_some());
        assert!(!window.is_refused(), "a new walk-through");
    }

    #[tokio::test]
    async fn onb_06_closing_while_done_is_saved_ends_first_run_once() {
        let api = service();
        let mut window = opened(&api).await;
        let step = window.done();
        assert!(window.close().call.is_none());
        let _ = settle(&api, &mut window, step).await;
        assert_eq!(api.calls(), [FINISH]);
        assert_eq!(window.end(), End::Closed);
    }

    #[tokio::test]
    async fn onb_03_the_browsers_are_stored_once() {
        let api = service();
        let mut window = opened(&api).await;
        api.state().refuses = Some("shown");
        let step = window.seed();
        let _ = settle(&api, &mut window, step).await;
        assert_eq!(api.writes().len(), 1, "the read after it asks no more");

        let own = json!({"browsers": {"shown": [{"target": {"app": "z.desktop"}}]}});
        let api = Fake::with(own, 3);
        let mut window = opened(&api).await;
        assert!(window.seed().call.is_none(), "the user has a list");
    }

    #[tokio::test]
    async fn onb_03_an_uncheck_while_the_browsers_are_stored_is_kept() {
        let api = service();
        api.state().targets = json!({"targets": [
            {"target": {"app": "a.desktop"}, "kind": "app", "name": "A"},
            {"target": {"app": "b.desktop"}, "kind": "app", "name": "B"}
        ]});
        let mut window = opened(&api).await;
        let seeding = window.seed();
        let checked = choices::effective_shown(window.shown());
        assert_eq!(checked.len(), 2, "both pre-checked");
        let without_b = choices::toggle_patch(window.shown(), r#"{"app":"b.desktop"}"#, false);
        let unchecking = window.choose(Write::Config(without_b.expect("a target")));
        assert!(unchecking.call.is_none(), "waits for the seed");
        let step = settle(&api, &mut window, seeding).await;
        assert!(step.refused.is_none());
        let saved: Vec<bool> = step.ended.iter().map(|(_, saved)| *saved).collect();
        assert_eq!(saved, [true, true], "both stored");
        let kept = json!([{"target": {"app": "a.desktop"}}]);
        assert_eq!(api.state().config["browsers"]["shown"], kept);
    }

    #[tokio::test]
    async fn onb_03_onb_05_done_waits_for_the_read_that_brings_the_browsers() {
        let api = service();
        let mut window = FirstRun::default();
        let read = window.restart();
        assert!(window.seed().call.is_none(), "no browsers yet");
        assert!(window.done().call.is_none(), "they are on their way");
        let step = Step {
            call: read,
            ..Step::default()
        };
        let _ = settle(&api, &mut window, step).await;
        assert_eq!(window.end(), End::Closed);
        let shown = json!([{"target": {"app": "a.desktop"}}]);
        assert_eq!(api.state().config["browsers"]["shown"], shown);

        let mut window = FirstRun::default();
        let read = window.restart().expect("a read");
        let _ = window.seed();
        let _ = window.done();
        let step = window.answered(read.id, Err(Error::failed("gone")));
        assert!(step.call.is_some(), "a failed read holds nothing back");
        assert_eq!(window.end(), End::Saving);
    }

    #[tokio::test]
    async fn onb_05_a_failed_read_does_not_cover_an_unseen_refusal() {
        let mut window = opened(&service()).await;
        let gone = || Err(Error::failed("gone"));
        let read = window.poll().expect("a read");
        assert!(window.answered(read.id, gone()).read.is_some());
        let _ = window.shell_answered(true, Err(Error::failed("no")));
        let read = window.poll().expect("a read");
        assert!(window.answered(read.id, gone()).read.is_none());
    }

    #[test]
    fn onb_05_a_fixture_is_done_at_once() {
        let mut window = FirstRun::default();
        window.load_fixture(&Fixture::parse("{}").expect("fixture"));
        assert!(window.restart().is_none());
        let step = window.done();
        assert!(step.call.is_none() && window.shown().status.ui_state.onboarding_done);
        assert_eq!(window.end(), End::Closed);
    }
}
