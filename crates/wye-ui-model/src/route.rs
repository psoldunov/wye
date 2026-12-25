//! What a D-Bus call to a UI host asks of its surfaces.
//!
//! The host's interfaces validate their arguments and build a [`UiCommand`];
//! [`UiCommand::into_delivery`] decides which surface gets it:
//!
//! | Call | Surface | action | key | argument |
//! |---|---|---|---|---|
//! | `PickerHost1.ShowPicker` | picker | `show` | request id | `PickerRequest` JSON |
//! | `PickerHost1.ClosePicker` | picker | `close` | request id | empty |
//! | `PickerHost1.ShowMenu` | tray menu | `toggle` | empty | `TrayMenu` JSON |
//! | `Windows1.ShowWindow` | [`Surfaces::for_window`] | `show` | window name | argument |
//! | `Windows1.Quit` | — | — | — | — |

use wye_api::actions::Window;

/// The surfaces of one host that commands go to.
#[derive(Debug, Clone, Copy)]
pub struct Surfaces<S> {
    pub picker: S,
    pub tray_menu: S,
    /// The surface that shows a window.
    pub for_window: fn(Window) -> S,
}

/// A request from the service, already validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    /// Show or replace the picker (PICK-27).
    ShowPicker {
        request_id: String,
        request_json: String,
    },
    /// Close the picker for this request.
    ClosePicker { request_id: String },
    /// Toggle the tray-menu popup (TRAY-08).
    ShowMenu { menu_json: String },
    /// Open or raise a window (SET-04).
    ShowWindow { window: Window, argument: String },
    /// Quit the UI host.
    Quit,
}

/// What a surface is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Show,
    Close,
    Toggle,
}

impl Action {
    /// The name QML and the self-test fixtures use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Close => "close",
            Self::Toggle => "toggle",
        }
    }
}

/// One call for one surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route<S> {
    pub surface: S,
    pub action: Action,
    pub key: String,
    pub argument: String,
}

/// What the toolkit's thread receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery<S> {
    Route(Route<S>),
    Quit,
}

impl UiCommand {
    /// What this command asks of the host whose surfaces are `surfaces`.
    #[must_use]
    pub fn into_delivery<S>(self, surfaces: Surfaces<S>) -> Delivery<S> {
        let (surface, action, key, argument) = match self {
            Self::ShowPicker {
                request_id,
                request_json,
            } => (surfaces.picker, Action::Show, request_id, request_json),
            Self::ClosePicker { request_id } => {
                (surfaces.picker, Action::Close, request_id, String::new())
            }
            Self::ShowMenu { menu_json } => {
                (surfaces.tray_menu, Action::Toggle, String::new(), menu_json)
            }
            Self::ShowWindow { window, argument } => (
                (surfaces.for_window)(window),
                Action::Show,
                window.as_str().to_owned(),
                argument,
            ),
            Self::Quit => return Delivery::Quit,
        };
        Delivery::Route(Route {
            surface,
            action,
            key,
            argument,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SURFACES: Surfaces<&str> = Surfaces {
        picker: "picker",
        tray_menu: "tray-menu",
        for_window: Window::as_str,
    };

    /// The route `command` becomes.
    fn route_of(command: UiCommand) -> Route<&'static str> {
        match command.into_delivery(SURFACES) {
            Delivery::Route(route) => route,
            Delivery::Quit => panic!("expected a route"),
        }
    }

    #[test]
    fn a_picker_request_keeps_its_id_and_json() {
        let route = route_of(UiCommand::ShowPicker {
            request_id: "7".into(),
            request_json: "{}".into(),
        });
        assert_eq!(route.surface, "picker");
        assert_eq!(route.action.as_str(), "show");
        assert_eq!((route.key.as_str(), route.argument.as_str()), ("7", "{}"));
    }

    #[test]
    fn close_and_menu_route_to_their_surfaces() {
        let close = route_of(UiCommand::ClosePicker {
            request_id: "7".into(),
        });
        assert_eq!((close.surface, close.action), ("picker", Action::Close));
        let menu = route_of(UiCommand::ShowMenu {
            menu_json: "{}".into(),
        });
        assert_eq!((menu.surface, menu.action), ("tray-menu", Action::Toggle));
    }

    #[test]
    fn a_window_carries_its_name_as_the_key() {
        let route = route_of(UiCommand::ShowWindow {
            window: Window::RuleEditor,
            argument: r#"{"match":"example.com"}"#.into(),
        });
        assert_eq!(route.surface, "rule-editor");
        assert_eq!(route.key, "rule-editor");
        assert_eq!(route.argument, r#"{"match":"example.com"}"#);
    }

    #[test]
    fn quit_is_not_a_route() {
        assert_eq!(UiCommand::Quit.into_delivery(SURFACES), Delivery::Quit);
    }
}
