//! Code-area indentation (SCR-02). Positions are UTF-16 units.

/// Spaces one indent level adds.
const INDENT: &str = "  ";
/// What Return inserts at `position`: a newline, the current line's
/// indentation, and one more level after an opening bracket.
#[must_use]
pub fn newline_with_indent(text: &str, position: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let before = units.get(..position.min(units.len())).unwrap_or_default();
    let line = before
        .iter()
        .rposition(|unit| *unit == u16::from(b'\n'))
        .and_then(|newline| before.get(newline + 1..))
        .unwrap_or(before);
    let indent: String = String::from_utf16_lossy(line)
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let opens = line
        .iter()
        .rev()
        .find(|unit| **unit != u16::from(b' ') && **unit != u16::from(b'\t'))
        .is_some_and(|unit| {
            [b'(', b'[', b'{'].into_iter().map(u16::from).any(|open| open == *unit)
        });
    let extra = if opens { INDENT } else { "" };
    format!("\n{indent}{extra}")
}

/// What Tab inserts.
#[must_use]
pub const fn indent() -> &'static str {
    INDENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr_02_return_keeps_and_deepens_the_indent() {
        let text = "function f() {\n  if (x) {";
        assert_eq!(newline_with_indent(text, 14), "\n  ");
        assert_eq!(newline_with_indent(text, text.len()), "\n    ");
        assert_eq!(newline_with_indent("  a = 1;", 8), "\n  ");
        assert_eq!(newline_with_indent("", 0), "\n");
        assert_eq!(indent(), "  ");
    }
}
