//! Names come from strangers and are drawn over heads, so nothing invisible, sideways or taller than a letter.

const LONGEST: usize = 16;
const NOBODY: &str = "Deke";

pub fn clean(raw: &str) -> String {
    let mut name = String::new();
    let (mut length, mut marks, mut gap) = (0, 0, false);
    for c in raw.chars() {
        if c.is_whitespace() || c.is_control() {
            gap = length > 0;
            continue;
        }
        marks = if mark(c) { marks + 1 } else { 0 };
        if hidden(c) || marks > 2 || (marks > 0 && (length == 0 || gap)) {
            continue;
        }
        if length + usize::from(gap) >= LONGEST {
            break;
        }
        if gap {
            name.push(' ');
            length += 1;
            gap = false;
        }
        name.push(c);
        length += 1;
    }
    if name.is_empty() { NOBODY.into() } else { name }
}

/// Zero width, text direction, blank letters, variation selectors, private use and tags.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
        | '\u{e000}'..='\u{f8ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{ffff}'
        | '\u{e0000}'..='\u{10ffff}')
}

/// Accents that sit on the letter before. Two are plenty; fifty climb off the top of the screen.
fn mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn names_are_short_visible_and_never_empty() {
        for (raw, want) in [
            ("Deke", "Deke"),
            ("  Big \n\t Juice  ", "Big Juice"),
            ("José 🍊", "José 🍊"),
            ("a\u{202e}b\u{200b}c", "abc"),
            ("", "Deke"),
            ("\u{3164}\u{2800} \u{301}", "Deke"),
            ("e\u{301}\u{301}\u{301}\u{301}x", "e\u{301}\u{301}x"),
            ("12345678901234567890", "1234567890123456"),
            ("123456789012345 67", "123456789012345"),
            ("<b>hi</b>", "<b>hi</b>"),
        ] {
            assert_eq!(clean(raw), want, "{raw:?}");
        }
    }
}
