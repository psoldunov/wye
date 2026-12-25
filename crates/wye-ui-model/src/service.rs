//! D-Bus proxies, refresh notifications and call failure categories shared by the UI hosts.

use std::future::Future;
use std::time::Duration;

use futures_lite::{Stream, StreamExt as _, stream};
use tokio::sync::Semaphore;
use wye_api::Error;
use wye_api::names::{BUS_NAME, INTERFACE, OBJECT_PATH};
use wye_api::proxy::Wye1Proxy;
use zbus::fdo::{DBusProxy, PropertiesProxy};
use zbus::proxy::CacheProperties;

use crate::edits::CHANGED_ELSEWHERE;

/// How long the service may take to confirm that it quits.
const QUIT_LIMIT: Duration = Duration::from_secs(5);

/// The service as one host calls it, until that host asks it to quit.
#[derive(Debug)]
pub struct Service {
    connection: zbus::Connection,
    /// Closed once the host asks the service to quit.
    quitting: Semaphore,
}

impl Service {
    /// The service on the bus of `connection`.
    #[must_use]
    pub const fn new(connection: zbus::Connection) -> Self {
        Self {
            connection,
            quitting: Semaphore::const_new(0),
        }
    }

    /// The bus connection, for following signals.
    #[must_use]
    pub const fn connection(&self) -> &zbus::Connection {
        &self.connection
    }

    /// Run the calls of `work`. Once [`Self::quit`] began it takes no further
    /// step: a call to a service that left would start it again through D-Bus
    /// activation (KEY-50).
    ///
    /// # Errors
    ///
    /// Returns the error of `work`, or [`Error::Failed`] when Wye is quitting.
    pub async fn call<W, F, R>(&self, work: W) -> Result<R, Error>
    where
        W: FnOnce(Wye1Proxy<'static>) -> F,
        F: Future<Output = Result<R, Error>>,
    {
        let work = work(uncached_proxy(&self.connection).await?);
        tokio::select! {
            biased;
            _ = self.quitting.acquire() => Err(Error::failed("Wye is quitting.")),
            result = work => result,
        }
    }

    /// Ask the service to quit, as this host's last call (KEY-50). Returns once
    /// it answered, could not be reached or took [`QUIT_LIMIT`]: the host ends
    /// either way, so a failure is only logged.
    pub async fn quit(&self) {
        self.quitting.close();
        let quit = async { uncached_proxy(&self.connection).await?.quit().await };
        let answer = tokio::time::timeout(QUIT_LIMIT, quit).await;
        if !matches!(answer, Ok(Ok(()))) {
            tracing::warn!(?answer, "the service did not confirm that it quits");
        }
    }
}

/// Build a proxy on `connection` for one call or signal subscription.
/// Disabling the cache avoids the extra `GetAll` and property subscription.
///
/// # Errors
///
/// Returns an error if the proxy cannot be built.
pub async fn uncached_proxy(connection: &zbus::Connection) -> Result<Wye1Proxy<'static>, Error> {
    Ok(Wye1Proxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?)
}

/// Why a watched window should read the service again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A watched property changed or the subscription started.
    Moved,
    /// An owner took the service name. Read everything because revisions can start over.
    Restarted,
}

/// Subscribe on `connection` and yield an initial refresh, changes to watched
/// `properties` and service arrivals. A departure yields nothing because a
/// read could reactivate the service (TRAY-17).
///
/// # Errors
///
/// Returns an error if a subscription cannot be opened.
pub async fn changes(
    connection: zbus::Connection,
    properties: &'static [&'static str],
) -> Result<impl Stream<Item = Change> + Unpin + Send, Error> {
    let moved = PropertiesProxy::builder(&connection)
        .destination(BUS_NAME)?
        .path(OBJECT_PATH)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .receive_properties_changed()
        .await?
        .filter_map(move |signal| {
            let args = signal.args().ok()?;
            let watched = |name: &&str| {
                args.changed_properties.contains_key(name)
                    || args.invalidated_properties.contains(name)
            };
            (args.interface_name.as_str() == INTERFACE && properties.iter().any(watched))
                .then_some(Change::Moved)
        });
    let restarted = DBusProxy::new(&connection)
        .await?
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await?
        .filter_map(|signal| {
            signal
                .args()
                .ok()?
                .new_owner()
                .is_some()
                .then_some(Change::Restarted)
        });
    Ok(stream::once(Change::Moved).chain(moved.or(restarted)))
}

/// Why a call failed, for choosing a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailureKind {
    /// The detail is the whole message.
    #[default]
    Plain,
    /// `ReadOnly`: the configuration file cannot be written.
    ReadOnly,
    /// `NotLossless`: saving would drop values the file holds.
    NotLossless,
    /// `Conflict`: the configuration changed since the window read it.
    Conflict,
    /// `Conflict` from `crate::edits`: a list the change replaces
    /// changed elsewhere, so the change was not saved.
    ChangedElsewhere,
    /// `InvalidArgs`: the service refused what was sent.
    Refused,
    /// `Unavailable`: this session cannot do it.
    Unavailable,
    /// A bus error: the service cannot be reached.
    Unreachable,
    /// A history entry that is no longer there (DLG-HIS-03).
    EntryGone,
}

/// Classify `error` and preserve the detail a host can show or log.
#[must_use]
pub fn classify(error: &Error) -> (FailureKind, String) {
    match error {
        Error::ReadOnly(reason) => (FailureKind::ReadOnly, reason.clone()),
        Error::NotLossless(reason) => (FailureKind::NotLossless, reason.clone()),
        Error::Conflict(reason) if reason == CHANGED_ELSEWHERE => {
            (FailureKind::ChangedElsewhere, String::new())
        }
        Error::Conflict(_) => (FailureKind::Conflict, String::new()),
        Error::InvalidArgs(reason) => (FailureKind::Refused, reason.clone()),
        Error::Unavailable(reason) => (FailureKind::Unavailable, reason.clone()),
        Error::NotFound(reason)
        | Error::Failed(reason)
        | Error::NotImplemented(reason)
        | Error::ScriptSyntax(reason) => (FailureKind::Plain, reason.clone()),
        Error::Bus(error) => (FailureKind::Unreachable, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::test_support::bus::PrivateBus;

    use super::*;

    /// How long a test waits for an item that should not come.
    const QUIET: Duration = Duration::from_millis(300);

    /// Read the next refresh request, with a bound for assertions about silence.
    async fn next(items: &mut (impl Stream<Item = Change> + Unpin)) -> Option<Change> {
        tokio::time::timeout(QUIET, items.next())
            .await
            .ok()
            .flatten()
    }

    /// Counts the reads and quits that reach the service.
    #[derive(Default)]
    struct Counting {
        reads: Arc<AtomicUsize>,
        quits: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl Counting {
        /// Count the read and return a revision.
        #[zbus(property)]
        fn config_revision(&self) -> u64 {
            self.reads.fetch_add(1, Ordering::SeqCst);
            1
        }

        /// Count the quit.
        fn quit(&self) {
            self.quits.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn key_50_once_the_quit_began_no_other_call_reaches_the_service() {
        let bus = PrivateBus::start();
        let counting = Counting::default();
        let (reads, quits) = (Arc::clone(&counting.reads), Arc::clone(&counting.quits));
        let builder = bus.builder().name(BUS_NAME).expect("name");
        let builder = builder.serve_at(OBJECT_PATH, counting).expect("served");
        let _running = builder.build().await.expect("service");
        let service = Service::new(bus.builder().build().await.expect("client"));
        let read = |proxy: Wye1Proxy<'static>| async move { Ok(proxy.config_revision().await?) };
        assert_eq!(service.call(read).await.ok(), Some(1));

        let (began, first_step) = tokio::sync::oneshot::channel();
        let steps = service.call(|proxy| async move {
            proxy.config_revision().await?;
            began.send(()).expect("awaited");
            tokio::task::yield_now().await;
            Ok(proxy.config_revision().await?)
        });
        let quit = async {
            first_step.await.expect("read");
            service.quit().await;
        };
        let (cut_off, ()) = tokio::join!(biased; steps, quit);
        for late in [cut_off, service.call(read).await] {
            assert!(matches!(late, Err(Error::Failed(_))), "{late:?}");
        }
        assert_eq!(reads.load(Ordering::SeqCst), 2, "no step after the quit");
        assert_eq!(quits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn set_06_conflicts_distinguish_a_list_edit_from_a_stale_revision() {
        assert_eq!(
            classify(&Error::Conflict(CHANGED_ELSEWHERE.into())),
            (FailureKind::ChangedElsewhere, String::new())
        );
        assert_eq!(
            classify(&Error::Conflict("stale revision".into())),
            (FailureKind::Conflict, String::new())
        );
    }

    #[tokio::test]
    async fn set_06_watch_refreshes_on_subscribe_property_change_and_new_owner() {
        let bus = PrivateBus::start();
        let service = bus
            .builder()
            .name(BUS_NAME)
            .expect("name")
            .build()
            .await
            .expect("service");
        let client = bus.builder().build().await.expect("client");
        let mut items = changes(client, &["ConfigRevision"])
            .await
            .expect("subscribed");

        assert_eq!(next(&mut items).await, Some(Change::Moved));

        for (changed, invalidated, expected) in [
            (Some("ConfigRevision"), None, Some(Change::Moved)),
            (None, Some("Tray"), None),
            (None, Some("ConfigRevision"), Some(Change::Moved)),
        ] {
            let changed: std::collections::HashMap<_, _> = changed
                .into_iter()
                .map(|name| (name, zbus::zvariant::Value::from(2_u64)))
                .collect();
            let invalidated: Vec<_> = invalidated.into_iter().collect();
            service
                .emit_signal(
                    None::<&str>,
                    OBJECT_PATH,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                    &(INTERFACE, changed, invalidated),
                )
                .await
                .expect("property signal");
            assert_eq!(next(&mut items).await, expected);
        }

        assert!(service.release_name(BUS_NAME).await.expect("release name"));
        assert_eq!(
            next(&mut items).await,
            None,
            "TRAY-17: departure cannot trigger a read"
        );

        let _again = bus
            .builder()
            .name(BUS_NAME)
            .expect("name")
            .build()
            .await
            .expect("a new service");
        assert_eq!(next(&mut items).await, Some(Change::Restarted));
    }
}
