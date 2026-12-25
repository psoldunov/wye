//! Qt code-area bracket matching in UTF-16 units (SCR-02).

const PAIRS: [(u16, u16); 3] = [
    (b'(' as u16, b')' as u16),
    (b'[' as u16, b']' as u16),
    (b'{' as u16, b'}' as u16),
];

/// The bracket matching the one at `position` or just before it, if any.
///
/// A plain depth count: brackets inside strings and comments count too,
/// which is right for almost every transform script.
#[must_use]
pub fn matching_bracket(text: &str, position: usize) -> Option<usize> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let at = [Some(position), position.checked_sub(1)]
        .into_iter()
        .flatten()
        .find(|index| {
            units
                .get(*index)
                .is_some_and(|unit| bracket(*unit).is_some())
        })?;
    let (open, close, forward) = bracket(*units.get(at)?)?;
    let mut depth = 0_usize;
    let step = |index: usize| {
        if forward {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        }
    };
    let mut index = at;
    loop {
        let unit = *units.get(index)?;
        if unit == open {
            depth += 1;
        } else if unit == close {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index = step(index)?;
    }
}

/// `(the bracket, its partner, search forward)` for a bracket unit; for a
/// closing bracket the roles swap so the depth count works backwards.
fn bracket(unit: u16) -> Option<(u16, u16, bool)> {
    PAIRS.iter().find_map(|(open, close)| {
        if unit == *open {
            Some((*open, *close, true))
        } else if unit == *close {
            Some((*close, *open, false))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scr_02_brackets_match_both_ways() {
        let text = "f(a[1], {b: 2})";
        assert_eq!(matching_bracket(text, 1), Some(14));
        assert_eq!(matching_bracket(text, 15), Some(1), "cursor after `)`");
        assert_eq!(matching_bracket(text, 8), Some(13));
        assert_eq!(matching_bracket(text, 3), Some(5));
        assert_eq!(matching_bracket("abc", 1), None);
        assert_eq!(matching_bracket("(((", 0), None, "unbalanced");
        assert_eq!(matching_bracket("", 0), None);
    }

    #[test]
    fn scr_02_brackets_count_utf16_units() {
        assert_eq!(matching_bracket("(\u{1f600}x)", 0), Some(4));
    }

}
