//! Makes text from an agent safe to read before the user says yes to it.

/// Every character that is invisible, moves the text around or passes for a space is written
/// out as `\u{…}`. Line breaks stay. A backslash stays too, so the text still reads as it is.
pub fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => shown.push(c),
            '\t' => shown.push_str("\\t"),
            '\r' => shown.push_str("\\r"),
            c if is_deceptive(c) => shown.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => shown.push(c),
        }
    }
    shown
}

/// For a label or a path: a line break is written out as well.
pub fn visible_line(text: &str) -> String {
    visible(text).replace('\n', "\\n")
}

/// At most `limit` characters, and a mark when there were more.
pub fn shortened(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}\u{2026}", &text[..end]),
        None => text.to_string(),
    }
}

fn is_deceptive(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && !c.is_ascii())
        || matches!(c as u32,
            // Soft hyphen, joiners, fillers and vowel marks that draw nothing.
            0xad | 0x34f | 0x61c | 0x115f..=0x1160 | 0x17b4..=0x17b5 | 0x180b..=0x180f
            // Zero-width characters and marks for the direction of text.
            | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f
            // A braille cell without dots, and the Hangul fillers.
            | 0x2800 | 0x3164 | 0xffa0
            // Variation selectors, the byte order mark, annotations and tags.
            | 0xfe00..=0xfe0f | 0xfeff | 0xfff0..=0xfffb | 0xe0000..=0xe0fff
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_that_hide_or_turn_text_are_written_out() {
        assert_eq!(visible("ls\x1b[2J\0"), "ls\\u{1b}[2J\\u{0}");
        assert_eq!(visible("a\u{202e}b\u{2066}c"), "a\\u{202e}b\\u{2066}c");
        assert_eq!(visible("a\u{200b}b\u{feff}"), "a\\u{200b}b\\u{feff}");
        assert_eq!(visible("rm\u{a0}-rf\u{3000}/"), "rm\\u{a0}-rf\\u{3000}/");
        assert_eq!(visible("x\u{e0041}\u{fe0f}"), "x\\u{e0041}\\u{fe0f}");
        assert_eq!(visible("one\r\n\ttwo\u{85}"), "one\\r\n\\ttwo\\u{85}");
    }

    #[test]
    fn plain_text_of_any_language_stays() {
        let text = "echo \"привет ✓ 你好 🦀\" | grep '\\u' # ok";
        assert_eq!(visible(text), text);
        assert_eq!(visible("a\nb"), "a\nb");
        assert_eq!(visible_line("a\nb"), "a\\nb");
    }

    #[test]
    fn a_long_text_is_cut_with_a_mark() {
        assert_eq!(shortened("приветы", 3), "при\u{2026}");
        assert_eq!(shortened("при", 3), "при");
    }
}
