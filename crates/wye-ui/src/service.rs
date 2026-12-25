//! The D-Bus side of `wye-ui`: one tokio runtime on a background thread,
//! and the session-bus connection it serves and calls on.
//!
//! Qt objects never block on D-Bus. A backend calls [`request`] with its
//! `CxxQtThread`; the call runs on the runtime and its result is queued back
//! onto the Qt thread, where the backend updates its properties. A window
//! that shows what the service holds calls [`watch`] once instead of
//! polling: the service announces every property change
//! (`PropertiesChanged`, `docs/dbus-api.md`), and [`follow`] carries any
//! other signal stream the same way.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use cxx_qt::{CxxQtThread, Threading};
use futures_lite::{Stream, StreamExt as _};
use tokio::runtime::Runtime;
use wye_api::Error;
use wye_api::proxy::Wye1Proxy;
pub use wye_ui_model::service::Change;
use wye_ui_model::service::{changes, uncached_proxy};

/// One worker is plenty: every call is I/O-bound and short.
const WORKER_THREADS: usize = 1;

/// The thread names, as `top` and `gdb` show them.
const THREAD_NAME: &str = "wye-ui-dbus";

/// The runtime every D-Bus future of the process runs on.
///
/// # Errors
///
/// When the runtime cannot be started (no threads left).
pub fn runtime() -> anyhow::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(WORKER_THREADS)
        .thread_name(THREAD_NAME)
        .enable_all()
        .build()?;
    // Another thread may have won the race; its runtime is used and this one
    // is dropped unused.
    Ok(RUNTIME.get_or_init(|| runtime))
}

static CONNECTION: OnceLock<zbus::Connection> = OnceLock::new();

/// Remember the session-bus connection `crate::host` opened.
pub fn set_connection(connection: zbus::Connection) {
    if CONNECTION.set(connection).is_err() {
        tracing::warn!("the session-bus connection was already set");
    }
}

/// Set once the user confirmed that Wye quits ([`begin_shutdown`]).
static SHUTDOWN: AtomicBool = AtomicBool::new(false);

/// Never set: the stop flag of the call that asks the service to quit.
static NEVER: AtomicBool = AtomicBool::new(false);

/// The user confirmed that Wye quits. From now on [`request`] calls nothing:
/// the well-known name may be free, and a call to it starts the service again
/// through D-Bus activation, so a write's late answer must not read the
/// service again. Only [`request_final`] still goes through.
pub fn begin_shutdown() {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

/// The reason [`request`] gives once [`begin_shutdown`] was called.
const SHUTTING_DOWN: &str = "Wye is quitting.";

/// Call the service with `work` and hand its result to `deliver` on the Qt
/// thread that owns the object `thread` came from.
///
/// Without a connection (the self-test, or a failed start) `deliver` gets
/// [`Error::Failed`]; so it does once [`begin_shutdown`] was called. When the
/// object is gone by the time the result is ready, the result is dropped and
/// logged.
pub fn request<T, W, F, R, D>(thread: CxxQtThread<T>, work: W, deliver: D)
where
    T: Threading + 'static,
    W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    spawn_call(&SHUTDOWN, thread, work, deliver);
}

/// [`request`] for the call that asks the service to quit: the one call
/// [`begin_shutdown`] lets through.
pub fn request_final<T, W, F, R, D>(thread: CxxQtThread<T>, work: W, deliver: D)
where
    T: Threading + 'static,
    W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    spawn_call(&NEVER, thread, work, deliver);
}

/// Run `work` on the runtime unless `stopped` is set by then, and queue its
/// result to `thread`.
fn spawn_call<T, W, F, R, D>(
    stopped: &'static AtomicBool,
    thread: CxxQtThread<T>,
    work: W,
    deliver: D,
) where
    T: Threading + 'static,
    W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            let message = format!("no D-Bus runtime: {error}");
            queue(&thread, deliver, Err(Error::failed(message)));
            return;
        }
    };
    runtime.spawn(async move {
        let result = call(stopped, CONNECTION.get(), work).await;
        queue(&thread, deliver, result);
    });
}

/// Run `work` against the service on `connection`, unless `stopped` is set.
async fn call<W, F, R>(
    stopped: &AtomicBool,
    connection: Option<&zbus::Connection>,
    work: W,
) -> Result<R, Error>
where
    W: FnOnce(Wye1Proxy<'static>) -> F,
    F: Future<Output = Result<R, Error>>,
{
    if stopped.load(Ordering::SeqCst) {
        return Err(Error::failed(SHUTTING_DOWN));
    }
    let Some(connection) = connection else {
        return Err(Error::failed("not connected to the session bus"));
    };
    work(uncached_proxy(connection).await?).await
}

/// Follow a signal stream for as long as the object `thread` came from
/// lives: `open` subscribes on the D-Bus thread, and each item reaches
/// `deliver` on the Qt thread, in order. It stops when the object is gone or
/// the stream ends (the bus connection closed). Without a connection (the
/// self-test) there is nothing to follow.
pub fn follow<T, O, F, S, D>(thread: CxxQtThread<T>, open: O, deliver: D)
where
    T: Threading + 'static,
    O: FnOnce(zbus::Connection) -> F + Send + 'static,
    F: Future<Output = Result<S, Error>> + Send + 'static,
    S: Stream + Unpin + Send + 'static,
    S::Item: Send + 'static,
    D: Fn(Pin<&mut T>, S::Item) + Send + Sync + 'static,
{
    let Some(connection) = CONNECTION.get().cloned() else {
        return;
    };
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!(%error, "no D-Bus runtime to follow the service on");
            return;
        }
    };
    let deliver = Arc::new(deliver);
    runtime.spawn(async move {
        let mut items = match open(connection).await {
            Ok(items) => items,
            Err(error) => {
                tracing::info!(%error, "cannot follow the service");
                return;
            }
        };
        while let Some(item) = items.next().await {
            let deliver = Arc::clone(&deliver);
            if thread.queue(move |object| deliver(object, item)).is_err() {
                // The object is gone: nobody left to tell.
                break;
            }
        }
    });
}

/// Call `changed` on the Qt thread whenever one of `properties` of
/// `dev.soldunov.wye1` changes ([`Change::Moved`]), when a service takes the
/// bus name ([`Change::Restarted`]), and once as soon as the subscription
/// stands, for anything that changed while it was being set up. A burst of
/// changes (one configuration change moves `ConfigRevision`, `Status` and
/// `Tray`) arrives as one call. `changed` reads what it needs itself.
///
/// The service leaving the bus (TRAY-17 "Quit Wye") is not a change: a read
/// then would start it again through D-Bus activation.
pub fn watch<T, D>(thread: CxxQtThread<T>, properties: &'static [&'static str], changed: D)
where
    T: Threading + 'static,
    D: Fn(Pin<&mut T>, Change) + Send + Sync + 'static,
{
    let queued = Arc::new(AtomicBool::new(false));
    let delivered = Arc::clone(&queued);
    follow(
        thread,
        move |connection| async move {
            let items = changes(connection, properties).await?;
            Ok(items.filter(move |change| enqueue_change(&queued, *change)))
        },
        move |object, change| {
            // Cleared before reading, so a change during the read is not lost.
            delivered.store(false, Ordering::SeqCst);
            changed(object, change);
        },
    );
}

/// Claim a delivery slot for `change`. A restart always gets its own
/// callback because it asks for a full read.
fn enqueue_change(queued: &AtomicBool, change: Change) -> bool {
    !queued.swap(true, Ordering::SeqCst) || change == Change::Restarted
}

/// Deliver `result` on `thread` or log that the object is gone.
fn queue<T, R, D>(thread: &CxxQtThread<T>, deliver: D, result: Result<R, Error>)
where
    T: Threading + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    if let Err(error) = thread.queue(move |object| deliver(object, result)) {
        tracing::debug!("dropped a service result: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use wye_api::names::{BUS_NAME, OBJECT_PATH};

    use wye_ui_model::test_support::bus::PrivateBus;

    use super::*;

    /// Counts reads reaching the service.
    struct FakeService {
        config_revision: u64,
        reads: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "dev.soldunov.wye1")]
    impl FakeService {
        /// Return the revision and count the read.
        #[zbus(property)]
        fn config_revision(&self) -> u64 {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.config_revision
        }
    }

    #[test]
    fn moves_coalesce_while_waiting_for_qt_but_restarts_do_not() {
        let queued = AtomicBool::new(false);
        assert!(enqueue_change(&queued, Change::Moved));
        assert!(!enqueue_change(&queued, Change::Moved));
        assert!(enqueue_change(&queued, Change::Restarted));
        queued.store(false, Ordering::SeqCst);
        assert!(enqueue_change(&queued, Change::Moved));
    }

    #[test]
    fn without_a_connection_the_call_fails_cleanly() {
        let runtime = runtime().expect("runtime");
        let result: Result<(), Error> =
            runtime.block_on(call(&NEVER, None, |_proxy| async { Ok(()) }));
        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
    }

    #[tokio::test]
    async fn key_50_once_shutdown_began_no_call_reaches_the_service() {
        let bus = PrivateBus::start();
        let reads = Arc::new(AtomicUsize::new(0));
        let service = bus
            .builder()
            .name(BUS_NAME)
            .expect("name")
            .serve_at(
                OBJECT_PATH,
                FakeService {
                    config_revision: 1,
                    reads: Arc::clone(&reads),
                },
            )
            .expect("served")
            .build()
            .await
            .expect("service");
        let client = bus.builder().build().await.expect("client");
        let stopped = AtomicBool::new(false);
        let read = |proxy: Wye1Proxy<'static>| async move { Ok(proxy.config_revision().await?) };

        assert_eq!(call(&stopped, Some(&client), read).await.ok(), Some(1));

        stopped.store(true, Ordering::SeqCst);
        let result = call(&stopped, Some(&client), read).await;
        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "the second call stayed home"
        );
        drop(service);
    }
}
