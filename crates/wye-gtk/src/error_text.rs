//! The sentence GTK shows for a failed call.

use wye_api::Error;
use wye_ui_model::service::{FailureKind, classify};

/// A failed call, for a banner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ErrorText {
    pub kind: FailureKind,
    /// The service's own words, or the whole message.
    pub detail: String,
}

impl ErrorText {
    /// A message already worded (a local check's), shown as it is.
    #[must_use]
    pub fn plain(detail: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Plain,
            detail: detail.into(),
        }
    }

    /// Whether there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kind == FailureKind::Plain && self.detail.is_empty()
    }

    /// The sentence the banner shows.
    #[must_use]
    pub fn sentence(&self) -> String {
        let with_detail = |sentence: &str| {
            if self.detail.is_empty() {
                sentence.to_owned()
            } else {
                format!("{sentence} {}", self.detail)
            }
        };
        match self.kind {
            FailureKind::Plain => self.detail.clone(),
            FailureKind::ReadOnly => with_detail("Wye cannot change this setting: the file is read-only."),
            FailureKind::NotLossless => with_detail(
                "Wye did not save the change because it would drop values the configuration file contains.",
            ),
            FailureKind::Conflict => {
                "The configuration changed while you were editing it. Try again.".to_owned()
            }
            FailureKind::ChangedElsewhere => "This list changed elsewhere, so Wye did not save your change. It now shows the list as it is; try again.".to_owned(),
            FailureKind::Refused => format!("The service refused the change: {}", self.detail),
            FailureKind::Unavailable => format!("Not available in this session: {}", self.detail),
            // The detail is the bus's own error ("org.freedesktop.DBus.Error.
            // NoReply: …"), which says nothing to a reader; the log has it.
            FailureKind::Unreachable => {
                "Cannot reach the Wye service. Try again in a moment.".to_owned()
            }
            FailureKind::EntryGone => "That entry is gone.".to_owned(),
        }
    }
}

/// `error` for a banner.
#[must_use]
pub fn describe(error: &Error) -> ErrorText {
    let (kind, detail) = classify(error);
    ErrorText { kind, detail }
}

#[cfg(test)]
mod tests {
    use wye_ui_model::settings::save::CHANGED_ELSEWHERE;

    use super::*;

    #[test]
    fn set_06_a_refused_list_change_says_so() {
        let text = describe(&Error::Conflict(CHANGED_ELSEWHERE.into()));
        assert_eq!(text.kind, FailureKind::ChangedElsewhere);
        assert!(text.sentence().starts_with("This list changed elsewhere"));
    }

    #[test]
    fn sentences_carry_the_detail_where_they_should() {
        let read_only = describe(&Error::ReadOnly("managed by Nix".into()));
        assert_eq!(
            read_only.sentence(),
            "Wye cannot change this setting: the file is read-only. managed by Nix"
        );
        let refused = describe(&Error::InvalidArgs("bad key".into()));
        assert_eq!(
            refused.sentence(),
            "The service refused the change: bad key"
        );
        assert!(ErrorText::default().is_empty());
        assert!(!ErrorText::plain("x").is_empty());
    }

    #[test]
    fn set_06_an_unreachable_service_is_a_sentence_not_the_bus_error() {
        let bus = zbus::Error::Failure(
            "org.freedesktop.DBus.Error.NoReply: Message recipient disconnected".into(),
        );
        let text = describe(&Error::Bus(bus));
        assert_eq!(text.kind, FailureKind::Unreachable);
        assert!(text.detail.contains("NoReply"), "kept for the log");
        assert_eq!(
            text.sentence(),
            "Cannot reach the Wye service. Try again in a moment."
        );
    }
}
