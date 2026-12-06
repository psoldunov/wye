//! A private session bus for end-to-end tests, optionally able to start
//! `wye service` through D-Bus activation from a temporary `servicedir`.

use std::ffi::OsString;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wye_api::names::BUS_NAME;

use crate::support::Desktop;

const DAEMON: &str = "dbus-daemon";

/// A running `dbus-daemon`, killed with anything it started when dropped.
pub struct PrivateBus {
    daemon: Child,
    pub address: String,
}

impl PrivateBus {
    /// A bus whose activatable services include `wye service`, running with
    /// `desktop`'s environment.
    ///
    /// # Panics
    ///
    /// If a D-Bus tool is missing, the fixture files cannot be written or the
    /// daemon fails to start.
    pub fn with_wye_activatable(desktop: &Desktop) -> Self {
        let service = format!(
            "[D-BUS Service]\nName={BUS_NAME}\nExec={} service\n",
            env!("CARGO_BIN_EXE_wye")
        );
        Self::with_service(desktop, &service, &[])
    }

    /// Start a private bus using `service` as Wye's service file. The
    /// activated service inherits `desktop`'s environment with `extra` applied
    /// last.
    ///
    /// # Panics
    ///
    /// If a D-Bus tool is missing, the fixture files cannot be written or the
    /// daemon fails to start.
    pub fn with_service(desktop: &Desktop, service: &str, extra: &[(&str, OsString)]) -> Self {
        let program = require_tools();
        let services = desktop.path("dbus-services");
        std::fs::create_dir_all(&services).expect("servicedir");
        std::fs::write(services.join(format!("{BUS_NAME}.service")), service)
            .expect("service file");
        let socket = desktop.path("bus");
        let config = desktop.path("bus.conf");
        std::fs::write(&config, config_file(&socket, Some(&services))).expect("bus config");
        let mut command = Command::new(program);
        command
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .env_clear()
            .envs(desktop.env())
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", socket.display()),
            )
            .envs(extra.iter().map(|(name, value)| (*name, value)));
        Self::spawn(command)
    }

    /// A plain session bus with no activatable services. Its generated
    /// config has no `servicedir`, unlike `--session`, whose system config
    /// lists the installed packages' service files (portals, secret
    /// services, an installed `wye-ui`) and would start them.
    ///
    /// # Panics
    ///
    /// If a D-Bus tool is missing, the config cannot be written or the daemon
    /// fails to start.
    pub fn plain(desktop: &Desktop) -> Self {
        let program = require_tools();
        let socket = desktop.path("bus");
        let config = desktop.path("bus.conf");
        std::fs::write(&config, config_file(&socket, None)).unwrap();
        let mut command = Command::new(program);
        command
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"]);
        Self::spawn(command)
    }

    /// Run `command` as the private daemon and return it with its bus address.
    /// Activated services inherit stderr, so a pipe could hold the test
    /// harness open.
    ///
    /// # Panics
    ///
    /// If the daemon fails to start or print an address.
    fn spawn(mut command: Command) -> Self {
        let mut daemon = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon starts");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("piped"))
            .read_line(&mut address)
            .expect("dbus-daemon prints its address");
        let bus = Self {
            daemon,
            address: address.trim().to_owned(),
        };
        assert!(!bus.address.is_empty(), "dbus-daemon printed no address");
        bus
    }

    /// Whether `dev.soldunov.wye` is owned on this bus, via `dbus-send`.
    pub fn service_running(&self) -> bool {
        self.name_owner_pid().is_some()
    }

    /// Wait up to five seconds for the service to own its name.
    pub fn wait_for_service(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.service_running() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    /// The service's process ID, when it runs.
    fn name_owner_pid(&self) -> Option<u32> {
        let output = Command::new(find_on_path("dbus-send")?)
            .args([
                &format!("--bus={}", self.address),
                "--print-reply",
                "--dest=org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.GetConnectionUnixProcessID",
                &format!("string:{BUS_NAME}"),
            ])
            .output()
            .ok()?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.trim().strip_prefix("uint32 "))
            .and_then(|pid| pid.trim().parse().ok())
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        // A service started on this bus would outlive it: stop it first.
        if let Some(pid) = self.name_owner_pid() {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// The `dbus-daemon` to run, after checking that `dbus-send` is there too.
/// The bus tests fail rather than skip, so no gate passes without them.
///
/// # Panics
///
/// If either tool is not on `PATH`.
fn require_tools() -> PathBuf {
    let require = |tool| {
        find_on_path(tool)
            .unwrap_or_else(|| panic!("{tool} not on PATH: run the tests in `nix develop`"))
    };
    require("dbus-send");
    require(DAEMON)
}

/// A session bus config listening on `socket`; `services` is its only
/// `servicedir`, when given.
fn config_file(socket: &Path, services: Option<&Path>) -> String {
    let servicedir = services.map_or_else(String::new, |dir| {
        format!("  <servicedir>{}</servicedir>\n", dir.display())
    });
    format!(
        "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n \
         \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
         <busconfig>\n  <type>session</type>\n  <listen>unix:path={}</listen>\n\
         {servicedir}  <policy context=\"default\">\n    \
         <allow send_destination=\"*\" eavesdrop=\"true\"/>\n    <allow eavesdrop=\"true\"/>\n    \
         <allow own=\"*\"/>\n  </policy>\n</busconfig>\n",
        socket.display()
    )
}

/// Return the first file named `program` on the test process's search path.
fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}
