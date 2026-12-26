//! The D-Bus objects, and the helpers topics use to announce changes.
//!
//! Every interface impl is written once, here, and only delegates to
//! [`crate::api`]; topics never edit these files. To tell clients that
//! something changed, a topic calls [`property_changed`] or one of the
//! signal helpers.

mod application;
mod kwin;
mod wye1;

pub use application::Application;
pub use kwin::KWin1;
pub use wye1::Wye1;

use wye_api::names::OBJECT_PATH;
use zbus::object_server::SignalEmitter;

use crate::context::ServiceContext;

/// Connect `builder` with every interface of `ctx` served at
/// [`OBJECT_PATH`], and remember the connection in `ctx`.
///
/// Call this before requesting the bus name: the object has to answer the
/// very first call a `Type=dbus` unit or a bus activation sends (DEF-04).
///
/// # Remarks
///
/// The interfaces go through the builder, not `object_server().at()` on a
/// connection that is already reading: there zbus starts the object server's
/// dispatch task lazily, and a method call that arrives before that task has
/// subscribed is dropped without a reply, so its caller waits forever. The
/// builder waits for the task before it reads the socket (R2-SERVICE-O01).
///
/// # Errors
///
/// A [`zbus::Error`] when the bus cannot be reached.
pub async fn connect(
    builder: zbus::connection::Builder<'_>,
    ctx: &ServiceContext,
) -> zbus::Result<zbus::Connection> {
    let connection = builder
        .serve_at(OBJECT_PATH, Wye1::new(ctx.clone()))?
        .serve_at(OBJECT_PATH, Application::new(ctx.clone()))?
        .serve_at(OBJECT_PATH, KWin1::new(ctx.clone()))?
        .build()
        .await?;
    if !ctx.attach(&connection) {
        tracing::warn!("the service context was already attached to a connection");
    }
    Ok(connection)
}

/// A `dev.soldunov.wye1` property whose value changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    Tray,
    Status,
    ConfigRevision,
    HistoryRevision,
    InventoryRevision,
}

impl Property {
    /// How many properties there are, for a table indexed by `property as
    /// usize`; it names the last variant.
    pub(crate) const COUNT: usize = Self::InventoryRevision as usize + 1;
}

/// Emit `PropertiesChanged` for `property` on `ctx`, with its current value.
/// The tray publisher serializes calls for the tray property.
///
/// # Errors
///
/// A [`zbus::Error`] when the service is not served or the signal cannot be
/// sent.
pub async fn property_changed(ctx: &ServiceContext, property: Property) -> zbus::Result<()> {
    let connection = connection(ctx)?;
    let interface = connection
        .object_server()
        .interface::<_, Wye1>(OBJECT_PATH)
        .await?;
    let emitter = interface.signal_emitter();
    let wye1 = interface.get().await;
    match property {
        Property::Tray => wye1.tray_changed(emitter).await,
        Property::Status => wye1.status_changed(emitter).await,
        Property::ConfigRevision => wye1.config_revision_changed(emitter).await,
        Property::HistoryRevision => wye1.history_revision_changed(emitter).await,
        Property::InventoryRevision => wye1.inventory_revision_changed(emitter).await,
    }
}

/// Emit `MenuRequested`.
///
/// # Errors
///
/// A [`zbus::Error`] when the service is not served or the signal cannot be
/// sent.
pub async fn menu_requested(ctx: &ServiceContext) -> zbus::Result<()> {
    Wye1::menu_requested(&emitter(ctx)?).await
}

/// Emit `ScriptFileChanged(scope)` (SCR-08).
///
/// # Errors
///
/// A [`zbus::Error`] when the service is not served or the signal cannot be
/// sent.
pub async fn script_file_changed(ctx: &ServiceContext, scope: &str) -> zbus::Result<()> {
    Wye1::script_file_changed(&emitter(ctx)?, scope).await
}

fn connection(ctx: &ServiceContext) -> zbus::Result<&zbus::Connection> {
    ctx.connection()
        .ok_or_else(|| zbus::Error::Failure("the service is not on a bus yet".to_owned()))
}

fn emitter(ctx: &ServiceContext) -> zbus::Result<SignalEmitter<'static>> {
    SignalEmitter::new(connection(ctx)?, OBJECT_PATH)
}
