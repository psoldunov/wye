//! Talking to the service for the Settings window and first run: reading what
//! changed, and the buttons that act on the machine. Changing the configuration
//! is [`crate::edits`].

use std::future::Future;

use wye_api::Error;
use wye_api::proxy::Wye1Proxy;

use super::snapshot::Snapshot;

/// The service calls behind [`poll`] and [`crate::edits::Edits`]. Tests run
/// them against a fake.
pub trait Api: Sync {
    fn status(&self) -> impl Future<Output = Result<String, Error>> + Send;
    fn config_revision(&self) -> impl Future<Output = Result<u64, Error>> + Send;
    fn inventory_revision(&self) -> impl Future<Output = Result<u64, Error>> + Send;
    /// The configuration and its revision.
    fn get_config(&self) -> impl Future<Output = Result<(String, u64), Error>> + Send;
    fn get_targets(&self) -> impl Future<Output = Result<String, Error>> + Send;
    fn get_services(&self) -> impl Future<Output = Result<String, Error>> + Send;
    /// Merge `patch` into the configuration at revision `base` (0: whatever it
    /// is). Returns the new revision.
    fn update_config(
        &self,
        patch: &str,
        base: u64,
    ) -> impl Future<Output = Result<u64, Error>> + Send;
    fn update_ui_state(&self, patch: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn make_default(&self) -> impl Future<Output = Result<(), Error>> + Send;
    fn keep_current_default(&self) -> impl Future<Output = Result<(), Error>> + Send;
}

impl Api for Wye1Proxy<'_> {
    async fn status(&self) -> Result<String, Error> {
        Ok(Wye1Proxy::status(self).await?)
    }

    async fn config_revision(&self) -> Result<u64, Error> {
        Ok(Wye1Proxy::config_revision(self).await?)
    }

    async fn inventory_revision(&self) -> Result<u64, Error> {
        Ok(Wye1Proxy::inventory_revision(self).await?)
    }

    async fn get_config(&self) -> Result<(String, u64), Error> {
        Wye1Proxy::get_config(self).await
    }

    async fn get_targets(&self) -> Result<String, Error> {
        Wye1Proxy::get_targets(self).await
    }

    async fn get_services(&self) -> Result<String, Error> {
        Wye1Proxy::get_services(self).await
    }

    async fn update_config(&self, patch: &str, base: u64) -> Result<u64, Error> {
        Wye1Proxy::update_config(self, patch, base).await
    }

    async fn update_ui_state(&self, patch: &str) -> Result<(), Error> {
        Wye1Proxy::update_ui_state(self, patch).await
    }

    async fn make_default(&self) -> Result<(), Error> {
        Wye1Proxy::make_default(self).await
    }

    async fn keep_current_default(&self) -> Result<(), Error> {
        Wye1Proxy::keep_current_default(self).await
    }
}

/// The revisions the window already shows. Zero is never reported, so it
/// asks for everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) config: u64,
    pub(crate) inventory: u64,
    /// The configuration revision the targets and services were read at.
    /// They name the configuration's custom apps and missing targets
    /// (TGT-06, APP-10), which `inventory` does not count, so a config move
    /// reads them again. Zero is unknown.
    pub(crate) inventory_config: u64,
}

/// Targets and services with the revisions they belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inventory {
    pub(crate) targets: String,
    pub(crate) services: String,
    pub(crate) revision: u64,
    /// The configuration revision read just before the targets.
    pub(crate) config_revision: u64,
}

/// What a read found changed on the service. A host only hands it from the call
/// to [`crate::edits::Edits::answered`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delta {
    pub(crate) status: String,
    pub(crate) config: Option<(String, u64)>,
    pub(crate) inventory: Option<Inventory>,
}

impl Delta {
    /// The revisions after this delta is applied to a window that knew
    /// `known`.
    #[must_use]
    pub(crate) fn known(&self, known: Known) -> Known {
        Known {
            config: self
                .config
                .as_ref()
                .map_or(known.config, |(_, revision)| *revision),
            inventory: self
                .inventory
                .as_ref()
                .map_or(known.inventory, |i| i.revision),
            inventory_config: self
                .inventory
                .as_ref()
                .map_or(known.inventory_config, |i| i.config_revision),
        }
    }

    /// `snapshot` with this delta applied.
    ///
    /// # Errors
    ///
    /// `InvalidArgs` when the service sent something that is not the
    /// expected JSON.
    pub(crate) fn apply(&self, snapshot: &Snapshot) -> Result<Snapshot, Error> {
        let mut next = snapshot.with_status(&self.status)?;
        if let Some((config, revision)) = &self.config {
            next = next.with_config(config, *revision)?;
        }
        if let Some(inventory) = &self.inventory {
            next = Snapshot {
                inventory_revision: inventory.revision,
                ..next.with_inventory(&inventory.targets, &inventory.services)?
            };
        }
        Ok(next)
    }
}

/// Read what changed: the status always (default-browser state and the
/// configuration's health change without a revision), the configuration and
/// the inventory only when its revision or the configuration's moved (the
/// targets list the configuration's custom apps, TGT-06).
///
/// # Errors
///
/// Whatever the service returns.
pub(crate) async fn poll<A: Api>(api: &A, known: Known) -> Result<Delta, Error> {
    let status = api.status().await?;
    let config_revision = api.config_revision().await?;
    let config = if config_revision == known.config {
        None
    } else {
        Some(api.get_config().await?)
    };
    let inventory_revision = api.inventory_revision().await?;
    let inventory =
        if inventory_revision == known.inventory && config_revision == known.inventory_config {
            None
        } else {
            Some(Inventory {
                targets: api.get_targets().await?,
                services: api.get_services().await?,
                revision: inventory_revision,
                config_revision,
            })
        };
    Ok(Delta {
        status,
        config,
        inventory,
    })
}

/// A button that acts on the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// GEN-05: make Wye the default browser.
    MakeDefault,
    /// GEN-05: restore the previous default.
    StopBeingDefault,
    /// BRW-06: look for apps and profiles again.
    Rescan,
}

impl Action {
    /// The action called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "make-default" => Some(Self::MakeDefault),
            "stop-being-default" => Some(Self::StopBeingDefault),
            "rescan" => Some(Self::Rescan),
            _ => None,
        }
    }

    /// Ask the service behind `proxy` for this. The window then reads what it
    /// changed.
    ///
    /// # Errors
    ///
    /// Whatever the service returns: `ReadOnly` when `mimeapps.list` is managed
    /// elsewhere, `NotFound` when there is nothing to restore.
    pub async fn run(self, proxy: &Wye1Proxy<'_>) -> Result<(), Error> {
        match self {
            Self::MakeDefault => proxy.make_default().await,
            Self::StopBeingDefault => proxy.stop_being_default().await,
            Self::Rescan => proxy.rescan().await,
        }
    }
}

#[cfg(test)]
mod tests;
