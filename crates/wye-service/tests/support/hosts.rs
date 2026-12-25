//! Fake picker and window hosts for the picker round trip (PIPE-13,
//! ADV-12): each owns a host's name on the service's private bus and
//! records what the service asks of it.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Semaphore;
use wye_api::context;
use wye_api::names::{
    GNOME_BUS_NAME, GNOME_OBJECT_PATH, GTK_BUS_NAME, GTK_OBJECT_PATH, UI_BUS_NAME, UI_OBJECT_PATH,
};
use wye_api::picker::PickerRequest;
use wye_api::proxy::Wye1Proxy;
use zbus::zvariant::Value;

use super::{Service, TWO, eventually};

pub const URL: &str = "https://example.com/";
pub const PICKER: &str = "[browsers]\nprimary = { picker = true }\n";

/// GNOME Shell's own name, which makes the session a GNOME one (ADV-12).
const SHELL_NAME: &str = "org.gnome.Shell";

/// One call a fake host received.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Show {
        id: String,
        request: Box<PickerRequest>,
    },
    Close {
        id: String,
    },
    Menu,
    Window {
        window: String,
        argument: String,
    },
}

/// How long a fake picker host takes over its calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct Slow {
    /// Before the first request it receives is shown.
    pub first_show: Duration,
    /// Before `ClosePicker` returns.
    pub close: Duration,
}

#[derive(Clone, Default)]
pub struct FakeUi {
    calls: Arc<Mutex<Vec<Call>>>,
    received: Arc<AtomicUsize>,
    refusing: Arc<AtomicBool>,
    slow: Slow,
    close_gate: Option<Arc<Semaphore>>,
}

impl FakeUi {
    /// A fake host that takes `slow` over its picker calls.
    pub fn slow(slow: Slow) -> Self {
        Self {
            slow,
            ..Self::default()
        }
    }

    /// Returns a host and the gate that lets its close calls return.
    pub fn blocked_close() -> (Self, Arc<Semaphore>) {
        let gate = Arc::new(Semaphore::new(0));
        (
            Self {
                close_gate: Some(gate.clone()),
                ..Self::default()
            },
            gate,
        )
    }

    /// Fail every `ShowPicker` from now on.
    pub fn refuse(&self) {
        self.refusing.store(true, Ordering::SeqCst);
    }

    /// How many `ShowPicker` calls arrived, shown yet or not.
    pub fn received(&self) -> usize {
        self.received.load(Ordering::SeqCst)
    }

    fn record(&self, call: Call) {
        self.calls.lock().expect("not poisoned").push(call);
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("not poisoned").clone()
    }

    pub fn shown(&self) -> Vec<(String, PickerRequest)> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Show { id, request } => Some((id, *request)),
                _ => None,
            })
            .collect()
    }

    /// Whether the host was asked to close request `id`.
    pub fn closed(&self, id: &str) -> bool {
        self.calls().contains(&Call::Close { id: id.to_owned() })
    }
}

struct PickerHost(FakeUi);

#[allow(
    clippy::unused_self,
    reason = "the fake serves the whole interface; members it ignores still take their arguments"
)]
#[zbus::interface(name = "dev.soldunov.wye.PickerHost1")]
impl PickerHost {
    /// Records the request as shown, after [`Slow::first_show`] for the
    /// first one. Fails after [`FakeUi::refuse`].
    async fn show_picker(&self, request_id: &str, request: &str) -> zbus::fdo::Result<()> {
        if self.0.refusing.load(Ordering::SeqCst) {
            return Err(zbus::fdo::Error::Failed("refused".to_owned()));
        }
        let request = serde_json::from_str(request)
            .map_err(|error| zbus::fdo::Error::InvalidArgs(error.to_string()))?;
        if self.0.received.fetch_add(1, Ordering::SeqCst) == 0 {
            tokio::time::sleep(self.0.slow.first_show).await;
        }
        self.0.record(Call::Show {
            id: request_id.to_owned(),
            request: Box::new(request),
        });
        Ok(())
    }

    /// Records the close for `request_id`, then waits for any gate and delay.
    async fn close_picker(&self, request_id: &str) {
        self.0.record(Call::Close {
            id: request_id.to_owned(),
        });
        if let Some(gate) = &self.0.close_gate {
            let _permit = gate.acquire().await.expect("close gate");
        }
        tokio::time::sleep(self.0.slow.close).await;
    }

    fn show_menu(&self, menu: &str) {
        let _ = menu;
        self.0.record(Call::Menu);
    }
}

struct Windows(FakeUi);

#[allow(
    clippy::unused_self,
    reason = "the fake serves the whole interface; Quit has nothing to record"
)]
#[zbus::interface(name = "dev.soldunov.wye.Windows1")]
impl Windows {
    fn show_window(&self, window: &str, argument: &str) {
        self.0.record(Call::Window {
            window: window.to_owned(),
            argument: argument.to_owned(),
        });
    }

    fn quit(&self) {}
}

pub struct BrokenWindows;

#[allow(
    clippy::unused_self,
    reason = "the D-Bus test host always rejects window requests"
)]
#[zbus::interface(name = "dev.soldunov.wye.Windows1")]
impl BrokenWindows {
    fn show_window(&self, window: &str, argument: &str) -> zbus::fdo::Result<()> {
        let _ = (window, argument);
        Err(zbus::fdo::Error::Failed("GTK failed".to_owned()))
    }
}

/// The fake Qt host, owning its name on the service's bus.
pub async fn fake_ui(service: &Service) -> (FakeUi, zbus::Connection) {
    fake_ui_as(service, FakeUi::default()).await
}

/// [`fake_ui`] behaving as `ui` does.
pub async fn fake_ui_as(service: &Service, ui: FakeUi) -> (FakeUi, zbus::Connection) {
    let connection = service
        .bus
        .builder()
        .serve_at(UI_OBJECT_PATH, PickerHost(ui.clone()))
        .expect("served")
        .serve_at(UI_OBJECT_PATH, Windows(ui.clone()))
        .expect("served")
        .build()
        .await
        .expect("connected to the private bus");
    connection.request_name(UI_BUS_NAME).await.expect("name");
    (ui, connection)
}

/// The GNOME Shell extension's picker.
pub async fn gnome_picker(service: &Service) -> (FakeUi, zbus::Connection) {
    gnome_picker_as(service, FakeUi::default()).await
}

/// [`gnome_picker`] behaving as `ui` does.
pub async fn gnome_picker_as(service: &Service, ui: FakeUi) -> (FakeUi, zbus::Connection) {
    let connection = service
        .bus
        .serving(GNOME_OBJECT_PATH, PickerHost(ui.clone()))
        .await;
    connection.request_name(GNOME_BUS_NAME).await.expect("name");
    (ui, connection)
}

/// A GTK host serving `interface` at its path.
async fn gtk_serving(
    service: &Service,
    interface: impl zbus::object_server::Interface,
) -> zbus::Connection {
    let connection = service.bus.serving(GTK_OBJECT_PATH, interface).await;
    connection.request_name(GTK_BUS_NAME).await.expect("name");
    connection
}

/// A GTK host that serves the windows only.
pub async fn gtk_windows(service: &Service) -> (FakeUi, zbus::Connection) {
    let ui = FakeUi::default();
    let connection = gtk_serving(service, Windows(ui.clone())).await;
    (ui, connection)
}

/// The GTK host once it also serves the picker and the tray popup.
pub async fn gtk_host(service: &Service) -> (FakeUi, zbus::Connection) {
    let (ui, connection) = gtk_windows(service).await;
    connection
        .object_server()
        .at(GTK_OBJECT_PATH, PickerHost(ui.clone()))
        .await
        .expect("served");
    (ui, connection)
}

/// A GTK host whose `Windows1` always fails.
pub async fn broken_gtk_windows(service: &Service) -> zbus::Connection {
    gtk_serving(service, BrokenWindows).await
}

/// GNOME Shell itself: owning `org.gnome.Shell` makes the session a GNOME
/// one for the service (ADV-12), whatever `XDG_CURRENT_DESKTOP` says.
pub async fn gnome_session(service: &Service) -> zbus::Connection {
    let connection = service.bus.connect().await;
    connection.request_name(SHELL_NAME).await.expect("name");
    connection
}

/// The picker configuration with `advanced.frontend` set (ADV-12).
pub fn with_frontend(frontend: &str) -> String {
    format!("{PICKER}\n[advanced]\nfrontend = \"{frontend}\"\n")
}

pub fn cli() -> HashMap<&'static str, Value<'static>> {
    HashMap::from([(context::ENTRY, Value::from("cli"))])
}

/// [`Service::wye`] of `service`, as a function.
pub async fn wye(service: &Service) -> Wye1Proxy<'static> {
    service.wye().await
}

/// The service as the host on `connection` calls it: only the host a picker
/// request was sent to may answer it.
pub async fn answering(connection: &zbus::Connection) -> Wye1Proxy<'static> {
    Wye1Proxy::new(connection).await.expect("proxy")
}

pub fn two() -> String {
    format!(r#"{{"app":"{TWO}"}}"#)
}

pub async fn shown_count(ui: &FakeUi, count: usize) {
    eventually("the picker to be shown", || async {
        ui.shown().len() >= count
    })
    .await;
}

/// Whether `ui` was asked for a window.
pub fn opened_a_window(ui: &FakeUi) -> bool {
    ui.calls()
        .iter()
        .any(|call| matches!(call, Call::Window { .. }))
}

/// Release `name` from `connection` until `done` holds. The service may
/// not follow the name yet when it is first released, so the name is taken
/// and released again until the service reacts.
pub async fn release_until<F: Future<Output = bool>>(
    connection: &zbus::Connection,
    name: &str,
    what: &str,
    done: impl Fn() -> F,
) {
    for _ in 0..10 {
        // Already the owner the first time: taking it again changes nothing.
        connection.request_name(name).await.expect("name");
        connection.release_name(name).await.expect("released");
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < deadline {
            if done().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    panic!("timed out waiting for {what}");
}
