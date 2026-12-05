//! What one script run may use (SCR-21).

use std::time::Duration;

/// Run time per call (SCR-21).
pub const TIME_LIMIT: Duration = Duration::from_millis(50);
/// Memory per call (SCR-21), including the engine's own few hundred KB.
pub const MEMORY_LIMIT: usize = 16 * 1024 * 1024;
/// Native stack for the interpreter, so deep recursion fails as a
/// `RangeError` long before the thread's stack runs out.
pub const STACK_LIMIT: usize = 512 * 1024;
/// `console.log` lines kept per run; later lines are counted, not kept.
pub const MAX_LOG_LINES: usize = 100;
/// Characters kept per `console.log` line and of a thrown message.
pub const MAX_LOG_CHARS: usize = 2000;

/// Cuts `text` a script produced to [`MAX_LOG_CHARS`] characters, marking a
/// cut with an ellipsis. Returns the text.
pub(crate) fn truncate(text: String) -> String {
    match text.char_indices().nth(MAX_LOG_CHARS) {
        Some((end, _)) => text
            .get(..end)
            .map_or_else(String::new, |kept| format!("{kept}\u{2026}")),
        None => text,
    }
}

/// The limits of one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    /// Bytes.
    pub memory: usize,
    /// Bytes.
    pub stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: TIME_LIMIT,
            memory: MEMORY_LIMIT,
            stack: STACK_LIMIT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_script_text_is_cut() {
        let cut = truncate("x".repeat(MAX_LOG_CHARS + 5));
        assert_eq!(cut.chars().count(), MAX_LOG_CHARS + 1);
        assert!(cut.ends_with('\u{2026}'));
    }
}
