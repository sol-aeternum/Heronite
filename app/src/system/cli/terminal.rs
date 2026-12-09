//! Escape untrusted text at the terminal output boundary.

fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(super) fn has_controls(text: &str) -> bool {
    text.chars().any(needs_escape)
}

/// Keep readable Unicode and turn terminal controls and directional/line
/// formatting controls into visible escapes. Use only for display.
pub(super) fn safe(text: &str) -> String {
    if !has_controls(text) {
        return text.to_owned();
    }
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if needs_escape(c) {
            escaped.extend(c.escape_default());
        } else {
            escaped.push(c);
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_unicode_and_backslashes_are_preserved() {
        let text = "Pokémon — 日本語 — العربية — 🎮 — 👩‍💻 — C:\\Games";
        assert!(!has_controls(text));
        assert_eq!(safe(text), text);
    }

    #[test]
    fn terminal_controls_and_line_direction_controls_become_visible() {
        let text = "A\x00\x07\x08\t\n\r\x1b\x7f\u{0085}\u{009b}\u{2028}\u{2029}\u{202e}\u{2069}Z";
        assert!(has_controls(text));
        assert_eq!(safe(text), r"A\u{0}\u{7}\u{8}\t\n\r\u{1b}\u{7f}\u{85}\u{9b}\u{2028}\u{2029}\u{202e}\u{2069}Z");
        assert!(!has_controls(&safe(text)));
    }

    #[test]
    fn all_c0_c1_and_del_controls_are_escaped() {
        let text: String = (0..=0x1f).chain(0x7f..=0x9f).map(|c| char::from_u32(c).unwrap()).collect();
        assert!(!has_controls(&safe(&text)));
    }
}
