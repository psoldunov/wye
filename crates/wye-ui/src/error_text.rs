//! What a window's message bar shows for a failed call: a kind, which QML
//! words itself so the sentence can be translated
//! (`qml/components/WyeErrorText.qml`), and the detail the service sent.
//!
//! A backend publishes both as its `errorKind` and `error` properties. A
//! message with no kind is shown as it is.

use wye_api::Error;
use wye_ui_model::service::{FailureKind, classify};

/// A history entry that is no longer there (DLG-HIS-03).
pub const ENTRY_GONE: &str = "entry-gone";

/// A failed call, for the message bar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ErrorText {
    /// The QML message kind, or empty when `detail` is the whole message.
    pub kind: &'static str,
    /// The service's own words, or the whole message.
    pub detail: String,
}

impl ErrorText {
    /// A message already worded (a local check's), shown as it is.
    #[must_use]
    pub fn plain(detail: impl Into<String>) -> Self {
        Self {
            kind: "",
            detail: detail.into(),
        }
    }

    /// A message with a kind and no detail.
    #[must_use]
    pub const fn kind(kind: &'static str) -> Self {
        Self {
            kind,
            detail: String::new(),
        }
    }
}

/// `error` for the message bar.
#[must_use]
pub fn describe(error: &Error) -> ErrorText {
    let (failure, detail) = classify(error);
    let kind = match failure {
        FailureKind::Plain => "",
        FailureKind::ReadOnly => "read-only",
        FailureKind::NotLossless => "not-lossless",
        FailureKind::Conflict => "conflict",
        FailureKind::ChangedElsewhere => "changed-elsewhere",
        FailureKind::Refused => "refused",
        FailureKind::Unavailable => "unavailable",
        FailureKind::Unreachable => "unreachable",
        FailureKind::EntryGone => ENTRY_GONE,
    };
    ErrorText { kind, detail }
}

#[cfg(test)]
mod tests {
    use wye_ui_model::settings::save::CHANGED_ELSEWHERE;

    use super::*;

    #[test]
    fn set_06_service_refusals_use_the_qml_message_kinds() {
        assert_eq!(
            describe(&Error::ReadOnly("home-manager".into())),
            ErrorText {
                kind: "read-only",
                detail: "home-manager".into()
            }
        );
        assert_eq!(
            describe(&Error::Conflict(CHANGED_ELSEWHERE.into())),
            ErrorText::kind("changed-elsewhere")
        );
    }
}
