//! Test fixtures: a private session bus (`dbus-daemon` with a generated
//! config that has no `servicedir`, killed when dropped), a throwaway desktop with two
//! fake browsers, and the service running on both with fake platform
//! integrations.

#![allow(
    dead_code,
    reason = "each test file uses the part of the fixtures it needs"
)]

use std::ffi::OsString;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use wye_service::ServiceContext;
use wye_service::platform::fake::FakePlatform;
use wye_service::run::{self, Environment};

pub mod hosts;
#[path = "../../../wye-native-host/src/test_bus.rs"]
mod test_bus;

pub use test_bus::PrivateBus;

/// Desktop IDs of the fake browsers.
pub const ONE: &str = "fake-one.desktop";
pub const TWO: &str = "fake-two.desktop";

/// How long [`eventually`] waits.
const PATIENCE: Duration = Duration::from_secs(5);

impl PrivateBus {
    /// A new connection to this bus.
    pub async fn connect(&self) -> zbus::Connection {
        self.builder()
            .build()
            .await
            .expect("connected to the private bus")
    }

    /// A connection to this bus, not made yet: the service serves its
    /// objects through it (`run::start`).
    pub fn builder(&self) -> zbus::connection::Builder<'static> {
        zbus::connection::Builder::address(self.address()).expect("the address parses")
    }

    /// A new connection to this bus serving `interface` at `path`, for a
    /// fake the service calls.
    ///
    /// Served through the builder: `object_server().at()` on a connection
    /// that is already reading drops a call that arrives before zbus has
    /// started dispatching, and its caller waits forever (R2-SERVICE-O01).
    pub async fn serving(
        &self,
        path: &'static str,
        interface: impl zbus::object_server::Interface,
    ) -> zbus::Connection {
        self.builder()
            .serve_at(path, interface)
            .expect("served")
            .build()
            .await
            .expect("connected to the private bus")
    }
}

/// Temporary XDG directories with two fake browsers, "Fake One" and "Fake
/// Two", and an empty `/proc`.
pub struct Desktop {
    dir: TempDir,
}

impl Desktop {
    pub fn new() -> Self {
        let desktop = Self {
            dir: tempfile::tempdir().expect("temp dir"),
        };
        for sub in [
            "home",
            "config",
            "data/applications",
            "sysdata",
            "state",
            "proc",
        ] {
            fs::create_dir_all(desktop.path(sub)).expect("dir");
        }
        desktop.app(ONE, "Fake One", "fake-one %u", true);
        desktop.app(TWO, "Fake Two", "fake-two %u", true);
        desktop
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Install a desktop entry; `web` makes it a browser.
    pub fn app(&self, id: &str, name: &str, exec: &str, web: bool) {
        let mime = if web {
            "MimeType=x-scheme-handler/http;x-scheme-handler/https;\n"
        } else {
            ""
        };
        self.write(
            &format!("data/applications/{id}"),
            &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n{mime}"),
        );
    }

    pub fn config(&self, text: &str) {
        self.write("config/wye/config.toml", text);
    }

    /// A fake process in this desktop's `/proc`.
    pub fn process(&self, pid: u32, comm: &str, parent: u32, cgroup: &str) {
        let dir = format!("proc/{pid}");
        self.write(&format!("{dir}/comm"), &format!("{comm}\n"));
        self.write(
            &format!("{dir}/status"),
            &format!("Name:\t{comm}\nPPid:\t{parent}\n"),
        );
        self.write(
            &format!("{dir}/stat"),
            &format!("{pid} ({comm}) S {parent} 0 0\n"),
        );
        self.write(&format!("{dir}/cgroup"), &format!("0::{cgroup}\n"));
        self.write(&format!("{dir}/environ"), "");
    }

    pub fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("written");
    }

    /// The service's view of this desktop.
    pub fn environment(&self) -> Environment {
        let root: &Path = self.dir.path();
        let vars = [
            ("HOME", root.join("home")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("sysdata")),
            ("XDG_CONFIG_DIRS", root.join("sysconfig")),
            ("XDG_STATE_HOME", root.join("state")),
            ("XDG_CURRENT_DESKTOP", PathBuf::from("Test")),
            ("PATH", root.join("bin")),
        ];
        let lookup = |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        };
        Environment {
            proc_root: root.join("proc"),
            ..Environment::from_lookup(lookup).expect("a home directory")
        }
    }
}

/// The service on a private bus with fake integrations, and a client.
pub struct Service {
    pub ctx: ServiceContext,
    pub fakes: FakePlatform,
    pub client: zbus::Connection,
    pub desktop: Desktop,
    // Dropped last: the connections need the daemon.
    pub bus: PrivateBus,
}

impl Service {
    /// Start one with `config` as `config.toml`, or `None` without
    /// `dbus-daemon`.
    pub async fn start(config: &str) -> Option<Self> {
        Self::start_with(config, |_| {}).await
    }

    /// Every launched command line, oldest first.
    pub fn launched(&self) -> Vec<Vec<String>> {
        self.fakes
            .launcher
            .launched()
            .into_iter()
            .map(|launch| {
                std::iter::once(launch.command.program)
                    .chain(launch.command.args)
                    .collect()
            })
            .collect()
    }
}

/// Wait until `check` holds, up to five seconds.
pub async fn eventually<F: Future<Output = bool>>(what: &str, check: impl Fn() -> F) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while tokio::time::Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Wye's own desktop ID.
pub const WYE: &str = "dev.soldunov.wye.desktop";

impl Desktop {
    /// The service's view of this desktop on `desktop`
    /// (`XDG_CURRENT_DESKTOP`), for example `KDE`.
    pub fn environment_on(&self, desktop: &str) -> Environment {
        let environment = self.environment();
        Environment {
            xdg: wye_desktop::XdgDirs {
                current_desktops: vec![desktop.to_owned()],
                ..environment.xdg.clone()
            },
            ..environment
        }
    }

    /// Install Wye's own desktop entry, which `MakeDefault` needs.
    pub fn install_wye(&self) {
        self.app(WYE, "Wye", "wye open %u", true);
    }

    /// A file's text, or empty when it is missing.
    pub fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap_or_default()
    }

    /// Replace a file the way editors do: write a temporary file next to it
    /// and rename it over.
    pub fn replace(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        let temp = path.with_extension("tmp-save");
        fs::write(&temp, text).expect("written");
        fs::rename(&temp, &path).expect("renamed");
    }
}

impl Service {
    /// A `dev.soldunov.wye1` proxy for the client.
    pub async fn wye(&self) -> wye_api::proxy::Wye1Proxy<'static> {
        wye_api::proxy::Wye1Proxy::new(&self.client)
            .await
            .expect("proxy")
    }

    /// A `dev.soldunov.wye1` proxy for the client that asks the service for
    /// every property read.
    pub async fn uncached_wye(&self) -> wye_api::proxy::Wye1Proxy<'static> {
        wye_api::proxy::Wye1Proxy::builder(&self.client)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .expect("uncached proxy")
    }

    /// The `Status` property as the service reports it now, decoded. Read
    /// without the proxy's cache, which a signal sent for an earlier change
    /// can fill with that change's value.
    pub async fn status(&self) -> wye_api::status::Status {
        let text = self.uncached_wye().await.status().await.expect("Status");
        wye_api::json::decode("Status", &text).expect("Status JSON")
    }
}

/// The `Tray` property of `wye`, decoded.
pub async fn tray(wye: &wye_api::proxy::Wye1Proxy<'_>) -> wye_api::tray::TrayMenu {
    let text = wye.tray().await.expect("the Tray property");
    serde_json::from_str(&text).expect("Tray is JSON")
}

impl Service {
    /// Like [`Service::start`], with `prepare` run on the desktop first:
    /// for files the service reads once, such as the history, which a
    /// startup task may load before a test could write it.
    pub async fn start_with(config: &str, prepare: impl FnOnce(&Desktop)) -> Option<Self> {
        let bus = PrivateBus::start()?;
        let desktop = Desktop::new();
        desktop.config(config);
        prepare(&desktop);
        let fakes = FakePlatform::default();
        let ctx = ServiceContext::new(fakes.platform());
        ctx.set_environment(desktop.environment());
        let (_service, _tasks) = run::start(bus.builder(), &ctx)
            .await
            .expect("service started");
        let client = bus.connect().await;
        Some(Self {
            ctx,
            fakes,
            client,
            desktop,
            bus,
        })
    }
}
