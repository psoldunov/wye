//! The D-Bus side of `wye-gtk`: a tokio runtime on a background thread runs
//! every zbus future, and the GTK main context awaits the results.
//!
//! [`with_bus`] makes the session bus the windows' for as long as the
//! application runs: the runtime's handle and the connection `crate::host`
//! opened, kept on the main thread (every call below is made there). A
//! window calls [`request`]: the work is spawned on the runtime and a local
//! future on the main context awaits it, so GTK never blocks on D-Bus and
//! the result reaches the window on its own thread. A window that shows
//! what the service holds calls [`watch`] once instead of polling: the
//! service announces every property change (`PropertiesChanged`,
//! `docs/dbus-api.md`), and [`follow`] carries any other signal stream the
//! same way. Both return a [`Subscription`]: keep it in the object that
//! shows the data, and dropping that object stops it.
//!
//! The callbacks run on the main thread and are `'static`: capture widgets
//! and objects weakly (`glib::clone!(#[weak] …)`), so a window closed while
//! a call is in flight is simply not updated.
//!
//! The KDE host (crates/wye-ui/src/service.rs) offers the same calls over
//! Qt's thread; the delivery here is `GLib`'s own.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use futures_lite::{Stream, StreamExt as _};
use gtk::glib;
use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;
use wye_api::Error;
use wye_api::proxy::Wye1Proxy;
use wye_ui_model::service::{Change, Service, changes};

/// The D-Bus thread's name, as `top` and `gdb` show it.
const THREAD_NAME: &str = "wye-gtk-dbus";

/// A runtime for the D-Bus futures: one worker thread is plenty, every
/// call is I/O-bound and short. The caller owns it and shuts it down after
/// the application.
///
/// # Errors
///
/// When the runtime cannot be started (no threads left).
pub fn new_runtime() -> anyhow::Result<Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name(THREAD_NAME)
        .enable_all()
        .build()?)
}

/// What the windows reach the service through.
#[derive(Debug, Clone)]
struct Bus {
    runtime: Handle,
    service: Arc<Service>,
}

thread_local! {
    /// The bus of [`with_bus`], on the main thread; `None` outside it (the
    /// self-test, which never touches the session bus).
    static BUS: RefCell<Option<Bus>> = const { RefCell::new(None) };
}

fn bus() -> Option<Bus> {
    BUS.with_borrow(Clone::clone)
}

/// Run `application` with `connection` as the windows' session bus, its
/// futures on `runtime`. Call it on the main thread.
pub fn with_bus<T>(
    runtime: Handle,
    connection: zbus::Connection,
    application: impl FnOnce() -> T,
) -> T {
    let previous = BUS.replace(Some(Bus {
        runtime,
        service: Arc::new(Service::new(connection)),
    }));
    let result = application();
    BUS.set(previous);
    result
}

/// Call the service with `work` and hand its result to `deliver` on the GTK
/// main context. Call it from the main thread.
///
/// Without a bus (the self-test, or a failed start) `deliver` gets
/// [`Error::Failed`].
pub fn request<W, F, R, D>(work: W, deliver: D)
where
    W: FnOnce(Wye1Proxy<'static>) -> F + Send + 'static,
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Result<R, Error>) + 'static,
{
    let task = bus().map(|bus| {
        bus.runtime
            .spawn(async move { bus.service.call(work).await })
    });
    hand_over(task, deliver);
}

/// Run `work`, the rest of an operation [`request`] began, on the D-Bus thread
/// and hand its result to `deliver` as [`request`] does. It looks for no service
/// and starts none: `work` holds the proxy it calls on (TRAY-17).
pub fn spawn<F, R, D>(work: F, deliver: D)
where
    F: Future<Output = Result<R, Error>> + Send + 'static,
    R: Send + 'static,
    D: FnOnce(Result<R, Error>) + 'static,
{
    hand_over(bus().map(|bus| bus.runtime.spawn(work)), deliver);
}

/// Hand the result of `task` to `deliver` on the GTK main context, or
/// [`Error::Failed`] when it stopped or, without a bus, there is none.
fn hand_over<R: 'static>(
    task: Option<JoinHandle<Result<R, Error>>>,
    deliver: impl FnOnce(Result<R, Error>) + 'static,
) {
    glib::spawn_future_local(async move {
        let result = match task {
            Some(task) => task.await.unwrap_or_else(|error| {
                Err(Error::failed(format!("the D-Bus call stopped: {error}")))
            }),
            None => Err(Error::failed("not connected to the session bus")),
        };
        deliver(result);
    });
}

/// Ask the service to quit ([`Service::quit`]), then run `done` on the GTK main
/// context, whether it answered or not.
pub fn quit_service(done: impl FnOnce() + 'static) {
    let asked = bus().map(|bus| bus.runtime.spawn(async move { bus.service.quit().await }));
    glib::spawn_future_local(async move {
        if let Some(asked) = asked
            && let Err(error) = asked.await
        {
            tracing::warn!(%error, "the call that asks the service to quit stopped");
        }
        done();
    });
}

/// A stream followed for an object on the main thread. Dropping it stops
/// both ends: the subscription on the D-Bus thread and the local future
/// that hands items to the callback.
#[must_use = "dropping the subscription stops it"]
#[derive(Debug, Default)]
pub struct Subscription {
    remote: Option<tokio::task::AbortHandle>,
    local: Option<glib::JoinHandle<()>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(remote) = self.remote.take() {
            remote.abort();
        }
        if let Some(local) = self.local.take() {
            local.abort();
        }
    }
}

/// Follow a signal stream until the returned [`Subscription`] is dropped:
/// `open` subscribes on the D-Bus thread, and each item reaches `deliver` on
/// the main context, in order. It also stops when the stream ends (the bus
/// connection closed). Without a bus (the self-test) there is nothing to
/// follow. Call it from the main thread.
pub fn follow<O, F, S, D>(open: O, deliver: D) -> Subscription
where
    O: FnOnce(zbus::Connection) -> F + Send + 'static,
    F: Future<Output = Result<S, Error>> + Send + 'static,
    S: Stream + Unpin + Send + 'static,
    S::Item: Send + 'static,
    D: Fn(S::Item) + 'static,
{
    let Some(bus) = bus() else {
        return Subscription::default();
    };
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let remote = bus.runtime.spawn(async move {
        let mut items = match open(bus.service.connection().clone()).await {
            Ok(items) => items,
            Err(error) => {
                tracing::info!(%error, "cannot follow the service");
                return;
            }
        };
        while let Some(item) = items.next().await {
            if sender.send(item).is_err() {
                // The main-thread end is gone: nobody left to tell.
                break;
            }
        }
    });
    let local = glib::spawn_future_local(async move {
        while let Some(item) = receiver.recv().await {
            deliver(item);
        }
    });
    Subscription {
        remote: Some(remote.abort_handle()),
        local: Some(local),
    }
}

/// Watch `properties` using [`changes`] and call `changed` on the main context.
/// Changes before the main loop goes idle share a callback. Keep the returned
/// subscription alive for as long as the window wants updates.
pub fn watch<D>(properties: &'static [&'static str], changed: D) -> Subscription
where
    D: Fn(Change) + 'static,
{
    let batch = Rc::new(Batch {
        pending: Cell::new(None),
        changed,
    });
    follow(
        move |connection| changes(connection, properties),
        move |change| Batch::add(&batch, change),
    )
}

/// The changes waiting for the main loop's next idle moment.
struct Batch<D> {
    pending: Cell<Option<Change>>,
    changed: D,
}

impl<D: Fn(Change) + 'static> Batch<D> {
    /// Batch `change` into the next idle callback, keeping a pending restart.
    fn add(this: &Rc<Self>, change: Change) {
        let waiting = this.pending.get();
        if waiting != Some(Change::Restarted) {
            this.pending.set(Some(change));
        }
        if waiting.is_some() {
            return;
        }
        let batch: Weak<Self> = Rc::downgrade(this);
        let context = glib::MainContext::ref_thread_default();
        context.spawn_local_with_priority(glib::Priority::DEFAULT_IDLE, async move {
            let Some(batch) = batch.upgrade() else { return };
            if let Some(change) = batch.pending.take() {
                (batch.changed)(change);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_before_the_loop_is_idle_are_one_call() {
        let context = glib::MainContext::new();
        let calls = Rc::new(RefCell::new(Vec::new()));
        context
            .with_thread_default(|| {
                let seen = Rc::clone(&calls);
                let batch = Rc::new(Batch {
                    pending: Cell::new(None),
                    changed: move |change| seen.borrow_mut().push(change),
                });
                Batch::add(&batch, Change::Moved);
                Batch::add(&batch, Change::Moved);
                Batch::add(&batch, Change::Restarted);
                while context.iteration(false) {}
                Batch::add(&batch, Change::Moved);
                while context.iteration(false) {}
            })
            .expect("the test owns its context");
        assert_eq!(*calls.borrow(), [Change::Restarted, Change::Moved]);
    }

    #[test]
    fn without_a_bus_a_request_fails_and_nothing_is_followed() {
        let context = glib::MainContext::new();
        let answer = context.block_on(async {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            request(
                |proxy| async move { proxy.picker_cancelled("1").await },
                move |result| {
                    let _ = sender.send(result);
                },
            );
            receiver.await.expect("delivered")
        });
        assert!(matches!(answer, Err(Error::Failed(_))), "{answer:?}");
        assert!(watch(&["ConfigRevision"], |_| {}).remote.is_none());
    }
}
