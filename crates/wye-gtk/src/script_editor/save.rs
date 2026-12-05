//! What a finished save leaves unsaved (SCR-07, SCR-10): the editor stays
//! usable while `SetScript` is on its way.

use super::document::Document;

/// `document` once `sent` is on disk: whatever was typed since it was sent
/// stays unsaved.
pub fn completed(document: &Document, sent: &str) -> Document {
    document.edited(sent).saved().edited(document.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr_07_scr_10_text_typed_during_a_save_stays_unsaved() {
        let sent = Document::loaded("").edited("a");
        let typed = sent.edited("ab");
        let done = completed(&typed, "a");
        assert!(done.is_dirty());
        assert_eq!(done.text(), "ab");
        assert!(!completed(&sent, "a").is_dirty());
        assert!(!done.edited("a").is_dirty(), "disk holds what was sent");
    }
}
