//! What one window changes on the service (SET-06, SET-08): [`Edits`] holds
//! the state the window shows, sends its writes one at a time in the order the
//! user made them, and says after each event what the host has to do
//! ([`Step`]). It does no IO: the host runs the [`Call`] a step carries on its
//! D-Bus runtime and hands the answer to [`Edits::answered`].
//!
//! An edit shows at once and is taken back when the service refuses it. After
//! the last write the service is read again.
//!
//! RFC 7386 replaces arrays, so a patch that carries one (the rule list, the
//! shown browsers, a list of key bindings) holds the whole list the window
//! saw. It goes out only while the service's list is the one it was built
//! from; otherwise it is refused with [`CHANGED_ELSEWHERE`]. A patch without a
//! list touches only its own keys and skips the revision check.

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::Value;
use wye_api::targets::TargetInfo;
use wye_api::{Error, json};

use crate::settings::fixture::Fixture;
use crate::settings::snapshot::Snapshot;
use crate::settings::sync::{self, Api, Delta, Known};

/// The reason of the `Conflict` for a list that changed elsewhere. The window
/// shows its own sentence for it.
pub const CHANGED_ELSEWHERE: &str = "changed elsewhere";

/// How long one write may take, resend included. The edits behind it and a
/// quit wait for it.
const WRITE_LIMIT: Duration = Duration::from_secs(5);

/// One change to make on the service.
#[derive(Debug, Clone, PartialEq)]
pub enum Write {
    /// A merge patch of the configuration, built from [`Edits::shown`].
    Config(Value),
    /// A merge patch of `Status.uiState`.
    UiState(Value),
    /// Make Wye the default browser (DEF-02). Shows only once it is done.
    MakeDefault,
    /// Keep the current default browser (ONB-11). Shows only once it is done.
    KeepDefault,
}

impl Write {
    /// `snapshot` once this write is made.
    fn apply(&self, snapshot: &Snapshot) -> Snapshot {
        match self {
            Self::Config(patch) => snapshot.with_patch(patch),
            Self::UiState(patch) => snapshot.with_ui_state_patch(patch),
            Self::MakeDefault => {
                let mut next = snapshot.clone();
                next.status.default_browser.is_default = true;
                next
            }
            Self::KeepDefault => {
                let mut next = snapshot.clone();
                next.status.default_browser.kept_current = true;
                next
            }
        }
    }

    /// Whether the window shows this write before the service made it.
    const fn shows_at_once(&self) -> bool {
        matches!(self, Self::Config(_) | Self::UiState(_))
    }
}

/// The lists a patch replaces: where each sits, and what it was built from.
#[derive(Debug, Clone, Default)]
struct Lists(Vec<(String, Option<Value>)>);

impl Lists {
    /// The lists `write` replaces, as `config` has them.
    fn of(write: &Write, config: &Value) -> Self {
        let Write::Config(patch) = write else {
            return Self::default();
        };
        let lists = array_paths(patch).into_iter().map(|path| {
            let built_from = config.pointer(&path).cloned();
            (path, built_from)
        });
        Self(lists.collect())
    }

    /// Whether `config` still has every list as the patch was built from it. A
    /// list missing then and now is unchanged.
    fn unchanged_in(&self, config: &Value) -> bool {
        self.0
            .iter()
            .all(|(path, built_from)| config.pointer(path) == built_from.as_ref())
    }

    /// The revision to write on: `revision` for a list, 0 (no check) for none.
    const fn revision(&self, revision: u64) -> u64 {
        if self.0.is_empty() { 0 } else { revision }
    }
}

/// JSON pointers to the arrays `patch` sets (arrays are replaced whole, so
/// nothing below one is a separate change).
fn array_paths(patch: &Value) -> Vec<String> {
    match patch {
        Value::Array(_) => vec![String::new()],
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, child)| {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                array_paths(child)
                    .into_iter()
                    .map(move |below| format!("/{escaped}{below}"))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The refusal of a list that changed elsewhere.
fn changed_elsewhere() -> Error {
    Error::Conflict(CHANGED_ELSEWHERE.to_owned())
}

/// An edit the service has not answered.
#[derive(Debug)]
struct Edit {
    id: i32,
    write: Write,
    lists: Lists,
}

/// One window's edits and the state they are made on. The default follows the
/// rules of Settings: a refused configuration edit takes the ones behind it
/// along, since the user built them on it.
#[derive(Debug, Default)]
pub struct Edits {
    /// What the service holds: the last read and the writes accepted since. Its
    /// revision stays that of the read.
    confirmed: Snapshot,
    /// `confirmed` with every queued patch on top.
    shown: Snapshot,
    /// The edits not answered yet, oldest first. The first is on its way.
    queue: VecDeque<Edit>,
    /// The read on its way whose answer still counts.
    read: Option<i32>,
    known: Known,
    last_id: i32,
    /// A fixture stands in for the service.
    offline: bool,
    /// A refused configuration edit leaves the ones behind it in the queue.
    independent: bool,
}

/// What a host does after an event, in this order.
#[derive(Debug, Default)]
#[must_use]
pub struct Step {
    /// [`Edits::shown`] changed: publish it.
    pub changed: bool,
    /// Why the service refused an edit: show it.
    pub refused: Option<Error>,
    /// The edits that ended, and whether the service took each.
    pub ended: Vec<(i32, bool)>,
    /// A read was answered: the state is loaded, or why it cannot be read.
    pub read: Option<Result<(), Error>>,
    /// The call to run now.
    pub call: Option<Call>,
}

impl Step {
    /// This step and `next`, which came of the same event.
    pub(crate) fn then(mut self, next: Self) -> Self {
        self.ended.extend(next.ended);
        Self {
            changed: self.changed || next.changed,
            refused: self.refused.or(next.refused),
            ended: self.ended,
            read: self.read.or(next.read),
            call: next.call.or(self.call),
        }
    }

    /// Edit `id` was refused with `error`. The first reason is the one shown:
    /// what follows in the same step follows from it.
    fn refuse(&mut self, id: i32, error: Error) {
        self.refused.get_or_insert(error);
        self.ended.push((id, false));
    }
}

/// One read or write, to run on the service.
#[derive(Debug)]
pub struct Call {
    /// What [`Edits::answered`] takes the answer under.
    pub id: i32,
    work: Work,
}

/// What a [`Call`] does.
#[derive(Debug)]
enum Work {
    /// Read what moved since these revisions.
    Read(Known),
    Write {
        write: Write,
        lists: Lists,
        revision: u64,
    },
}

impl Call {
    /// Make the call on `api`. The answer goes to [`Edits::answered`].
    ///
    /// # Errors
    ///
    /// The service's; `Conflict` with [`CHANGED_ELSEWHERE`] for a list that
    /// changed; `Failed` for a write not answered in time, which the service
    /// may still have made.
    pub async fn run<A: Api>(self, api: &A) -> Result<Option<Delta>, Error> {
        match self.work {
            Work::Read(known) => sync::poll(api, known).await.map(Some),
            Work::Write {
                write,
                lists,
                revision,
            } => tokio::time::timeout(WRITE_LIMIT, send(api, &write, &lists, revision))
                .await
                .map_err(|_| Error::failed("Wye did not confirm the change in time."))?
                .map(|()| None),
        }
    }
}

/// Make `write` on `api`, a patch on `revision`. After a `Conflict` it is sent
/// again on the new revision while its `lists` are unchanged there.
///
/// # Errors
///
/// The service's, or `Conflict` with [`CHANGED_ELSEWHERE`].
async fn send<A: Api>(api: &A, write: &Write, lists: &Lists, revision: u64) -> Result<(), Error> {
    match write {
        Write::Config(patch) => {
            let text = patch.to_string();
            let answer = api.update_config(&text, revision).await;
            let Err(Error::Conflict(reason)) = answer else {
                return answer.map(drop);
            };
            tracing::debug!(%reason, "the configuration changed under this window");
            let (fresh, revision) = api.get_config().await?;
            if !lists.unchanged_in(&json::decode("configuration", &fresh)?) {
                return Err(changed_elsewhere());
            }
            api.update_config(&text, revision).await.map(drop)
        }
        Write::UiState(patch) => api.update_ui_state(&patch.to_string()).await,
        Write::MakeDefault => api.make_default().await,
        Write::KeepDefault => api.keep_current_default().await,
    }
}

impl Edits {
    /// The rules of first run: its choices stand alone, so a refused one leaves
    /// the ones behind it in the queue.
    pub(crate) fn first_run() -> Self {
        Self {
            independent: true,
            ..Self::default()
        }
    }

    /// What the window shows.
    #[must_use]
    pub const fn shown(&self) -> &Snapshot {
        &self.shown
    }

    /// Make `write` after the edits before it. Returns the ID under which
    /// [`Step::ended`] reports it; a fixture ends it at once.
    pub fn edit(&mut self, write: Write) -> (i32, Step) {
        let id = self.next_id();
        if self.offline {
            self.confirmed = write.apply(&self.confirmed);
            self.shown = self.confirmed.clone();
            let step = Step {
                changed: true,
                ended: vec![(id, true)],
                ..Step::default()
            };
            return (id, step);
        }
        self.read = None;
        let mut step = Step {
            changed: write.shows_at_once(),
            ..Step::default()
        };
        let lists = Lists::of(&write, &self.shown.config);
        self.queue.push_back(Edit { id, write, lists });
        self.show();
        if self.queue.len() == 1 {
            self.send_next(&mut step);
        }
        (id, step)
    }

    /// Read what moved on the service. `None` while a write is on its way,
    /// since the read after it covers this one, and with a fixture.
    pub fn poll(&mut self) -> Option<Call> {
        if self.offline || !self.queue.is_empty() {
            return None;
        }
        let id = self.next_id();
        self.read = Some(id);
        Some(Call {
            id,
            work: Work::Read(self.known),
        })
    }

    /// [`Self::poll`] for everything: the window comes on screen, or another
    /// service answers, whose revisions do not compare with the last one's.
    pub fn refresh(&mut self) -> Option<Call> {
        self.known = Known::default();
        self.poll()
    }

    /// Take the `answer` to the call `id`. One that a later event has overtaken
    /// changes nothing.
    pub fn answered(&mut self, id: i32, answer: Result<Option<Delta>, Error>) -> Step {
        let before = self.shown.clone();
        let mut step = Step::default();
        if self.read == Some(id) {
            self.read = None;
            step.read = Some(answer.and_then(|delta| delta.map_or(Ok(()), |d| self.take(&d))));
        } else if self.queue.front().map(|edit| edit.id) == Some(id)
            && let Some(edit) = self.queue.pop_front()
        {
            match answer {
                Ok(_) => {
                    self.confirm(&edit.write);
                    step.ended.push((id, true));
                }
                Err(error) => self.refuse(&edit, error, &mut step),
            }
            self.send_next(&mut step);
        }
        self.show();
        step.changed = self.shown != before;
        step
    }

    /// Whether every edit is answered. A read does not count.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.queue.is_empty()
    }

    /// Whether a fixture stands in for the service.
    pub(crate) const fn is_offline(&self) -> bool {
        self.offline
    }

    /// Whether a read is on its way.
    pub(crate) const fn is_reading(&self) -> bool {
        self.read.is_some()
    }

    /// Show what `fixture` says over what is shown. From now on no call is
    /// made, and every edit is taken at once.
    pub fn load_fixture(&mut self, fixture: &Fixture) {
        let shown = fixture.apply(&self.shown);
        *self = Self {
            confirmed: shown.clone(),
            shown,
            last_id: self.last_id,
            offline: true,
            independent: self.independent,
            ..Self::default()
        };
    }

    /// Remember an `app` the user just picked, so it has a name before the
    /// service lists it (TGT-06).
    pub fn remember_chosen(&mut self, app: TargetInfo) {
        self.confirmed = self.confirmed.with_chosen(app);
        self.show();
    }

    /// The ID of the next edit or read; never 0.
    fn next_id(&mut self) -> i32 {
        self.last_id = self.last_id % i32::MAX + 1;
        self.last_id
    }

    /// Bring `shown` up to date.
    fn show(&mut self) {
        self.shown = self
            .queue
            .iter()
            .filter(|edit| edit.write.shows_at_once())
            .fold(self.confirmed.clone(), |shown, edit| {
                edit.write.apply(&shown)
            });
    }

    /// Take what a read brought.
    ///
    /// # Errors
    ///
    /// `InvalidArgs` when `delta` is not what the service should send.
    fn take(&mut self, delta: &Delta) -> Result<(), Error> {
        self.confirmed = delta.apply(&self.confirmed)?;
        self.known = delta.known(self.known);
        Ok(())
    }

    /// The service made `write`. A configuration it may have written another
    /// way (rule IDs, RUL-25) is read again whatever its revision says.
    fn confirm(&mut self, write: &Write) {
        self.confirmed = write.apply(&self.confirmed);
        if matches!(write, Write::Config(_)) {
            self.known.config = 0;
        }
    }

    /// The service refused `edit` with `error`.
    fn refuse(&mut self, edit: &Edit, error: Error, step: &mut Step) {
        step.refuse(edit.id, error);
        if self.independent || !matches!(edit.write, Write::Config(_)) {
            return;
        }
        let (dropped, kept) = std::mem::take(&mut self.queue)
            .into_iter()
            .partition(|edit| matches!(edit.write, Write::Config(_)));
        self.queue = kept;
        let dropped: VecDeque<Edit> = dropped;
        step.ended
            .extend(dropped.iter().map(|edit| (edit.id, false)));
    }

    /// Put the next call in `step`: the first queued edit, or the read after
    /// the last. An edit of a list that is not the confirmed one was built on a
    /// refused edit, and is refused without a call.
    fn send_next(&mut self, step: &mut Step) {
        while let Some(edit) = self.queue.front()
            && !edit.lists.unchanged_in(&self.confirmed.config)
        {
            step.refuse(edit.id, changed_elsewhere());
            self.queue.pop_front();
        }
        step.call = match self.queue.front() {
            Some(edit) => Some(Call {
                id: edit.id,
                work: Work::Write {
                    write: edit.write.clone(),
                    lists: edit.lists.clone(),
                    revision: edit.lists.revision(self.confirmed.revision),
                },
            }),
            None => self.poll(),
        };
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
