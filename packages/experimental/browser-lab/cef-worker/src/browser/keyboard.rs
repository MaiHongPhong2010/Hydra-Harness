//! Encodes named keys and Windows keyboard chords for the DevTools Input domain.

use super::{Json, json};

const ALT: u8 = 1;
const CONTROL: u8 = 2;
const META: u8 = 4;
const SHIFT: u8 = 8;

pub(super) fn events(chord: Option<&str>) -> Result<[Json; 2], String> {
    let chord = chord
        .map(str::trim)
        .filter(|key| !key.is_empty() && key.len() <= 64)
        .ok_or("Expected a Browser key or keyboard chord")?;
    let (modifiers, label) = match chord {
        "+" => (None, "+"),
        chord if chord.ends_with("++") => (chord.strip_suffix("++"), "+"),
        chord => chord
            .rsplit_once('+')
            .map_or((None, chord), |(mods, key)| (Some(mods), key)),
    };
    let mut flags = 0;
    for modifier in modifiers.into_iter().flat_map(|mods| mods.split('+')) {
        let bit = match modifier {
            "Alt" => ALT,
            "Control" | "Ctrl" | "ControlOrMeta" => CONTROL,
            "Meta" => META,
            "Shift" => SHIFT,
            _ => return Err("Invalid Browser keyboard modifier".into()),
        };
        if flags & bit != 0 {
            return Err("Duplicate Browser keyboard modifier".into());
        }
        flags |= bit;
    }
    let (key, code, virtual_code, unmodified) =
        definition(label, flags & SHIFT != 0).ok_or("The requested key is unavailable")?;
    let (key_modifier, location) = match code.as_str() {
        "AltLeft" => (ALT, 1),
        "AltRight" => (0, 2),
        "ControlLeft" => (CONTROL, 1),
        "MetaLeft" => (META, 1),
        "ShiftLeft" => (SHIFT, 1),
        _ => (0, 0),
    };
    let keypad = code.starts_with("Numpad");
    let text = if flags & (ALT | CONTROL | META) == 0 {
        unmodified.as_str()
    } else {
        ""
    };
    let mut down = json!({"type":if text.is_empty() { "rawKeyDown" } else { "keyDown" },
        "key":key,"code":code,"windowsVirtualKeyCode":virtual_code,"modifiers":flags | key_modifier,
        "text":text,"unmodifiedText":unmodified,"location":location,"isKeypad":keypad});
    if (flags | key_modifier) & ALT != 0 {
        down["isSystemKey"] = json!(true);
    }
    let up = json!({"type":"keyUp","key":key,"code":code,"windowsVirtualKeyCode":virtual_code,
        "modifiers":flags,"isSystemKey":(flags | key_modifier) & ALT != 0,"location":location,"isKeypad":keypad});
    Ok([down, up])
}

fn definition(label: &str, shift: bool) -> Option<(String, String, u8, String)> {
    let mut bytes = label.bytes();
    if let (Some(letter), None) = (bytes.next(), bytes.next())
        && letter.is_ascii_alphabetic()
    {
        let upper = char::from(letter.to_ascii_uppercase());
        let text = if shift || letter.is_ascii_uppercase() {
            upper
        } else {
            upper.to_ascii_lowercase()
        }
        .to_string();
        return Some((text.clone(), format!("Key{upper}"), upper as u8, text));
    }
    let normalized = label.to_ascii_lowercase();
    if let Some(index) = normalized
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .filter(|number| (1..=24).contains(number))
    {
        let key = format!("F{index}");
        return Some((key.clone(), key, 0x6F + index, String::new()));
    }
    if let Some([digit @ b'0'..=b'9']) = normalized
        .strip_prefix("numpad")
        .or_else(|| normalized.strip_prefix("num"))
        .map(str::as_bytes)
    {
        let text = char::from(*digit).to_string();
        return Some((
            text.clone(),
            format!("Numpad{text}"),
            0x60 + (*digit - b'0'),
            text,
        ));
    }
    let (key, code, vk, text) = match normalized.as_str() {
        "enter" | "return" => ("Enter", "Enter", 0x0D, "\r"),
        "tab" => ("Tab", "Tab", 0x09, ""),
        "escape" | "esc" => ("Escape", "Escape", 0x1B, ""),
        "backspace" => ("Backspace", "Backspace", 0x08, ""),
        "delete" => ("Delete", "Delete", 0x2E, ""),
        "insert" => ("Insert", "Insert", 0x2D, ""),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 0x25, ""),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 0x26, ""),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 0x27, ""),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 0x28, ""),
        "home" => ("Home", "Home", 0x24, ""),
        "end" => ("End", "End", 0x23, ""),
        "pageup" => ("PageUp", "PageUp", 0x21, ""),
        "pagedown" => ("PageDown", "PageDown", 0x22, ""),
        "space" => (" ", "Space", 0x20, " "),
        "plus" => ("+", "Equal", 0xBB, "+"),
        "alt" | "option" => ("Alt", "AltLeft", 0x12, ""),
        "altgr" | "altgraph" => ("AltGraph", "AltRight", 0xE1, ""),
        "cmd" | "command" | "meta" | "super" => ("Meta", "MetaLeft", 0x5B, ""),
        "cmdorctrl" | "commandorcontrol" | "controlormeta" | "ctrl" | "control" => {
            ("Control", "ControlLeft", 0x11, "")
        }
        "shift" => ("Shift", "ShiftLeft", 0x10, ""),
        "capslock" => ("CapsLock", "CapsLock", 0x14, ""),
        "numlock" => ("NumLock", "NumLock", 0x90, ""),
        "scrolllock" => ("ScrollLock", "ScrollLock", 0x91, ""),
        "printscreen" => ("PrintScreen", "PrintScreen", 0x2C, ""),
        "volumemute" | "audiovolumemute" => ("AudioVolumeMute", "AudioVolumeMute", 0xAD, ""),
        "volumedown" | "audiovolumedown" => ("AudioVolumeDown", "AudioVolumeDown", 0xAE, ""),
        "volumeup" | "audiovolumeup" => ("AudioVolumeUp", "AudioVolumeUp", 0xAF, ""),
        "medianexttrack" | "mediatracknext" => ("MediaTrackNext", "MediaTrackNext", 0xB0, ""),
        "mediaprevioustrack" | "mediatrackprevious" => {
            ("MediaTrackPrevious", "MediaTrackPrevious", 0xB1, "")
        }
        "mediastop" => ("MediaStop", "MediaStop", 0xB2, ""),
        "mediaplaypause" => ("MediaPlayPause", "MediaPlayPause", 0xB3, ""),
        "nummult" | "numpadmultiply" => ("*", "NumpadMultiply", 0x6A, "*"),
        "numadd" | "numpadadd" => ("+", "NumpadAdd", 0x6B, "+"),
        "numsub" | "numpadsubtract" => ("-", "NumpadSubtract", 0x6D, "-"),
        "numdec" | "numpaddecimal" => (".", "NumpadDecimal", 0x6E, "."),
        "numdiv" | "numpaddivide" => ("/", "NumpadDivide", 0x6F, "/"),
        _ => {
            let &(_, shifted, code, vk) = SYMBOLS
                .iter()
                .find(|(plain, shifted, _, _)| label == *plain || label == *shifted)?;
            let key = if shift { shifted } else { label };
            (key, code, vk, key)
        }
    };
    Some((key.into(), code.into(), vk, text.into()))
}

const SYMBOLS: &[(&str, &str, &str, u8)] = &[
    ("0", ")", "Digit0", 0x30),
    ("1", "!", "Digit1", 0x31),
    ("2", "@", "Digit2", 0x32),
    ("3", "#", "Digit3", 0x33),
    ("4", "$", "Digit4", 0x34),
    ("5", "%", "Digit5", 0x35),
    ("6", "^", "Digit6", 0x36),
    ("7", "&", "Digit7", 0x37),
    ("8", "*", "Digit8", 0x38),
    ("9", "(", "Digit9", 0x39),
    (";", ":", "Semicolon", 0xBA),
    ("=", "+", "Equal", 0xBB),
    (",", "<", "Comma", 0xBC),
    ("-", "_", "Minus", 0xBD),
    (".", ">", "Period", 0xBE),
    ("/", "?", "Slash", 0xBF),
    ("`", "~", "Backquote", 0xC0),
    ("[", "{", "BracketLeft", 0xDB),
    ("\\", "|", "Backslash", 0xDC),
    ("]", "}", "BracketRight", 0xDD),
    ("'", "\"", "Quote", 0xDE),
];
