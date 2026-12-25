//! Shared picker and script-editor requests on a private D-Bus.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};

use wye_api::names::{BUS_NAME, OBJECT_PATH};
use wye_api::proxy::Wye1Proxy;
use zbus::Connection;
use zbus::zvariant::OwnedValue;

use crate::picker::{self, state::ChoiceOut};
use crate::script_editor;
use crate::service::uncached_proxy;

use super::bus::PrivateBus;

type Call = (String, String, HashMap<String, OwnedValue>);
struct Service(Sender<Call>);

#[zbus::interface(name = "dev.soldunov.wye1")]
impl Service {
    /// Record the choice for `request` of `target` with `options`.
    fn picker_chose(&self, request: String, target: String, options: HashMap<String, OwnedValue>) {
        self.0
            .send((request, target, options))
            .expect("record choice");
    }

    /// Record the test of `source` on `url` with `context` and return a result.
    fn run_script(
        &self,
        source: String,
        url: String,
        context: HashMap<String, OwnedValue>,
    ) -> &'static str {
        self.0.send((source, url, context)).expect("record test");
        "{}"
    }
}

/// Serve the recorder on `bus` and return its connection, client and call receiver.
async fn recorder(bus: &PrivateBus) -> (Connection, Wye1Proxy<'static>, Receiver<Call>) {
    let (send, receive) = mpsc::channel();
    let service = bus
        .builder()
        .serve_at(OBJECT_PATH, Service(send))
        .and_then(|builder| builder.name(BUS_NAME))
        .expect("addressed")
        .build()
        .await
        .expect("serving");
    let client = bus.builder().build().await.expect("client");
    let proxy = uncached_proxy(&client).await.expect("proxy");
    (service, proxy, receive)
}

#[tokio::test]
async fn pick_29_choice_sends_open_options_and_an_available_token() {
    let bus = PrivateBus::start();
    let (_service, proxy, calls) = recorder(&bus).await;
    let choice = ChoiceOut {
        target: r#"{"app":"firefox.desktop"}"#.into(),
        background: true,
        new_window: false,
        app_id: "firefox".into(),
    };
    for token in ["", "activation"] {
        picker::chose(&proxy, "request", &choice, token)
            .await
            .expect("choice sent");
        let (request, target, options) = calls.try_recv().expect("recorded");
        assert_eq!(request, "request");
        assert_eq!(target, choice.target);
        assert!(bool::try_from(&options["background"]).expect("boolean"));
        assert!(!bool::try_from(&options["new-window"]).expect("boolean"));
        if token.is_empty() {
            assert_eq!(options.len(), 2);
        } else {
            assert_eq!(options.len(), 3);
            assert_eq!(
                <&str>::try_from(&options["activation-token"]).expect("token"),
                token
            );
        }
    }
}

#[tokio::test]
async fn scr_04_script_test_only_sends_selected_context() {
    let bus = PrivateBus::start();
    let (_service, proxy, calls) = recorder(&bus).await;
    for (app, rule) in [("", None), ("firefox.desktop", Some("Example"))] {
        let answer = script_editor::run(&proxy, "a()", "https://example.org/", app, rule)
            .await
            .expect("test sent");
        assert_eq!(answer, "{}");
        let (source, url, context) = calls.try_recv().expect("recorded");
        assert_eq!(source, "a()");
        assert_eq!(url, "https://example.org/");
        if let Some(rule) = rule {
            assert_eq!(context.len(), 2);
            assert_eq!(
                <&str>::try_from(&context["source-desktop-id"]).expect("app"),
                app
            );
            assert_eq!(<&str>::try_from(&context["rule"]).expect("rule"), rule);
        } else {
            assert!(context.is_empty());
        }
    }
}
