//! A private session bus.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};

/// A private `dbus-daemon` that can start no installed service, killed on drop.
pub struct PrivateBus {
    daemon: Child,
    address: String,
}

impl PrivateBus {
    /// Start the daemon.
    ///
    /// # Panics
    ///
    /// When it cannot be started: a test that needs a bus fails rather than
    /// passing unrun.
    #[must_use]
    pub fn start() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .envs(["XDG_DATA_HOME", "XDG_DATA_DIRS"].map(|root| (root, "/nonexistent")))
            .env_remove("XDG_RUNTIME_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon on PATH: run the tests in `nix develop`");
        let stdout = daemon.stdout.take().expect("stdout is piped");
        let mut address = String::new();
        BufReader::new(stdout)
            .read_line(&mut address)
            .expect("dbus-daemon prints its address");
        Self {
            daemon,
            address: address.trim().to_owned(),
        }
    }

    /// A connection to this bus.
    ///
    /// # Panics
    ///
    /// When the daemon printed no usable address.
    pub fn builder(&self) -> zbus::connection::Builder<'_> {
        zbus::connection::Builder::address(self.address.as_str()).expect("address parses")
    }
}

impl Drop for PrivateBus {
    /// Leaves no daemon behind; one already gone is fine.
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}
