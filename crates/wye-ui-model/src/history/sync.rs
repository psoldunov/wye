//! Talking to the service for the history window: reloading when
//! `HistoryRevision` moves (DLG-HIS-01), or `ConfigRevision` (history switched
//! off or on, DLG-HIS-04), and the actions of DLG-HIS-01, DLG-HIS-03 and
//! DLG-HIS-04. A host runs these on its D-Bus runtime; tests run them against
//! a fake [`Api`].

use std::future::Future;

use wye_api::actions::{Reopen, Window};
use wye_api::history::History;
use wye_api::proxy::Wye1Proxy;
use wye_api::targets::TargetInventory;
use wye_api::{Error, json};

/// The service calls the history window makes.
pub trait Api: Sync {
    fn history_revision(&self) -> impl Future<Output = Result<u64, Error>> + Send;
    fn config_revision(&self) -> impl Future<Output = Result<u64, Error>> + Send;
    fn inventory_revision(&self) -> impl Future<Output = Result<u64, Error>> + Send;
    fn get_history(&self) -> impl Future<Output = Result<String, Error>> + Send;
    fn get_targets(&self) -> impl Future<Output = Result<String, Error>> + Send;
    fn update_config(
        &self,
        patch: &str,
        base: u64,
    ) -> impl Future<Output = Result<u64, Error>> + Send;
    fn clear_history(&self) -> impl Future<Output = Result<(), Error>> + Send;
    fn delete_history_entry(&self, id: u64) -> impl Future<Output = Result<(), Error>> + Send;
    fn reopen_history_entry(
        &self,
        id: u64,
        how: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    fn show_window(
        &self,
        window: &str,
        argument: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

impl Api for Wye1Proxy<'_> {
    async fn history_revision(&self) -> Result<u64, Error> {
        Ok(Wye1Proxy::history_revision(self).await?)
    }

    async fn config_revision(&self) -> Result<u64, Error> {
        Ok(Wye1Proxy::config_revision(self).await?)
    }

    async fn inventory_revision(&self) -> Result<u64, Error> {
        Ok(Wye1Proxy::inventory_revision(self).await?)
    }

    async fn get_history(&self) -> Result<String, Error> {
        Wye1Proxy::get_history(self).await
    }

    async fn get_targets(&self) -> Result<String, Error> {
        Wye1Proxy::get_targets(self).await
    }

    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        Wye1Proxy::update_config(self, patch, base).await
    }

    async fn clear_history(&self) -> Result<(), Error> {
        Wye1Proxy::clear_history(self).await
    }

    async fn delete_history_entry(&self, id: u64) -> Result<(), Error> {
        Wye1Proxy::delete_history_entry(self, id).await
    }

    async fn reopen_history_entry(&self, id: u64, how: &str) -> Result<(), Error> {
        Wye1Proxy::reopen_history_entry(self, id, how).await
    }

    async fn show_window(&self, window: &str, argument: &str) -> Result<(), Error> {
        Wye1Proxy::show_window(self, window, argument).await
    }
}

/// The revisions the window already shows. Zero is never reported, so it
/// asks for everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Known {
    pub history: u64,
    pub inventory: u64,
    /// `ConfigRevision`: switching history off does not move
    /// `HistoryRevision`, yet the window must say "History Is Off"
    /// (DLG-HIS-04).
    pub config: u64,
}

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub history: History,
    pub targets: TargetInventory,
    pub known: Known,
}

/// What changed on the service since [`Known`].
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    /// The history with the history and configuration revisions it was
    /// read at.
    pub history: Option<(History, u64, u64)>,
    pub targets: Option<(TargetInventory, u64)>,
}

impl Update {
    /// `snapshot` with this update applied.
    #[must_use]
    pub fn apply(self, snapshot: &Snapshot) -> Snapshot {
        let mut next = snapshot.clone();
        if let Some((history, revision, config)) = self.history {
            next.history = history;
            next.known.history = revision;
            next.known.config = config;
        }
        if let Some((targets, revision)) = self.targets {
            next.targets = targets;
            next.known.inventory = revision;
        }
        next
    }
}

/// Read what changed since `known`: nothing when the revisions are still
/// the same (DLG-HIS-01, live refresh). A configuration change reads the
/// history again, for whether it is on (DLG-HIS-04).
///
/// # Errors
///
/// The service's error, or a reply that is not the expected JSON.
pub async fn poll<A: Api>(api: &A, known: Known) -> Result<Option<Update>, Error> {
    let history_revision = api.history_revision().await?;
    let config_revision = api.config_revision().await?;
    let history = if history_revision == known.history && config_revision == known.config {
        None
    } else {
        let text = api.get_history().await?;
        Some((
            json::decode::<History>("history", &text)?,
            history_revision,
            config_revision,
        ))
    };
    let inventory_revision = api.inventory_revision().await?;
    let targets = if inventory_revision == known.inventory {
        None
    } else {
        let text = api.get_targets().await?;
        Some((
            json::decode::<TargetInventory>("targets", &text)?,
            inventory_revision,
        ))
    };
    Ok((history.is_some() || targets.is_some()).then_some(Update { history, targets }))
}

/// What the buttons and menu items do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// **Clear History** (DLG-HIS-01).
    Clear,
    /// **Delete Entry** (DLG-HIS-03).
    Delete(u64),
    /// **Open in Picker** and **Open in \<target\> Again** (DLG-HIS-03).
    Reopen(u64, Reopen),
    /// **Turn On** in the "History Is Off" state (DLG-HIS-04, ADV-09).
    TurnOn,
    /// **Create Rule…** (DLG-HIS-03): the rule editor, pre-filled.
    CreateRule { prefill: String },
}

impl Action {
    /// Whether the action changes something the service keeps, so a quit waits
    /// for its answer (SET-06); the others only show or open something.
    #[must_use]
    pub const fn is_write(&self) -> bool {
        matches!(self, Self::Clear | Self::Delete(_) | Self::TurnOn)
    }
}

/// The read that shows what an action changed, on the service that carried the
/// action out: when `api` addresses it by its unique bus name, one that left
/// meanwhile is not started again and no other is asked instead (TRAY-17).
#[derive(Debug)]
pub struct FollowUp<A> {
    api: A,
    known: Known,
}

impl<A: Api> FollowUp<A> {
    /// Read what the action changed: an ordinary refresh ([`poll`]).
    ///
    /// # Errors
    ///
    /// As [`poll`]; the action itself went through.
    pub async fn read(self) -> Result<Option<Update>, Error> {
        poll(&self.api, self.known).await
    }
}

/// Carry out `action` through `api` and return the read to do after it, or
/// `None` when it changed nothing. `known` is what the window shows now.
/// Turning history on may not move `HistoryRevision`, so everything is read
/// after it.
///
/// The read is left to the caller: the answer here is the action's own, so a
/// read that fails after it cannot pass for a refused change (SET-06).
///
/// # Errors
///
/// The service's error from the action.
pub async fn run<A: Api>(
    api: A,
    action: Action,
    known: Known,
) -> Result<Option<FollowUp<A>>, Error> {
    match action {
        Action::Clear => api.clear_history().await?,
        Action::Delete(id) => api.delete_history_entry(id).await?,
        Action::Reopen(id, how) => api.reopen_history_entry(id, how.as_str()).await?,
        Action::TurnOn => {
            api.update_config(r#"{"advanced":{"history":true}}"#, 0)
                .await?;
            let known = Known::default();
            return Ok(Some(FollowUp { api, known }));
        }
        Action::CreateRule { prefill } => {
            api.show_window(Window::RuleEditor.as_str(), &prefill)
                .await?;
            return Ok(None);
        }
    }
    Ok(Some(FollowUp { api, known }))
}

/// A host's History window, as the answers to its calls reach it on its own
/// thread, through [`answered`] and [`refreshed`].
pub trait HistoryWindow {
    /// Which service the window follows now, counted up for each new one: the
    /// revisions of two do not compare.
    fn epoch(&self) -> u64;

    /// Take a change off the count a quit waits on, keeping its `refused`
    /// error for that quit (SET-06).
    fn settle(&mut self, refused: Option<&Error>);

    /// Run `read` off the window's thread and hand its result to [`refreshed`].
    fn follow_up(&mut self, read: FollowUp<Wye1Proxy<'static>>);

    /// Show `result`: the update applied to what is on screen, or the error.
    fn received(&mut self, result: Result<Option<Update>, Error>);
}

/// Take the `answer` of [`run`] to an action `window` asked for in the epoch
/// `asked`. A change (`write`) settles with this answer; only then is what it
/// changed read. A success from an earlier epoch goes no further, since the
/// window has read everything again; an error is always shown.
pub fn answered<W: HistoryWindow>(
    window: &mut W,
    asked: u64,
    write: bool,
    answer: Result<Option<FollowUp<Wye1Proxy<'static>>>, Error>,
) {
    if write {
        window.settle(answer.as_ref().err());
    }
    match answer {
        Ok(Some(read)) if window.epoch() == asked => window.follow_up(read),
        Ok(Some(_)) => {}
        Ok(None) => refreshed(window, asked, Ok(None)),
        Err(error) => window.received(Err(error)),
    }
}

/// Show the `result` of a read `window` asked for in the epoch `asked`. A
/// success from an earlier epoch is dropped; an error is always shown.
pub fn refreshed<W: HistoryWindow>(
    window: &mut W,
    asked: u64,
    result: Result<Option<Update>, Error>,
) {
    if result.is_err() || window.epoch() == asked {
        window.received(result);
    }
}

#[cfg(test)]
mod tests;
