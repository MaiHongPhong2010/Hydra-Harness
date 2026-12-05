//! Bounded page keys, expressed independently of the Windows keyboard layout.

pub(super) struct PageKey {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) virtual_key: u32,
    pub(super) modifiers: u8,
    pub(super) text: Option<String>,
}

const PRINTABLE: &[(&str, &str, u32)] = &[
    ("0)", "Digit0", 48), ("1!", "Digit1", 49), ("2@", "Digit2", 50),
    ("3#", "Digit3", 51), ("4$", "Digit4", 52), ("5%", "Digit5", 53),
    ("6^", "Digit6", 54), ("7&", "Digit7", 55), ("8*", "Digit8", 56),
    ("9(", "Digit9", 57), (";:", "Semicolon", 186), ("=+", "Equal", 187),
    (",<", "Comma", 188), ("-_", "Minus", 189), (".>", "Period", 190),
    ("/?", "Slash", 191), ("`~", "Backquote", 192), ("[{", "BracketLeft", 219),
    ("\\|", "Backslash", 220), ("]}", "BracketRight", 221), ("'\"", "Quote", 222),
];

pub(super) fn parse(value: &str) -> Result<PageKey, String> {
    let mut parts = if value == "+" { vec![value] } else { value.split('+').collect::<Vec<_>>() };
    let key = parts.pop().filter(|key| !key.is_empty()).ok_or("Choose a supported page key")?;
    let mut modifiers = 0;
    for part in parts {
        let flag = match part {
            "Alt" => 1,
            "Control" | "Ctrl" => 2,
            "Meta" => 4,
            "Shift" => 8,
            _ => return Err("Choose Control, Alt, Meta or Shift modifiers".into()),
        };
        if modifiers & flag != 0 { return Err("Do not repeat keyboard modifiers".into()); }
        modifiers |= flag;
    }
    let (name, code, virtual_key) = match key {
        "Enter" => ("Enter".into(), "Enter".into(), 13),
        "Tab" => ("Tab".into(), "Tab".into(), 9),
        "Escape" | "Esc" => ("Escape".into(), "Escape".into(), 27),
        "Backspace" => ("Backspace".into(), "Backspace".into(), 8),
        "Delete" => ("Delete".into(), "Delete".into(), 46),
        "Space" | " " => (" ".into(), "Space".into(), 32),
        "ArrowLeft" => ("ArrowLeft".into(), "ArrowLeft".into(), 37),
        "ArrowUp" => ("ArrowUp".into(), "ArrowUp".into(), 38),
        "ArrowRight" => ("ArrowRight".into(), "ArrowRight".into(), 39),
        "ArrowDown" => ("ArrowDown".into(), "ArrowDown".into(), 40),
        "Home" => ("Home".into(), "Home".into(), 36),
        "End" => ("End".into(), "End".into(), 35),
        "PageUp" => ("PageUp".into(), "PageUp".into(), 33),
        "PageDown" => ("PageDown".into(), "PageDown".into(), 34),
        value if value.len() == 1 && value.as_bytes()[0].is_ascii_alphabetic() => {
            let character = value.as_bytes()[0];
            let upper = character.to_ascii_uppercase();
            let text = if modifiers & 8 != 0 { upper as char } else { character as char };
            (text.to_string(), format!("Key{}", upper as char), upper as u32)
        }
        value if value.len() == 1 => {
            let &(pair, code, virtual_key) = PRINTABLE.iter().find(|(pair, _, _)| pair.contains(value))
                .ok_or("Choose a supported named key, ASCII letter, digit or punctuation character")?;
            let character = if modifiers & 8 != 0 { &pair[1..] } else { value };
            (character.into(), code.into(), virtual_key)
        }
        _ => return Err("Choose a supported named key, ASCII letter, digit or punctuation character".into()),
    };
    let text = if modifiers & 7 != 0 { None }
        else if name.len() == 1 { Some(name.clone()) }
        else if name == "Enter" { Some("\r".into()) }
        else { None };
    Ok(PageKey { key: name, code, virtual_key, modifiers, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_ascii_punctuation_and_shift_pairs_have_fixed_page_codes() {
        for character in b'!'..=b'~' {
            let literal = (character as char).to_string();
            assert_eq!(parse(&literal).unwrap().key, literal);
        }
        for &(pair, code, virtual_key) in PRINTABLE {
            for character in pair.chars() {
                let literal = parse(&character.to_string()).unwrap();
                assert_eq!(literal.key, character.to_string());
                assert_eq!(literal.code, code);
                assert_eq!(literal.virtual_key, virtual_key);
                assert_eq!(literal.modifiers, 0);
                assert_eq!(literal.text.as_deref(), Some(character.to_string().as_str()));
            }
            let shifted = parse(&format!("Shift+{}", &pair[..1])).unwrap();
            assert_eq!(shifted.key, &pair[1..]);
            assert_eq!(shifted.modifiers, 8);
            assert_eq!(shifted.text.as_deref(), Some(&pair[1..]));
        }
        let plus = parse("Shift+=").unwrap();
        assert_eq!(plus.key, "+");
        assert_eq!(plus.code, "Equal");
        let quote = parse("Shift+'").unwrap();
        assert_eq!(quote.key, "\"");
        assert_eq!(quote.code, "Quote");
        assert_eq!(quote.virtual_key, 222);
    }

    #[test]
    fn chords_preserve_explicit_modifiers_and_omit_character_insertion() {
        for (prefix, modifiers) in [("Alt", 1), ("Control", 2), ("Ctrl", 2), ("Meta", 4), ("Control+Alt+Meta", 7)] {
            let key = parse(&format!("{prefix}+/")).unwrap();
            assert_eq!(key.key, "/");
            assert_eq!(key.code, "Slash");
            assert_eq!(key.modifiers, modifiers);
            assert!(key.text.is_none());
        }
        let shifted = parse("Control+Shift+/").unwrap();
        assert_eq!(shifted.key, "?");
        assert_eq!(shifted.modifiers, 10);
        assert!(shifted.text.is_none());
    }

    #[test]
    fn existing_named_keys_letters_and_aliases_remain_page_keys() {
        assert_eq!(parse("Shift+Tab").unwrap().code, "Tab");
        assert_eq!(parse("Esc").unwrap().key, "Escape");
        assert_eq!(parse(" ").unwrap().text.as_deref(), Some(" "));
        assert_eq!(parse("Enter").unwrap().text.as_deref(), Some("\r"));
        assert_eq!(parse("Control+a").unwrap().virtual_key, 65);
        assert_eq!(parse("Shift+a").unwrap().text.as_deref(), Some("A"));
        assert_eq!(parse("A").unwrap().text.as_deref(), Some("A"));
    }

    #[test]
    fn malformed_chords_and_commands_are_rejected() {
        for value in ["", "Control+", "Control++", "Shift++", "+a", "Control++/", "Control+Ctrl+/", "Shift+Shift+/", "Win+R", "ControlOrMeta+/", "F12", "Power", "a;b", "é", "🙂"] {
            assert!(parse(value).is_err(), "{value}");
        }
    }
}
