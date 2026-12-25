//! Starting apps and moving them into their own systemd scope (LAUNCH-01 to
//! LAUNCH-06).
//!
//! [`SpawnLauncher`] starts the command through `wye_desktop`'s launch code.
//! [`SystemdScopes`] then asks the user's systemd manager to move the child
//! into a transient scope named `app-wye-<escaped desktop id>-<random>.scope`
//! (`StartTransientUnit`, as Plasma's launcher does), so the app is not a
//! part of `wye.service` and survives a restart of the service. When that
//! fails, `KillMode=process` in `wye.service` is the backstop.

use std::hash::{BuildHasher as _, RandomState};

use async_trait::async_trait;
use tokio::sync::oneshot;
use wye_desktop::LaunchCommand;
use wye_desktop::launch::Activation;
use wye_desktop::launch::scope::{ScopeApp, unit_name};
use zbus::zvariant::{OwnedObjectPath, Value};

use super::{Launcher, PlatformError, ScopeManager};

/// Garbage-collect the scope once its processes are gone, failed or not.
const COLLECT_MODE: &str = "inactive-or-failed";

/// Fail rather than queue when a conflicting job exists.
const JOB_MODE: &str = "fail";

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait SystemdManager {
    #[allow(
        clippy::type_complexity,
        reason = "the signature is systemd's a(sa(sv))"
    )]
    fn start_transient_unit(
        &self,
        name: &str,
        mode: &str,
        properties: &[(&str, Value<'_>)],
        aux: &[(&str, &[(&str, Value<'_>)])],
    ) -> zbus::Result<OwnedObjectPath>;
}

/// Starts processes detached from the service.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpawnLauncher;

#[async_trait]
impl Launcher for SpawnLauncher {
    /// Starts `command` with `activation`, returning its PID or a start error.
    /// Sends an early exit error to `failed`.
    async fn launch_watched(
        &self,
        command: &LaunchCommand,
        activation: &Activation,
        failed: oneshot::Sender<String>,
    ) -> Result<u32, PlatformError> {
        let program = &command.program;
        let name = program.clone();
        let report = move |status| {
            if failed
                .send(format!("{name} exited at once ({status})"))
                .is_err()
            {
                tracing::debug!(%status, "nobody waits for the launch's outcome");
            }
        };
        wye_desktop::launch::spawn_watched(command, Some(activation), report)
            .map_err(|error| PlatformError::Failed(format!("cannot start {program}: {error}")))
    }
}

/// Transient scopes through the user's systemd manager.
#[derive(Debug, Clone)]
pub struct SystemdScopes {
    connection: zbus::Connection,
}

impl SystemdScopes {
    /// Scopes on the session bus `connection`, where the user manager is.
    #[must_use]
    pub fn new(connection: zbus::Connection) -> Self {
        Self { connection }
    }
}

#[async_trait]
impl ScopeManager for SystemdScopes {
    /// Moves `pid` into a scope identified by `app`, described by `name`.
    /// Returns the systemd error if the scope cannot be created.
    async fn adopt(&self, pid: u32, app: ScopeApp<'_>, name: &str) -> Result<(), PlatformError> {
        let description = format!("{name} launched by Wye");
        let name = unit_name(&app, RandomState::new().hash_one(pid));
        let manager = SystemdManagerProxy::new(&self.connection)
            .await
            .map_err(|error| failed(&name, &error))?;
        let properties = [
            ("PIDs", Value::from(vec![pid])),
            ("Description", Value::from(description.as_str())),
            ("CollectMode", Value::from(COLLECT_MODE)),
        ];
        manager
            .start_transient_unit(&name, JOB_MODE, &properties, &[])
            .await
            .map_err(|error| failed(&name, &error))?;
        Ok(())
    }
}

/// Describes the systemd `error` for the requested unit `name`.
fn failed(name: &str, error: &zbus::Error) -> PlatformError {
    PlatformError::Failed(format!("cannot start scope {name}: {error}"))
}

/// Launching is unavailable.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLauncher;

#[async_trait]
impl Launcher for NoLauncher {
    /// Reports that this session cannot start `_command` with `_activation`; drops `_failed`.
    async fn launch_watched(
        &self,
        _command: &LaunchCommand,
        _activation: &Activation,
        _failed: oneshot::Sender<String>,
    ) -> Result<u32, PlatformError> {
        Err(PlatformError::Unavailable(
            "no launcher in this session".to_owned(),
        ))
    }
}

/// Scopes are unavailable.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoScopes;

#[async_trait]
impl ScopeManager for NoScopes {
    /// Reports that this session cannot scope `_pid` for `_app` with display name `_name`.
    async fn adopt(&self, _pid: u32, _app: ScopeApp<'_>, _name: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unavailable(
            "no systemd user manager".to_owned(),
        ))
    }
}
