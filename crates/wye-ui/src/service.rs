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
use wye_ui_model::edits::Call;
use wye_ui_model::service::{Change, Service, changes};
use wye_ui_model::settings::sync::Delta;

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

static SERVICE: OnceLock<Service> = OnceLock::new();

/// Remember the session-bus connection `crate::host` opened.
pub fn set_connection(connection: zbus::Connection) {
    if SERVICE.set(Service::new(connection)).is_err() {
        tracing::warn!("the session-bus connection was already set");
    }
}

/// Call the service with `work` and hand its result to `deliver` on the Qt
/// thread that owns the object `thread` came from.
///
/// Without a connection (the self-test, or a failed start) `deliver` gets
/// [`Error::Failed`]; so it does once the service was asked to quit
/// ([`Service::call`]). When the object is gone by the time the result is
/// ready, the result is dropped and logged.
pub fn request<T, W, F, R, D>(thread: CxxQtThread<T>, work: W, deliver: D)
where
    T: Threading + 'static,
    W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    spawn(thread, call(work), deliver);
}

/// Run a window's `call`, if there is one, as [`request`] does, and hand
/// `answered` its ID and the answer.
pub fn run<T>(
    thread: CxxQtThread<T>,
    call: Option<Call>,
    answered: fn(Pin<&mut T>, i32, Result<Option<Delta>, Error>),
) where
    T: Threading + 'static,
{
    let Some(call) = call else { return };
    let id = call.id;
    request(
        thread,
        move |proxy| async move { call.run(&proxy).await },
        move |window, answer| answered(window, id, answer),
    );
}

/// Ask the service to quit ([`Service::quit`]), then run `done` on the Qt
/// thread that owns the object `thread` came from, whether it answered or not.
pub fn quit_service<T, D>(thread: CxxQtThread<T>, done: D)
where
    T: Threading + 'static,
    D: FnOnce(Pin<&mut T>) + Send + 'static,
{
    let quit = async {
        if let Some(service) = SERVICE.get() {
            service.quit().await;
        }
        Ok(())
    };
    spawn(thread, quit, |object, _| done(object));
}

/// Run `work` on the runtime and queue its result to `thread` for `deliver`. It
/// looks for no service and starts none: the rest of an operation [`request`]
/// began holds the proxy it calls on (TRAY-17).
pub fn spawn<T, F, R, D>(thread: CxxQtThread<T>, work: F, deliver: D)
where
    T: Threading + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Pin<&mut T>, Result<R, Error>) + Send + 'static,
{
    match runtime() {
        Ok(runtime) => {
            runtime.spawn(async move { queue(&thread, deliver, work.await) });
        }
        Err(error) => {
            let message = format!("no D-Bus runtime: {error}");
            queue(&thread, deliver, Err(Error::failed(message)));
        }
    }
}

/// Run `work` against the service, or fail without a connection.
async fn call<W, F, R>(work: W) -> Result<R, Error>
where
    W: FnOnce(Wye1Proxy<'static>) -> F,
    F: Future<Output = Result<R, Error>>,
{
    match SERVICE.get() {
        Some(service) => service.call(work).await,
        None => Err(Error::failed("not connected to the session bus")),
    }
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
    let Some(service) = SERVICE.get() else {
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
        let mut items = match open(service.connection().clone()).await {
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

/// Watch `properties` using [`changes`] and call `changed` on the Qt thread.
/// While a callback waits, moves coalesce and each restart is delivered.
/// The next slot opens before the callback reads so a later move can still queue.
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
    use super::*;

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
        let result: Result<(), Error> = runtime.block_on(call(|_proxy| async { Ok(()) }));
        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
    }
}
