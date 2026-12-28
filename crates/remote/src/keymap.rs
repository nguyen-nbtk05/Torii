//! Deterministic cross-platform X11 KeySym (VNC RFB) and AT Set 1 Scancode (RDP FastPath)
//! keyboard translation tables.

/// Physical AT Set 1 / RDP FastPath scancode and extended-key flag (`E0` prefix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdpScancode {
    pub code: u8,
    pub extended: bool,
}

impl RdpScancode {
    pub const fn new(code: u8, extended: bool) -> Self {
        Self { code, extended }
    }
}

/// Action dispatched to an RDP session for a logical/physical key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RdpKeyAction {
    Scancode(RdpScancode),
    Unicode(u16),
}

/// Combined X11 KeySym and RDP translation for one input keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslatedKey {
    pub keysym: u32,
    pub rdp: RdpKeyAction,
}

/// Translate logical key name (and optional physical code name such as `"KeyA"` or `"BracketLeft"`)
/// into both an X11 KeySym (`u32`) and an RDP FastPath action.
pub fn translate_key(logical_key: &str, physical_code: Option<&str>) -> Option<TranslatedKey> {
    let keysym = keysym_for_key(logical_key, physical_code)?;
    let rdp = if let Some(scancode) = rdp_scancode_for_key(logical_key, physical_code) {
        RdpKeyAction::Scancode(scancode)
    } else {
        let mut chars = logical_key.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        let code_unit = u16::try_from(ch as u32).ok()?;
        RdpKeyAction::Unicode(code_unit)
    };
    Some(TranslatedKey { keysym, rdp })
}

/// Map a logical key name / physical code to its X11 KeySym (`u32`).
pub fn keysym_for_key(logical_key: &str, physical_code: Option<&str>) -> Option<u32> {
    if is_generic_modifier(logical_key)
        && let Some(sided) = physical_code.and_then(named_keysym)
    {
        return Some(sided);
    }

    if let Some(named) = named_keysym(logical_key) {
        return Some(named);
    }

    let mut chars = logical_key.chars();
    if let Some(ch) = chars.next()
        && chars.next().is_none()
    {
        return Some(unicode_char_to_keysym(ch));
    }

    physical_code.and_then(named_keysym)
}

fn is_generic_modifier(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "shift" | "control" | "ctrl" | "alt" | "super" | "meta" | "platform" | "os"
    )
}

/// Map a logical key name / physical code to an AT Set 1 / RDP scancode with extended flag.
pub fn rdp_scancode_for_key(logical_key: &str, physical_code: Option<&str>) -> Option<RdpScancode> {
    if let Some(code) = physical_code.and_then(scancode_from_name) {
        return Some(code);
    }
    if let Some(code) = scancode_from_name(logical_key) {
        return Some(code);
    }
    let mut chars = logical_key.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    scancode_from_ascii_char(ch)
}

/// Convert any Unicode scalar value into its canonical X11 KeySym (`RFC 6143` / `keysymdef.h`).
pub const fn unicode_char_to_keysym(ch: char) -> u32 {
    let cp = ch as u32;
    if matches!(cp, 0x0020..=0x007E | 0x00A0..=0x00FF) {
        cp
    } else if cp == '\n' as u32 || cp == '\r' as u32 {
        0xFF0D
    } else if cp == '\t' as u32 {
        0xFF09
    } else if cp == '\u{0008}' as u32 {
        0xFF08
    } else if cp == '\u{001B}' as u32 {
        0xFF1B
    } else {
        0x0100_0000 | cp
    }
}

/// Ordered X11 KeySyms for a `Ctrl+Alt+Del` press/release chord.
pub fn vnc_ctrl_alt_del_sequence() -> Vec<(u32, bool)> {
    const CTRL_L: u32 = 0xFFE3;
    const ALT_L: u32 = 0xFFE9;
    const DELETE: u32 = 0xFFFF;
    vec![
        (CTRL_L, true),
        (ALT_L, true),
        (DELETE, true),
        (DELETE, false),
        (ALT_L, false),
        (CTRL_L, false),
    ]
}

/// Ordered AT Set 1 scancodes for an RDP `Ctrl+Alt+Del` press/release chord.
pub fn rdp_ctrl_alt_del_sequence() -> Vec<(RdpScancode, bool)> {
    let ctrl = RdpScancode::new(0x1D, false);
    let alt = RdpScancode::new(0x38, false);
    let delete = RdpScancode::new(0x53, true);
    vec![
        (ctrl, true),
        (alt, true),
        (delete, true),
        (delete, false),
        (alt, false),
        (ctrl, false),
    ]
}

fn named_keysym(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "backspace" => Some(0xFF08),
        "tab" => Some(0xFF09),
        "enter" | "return" => Some(0xFF0D),
        "numpadenter" => Some(0xFF8D),
        "pause" | "break" => Some(0xFF13),
        "scrolllock" => Some(0xFF14),
        "escape" | "esc" => Some(0xFF1B),
        "space" | "spacebar" => Some(0x0020),
        "home" => Some(0xFF50),
        "arrowleft" | "left" => Some(0xFF51),
        "arrowup" | "up" => Some(0xFF52),
        "arrowright" | "right" => Some(0xFF53),
        "arrowdown" | "down" => Some(0xFF54),
        "pageup" | "prior" => Some(0xFF55),
        "pagedown" | "next" => Some(0xFF56),
        "end" => Some(0xFF57),
        "printscreen" | "print" => Some(0xFF61),
        "insert" => Some(0xFF63),
        "delete" | "del" => Some(0xFFFF),
        "numlock" => Some(0xFF7F),
        "f1" => Some(0xFFBE),
        "f2" => Some(0xFFBF),
        "f3" => Some(0xFFC0),
        "f4" => Some(0xFFC1),
        "f5" => Some(0xFFC2),
        "f6" => Some(0xFFC3),
        "f7" => Some(0xFFC4),
        "f8" => Some(0xFFC5),
        "f9" => Some(0xFFC6),
        "f10" => Some(0xFFC7),
        "f11" => Some(0xFFC8),
        "f12" => Some(0xFFC9),
        "shiftleft" | "shift" => Some(0xFFE1),
        "shiftright" => Some(0xFFE2),
        "controlleft" | "control" | "ctrl" => Some(0xFFE3),
        "controlright" => Some(0xFFE4),
        "capslock" => Some(0xFFE5),
        "altleft" | "alt" => Some(0xFFE9),
        "altright" | "altgr" => Some(0xFFEA),
        "superleft" | "metaleft" | "osleft" | "super" | "meta" | "platform" => Some(0xFFEB),
        "superright" | "metaright" | "osright" => Some(0xFFEC),
        "contextmenu" | "menu" => Some(0xFF67),
        _ => None,
    }
}

fn scancode_from_name(name: &str) -> Option<RdpScancode> {
    match name.to_ascii_lowercase().as_str() {
        "escape" | "esc" => Some(RdpScancode::new(0x01, false)),
        "digit1" => Some(RdpScancode::new(0x02, false)),
        "digit2" => Some(RdpScancode::new(0x03, false)),
        "digit3" => Some(RdpScancode::new(0x04, false)),
        "digit4" => Some(RdpScancode::new(0x05, false)),
        "digit5" => Some(RdpScancode::new(0x06, false)),
        "digit6" => Some(RdpScancode::new(0x07, false)),
        "digit7" => Some(RdpScancode::new(0x08, false)),
        "digit8" => Some(RdpScancode::new(0x09, false)),
        "digit9" => Some(RdpScancode::new(0x0A, false)),
        "digit0" => Some(RdpScancode::new(0x0B, false)),
        "minus" => Some(RdpScancode::new(0x0C, false)),
        "equal" => Some(RdpScancode::new(0x0D, false)),
        "backspace" => Some(RdpScancode::new(0x0E, false)),
        "tab" => Some(RdpScancode::new(0x0F, false)),
        "keyq" => Some(RdpScancode::new(0x10, false)),
        "keyw" => Some(RdpScancode::new(0x11, false)),
        "keye" => Some(RdpScancode::new(0x12, false)),
        "keyr" => Some(RdpScancode::new(0x13, false)),
        "keyt" => Some(RdpScancode::new(0x14, false)),
        "keyy" => Some(RdpScancode::new(0x15, false)),
        "keyu" => Some(RdpScancode::new(0x16, false)),
        "keyi" => Some(RdpScancode::new(0x17, false)),
        "keyo" => Some(RdpScancode::new(0x18, false)),
        "keyp" => Some(RdpScancode::new(0x19, false)),
        "bracketleft" => Some(RdpScancode::new(0x1A, false)),
        "bracketright" => Some(RdpScancode::new(0x1B, false)),
        "enter" | "return" => Some(RdpScancode::new(0x1C, false)),
        "numpadenter" => Some(RdpScancode::new(0x1C, true)),
        "controlleft" | "control" | "ctrl" => Some(RdpScancode::new(0x1D, false)),
        "controlright" => Some(RdpScancode::new(0x1D, true)),
        "keya" => Some(RdpScancode::new(0x1E, false)),
        "keys" => Some(RdpScancode::new(0x1F, false)),
        "keyd" => Some(RdpScancode::new(0x20, false)),
        "keyf" => Some(RdpScancode::new(0x21, false)),
        "keyg" => Some(RdpScancode::new(0x22, false)),
        "keyh" => Some(RdpScancode::new(0x23, false)),
        "keyj" => Some(RdpScancode::new(0x24, false)),
        "keyk" => Some(RdpScancode::new(0x25, false)),
        "keyl" => Some(RdpScancode::new(0x26, false)),
        "semicolon" => Some(RdpScancode::new(0x27, false)),
        "quote" => Some(RdpScancode::new(0x28, false)),
        "backquote" => Some(RdpScancode::new(0x29, false)),
        "shiftleft" | "shift" => Some(RdpScancode::new(0x2A, false)),
        "backslash" => Some(RdpScancode::new(0x2B, false)),
        "keyz" => Some(RdpScancode::new(0x2C, false)),
        "keyx" => Some(RdpScancode::new(0x2D, false)),
        "keyc" => Some(RdpScancode::new(0x2E, false)),
        "keyv" => Some(RdpScancode::new(0x2F, false)),
        "keyb" => Some(RdpScancode::new(0x30, false)),
        "keyn" => Some(RdpScancode::new(0x31, false)),
        "keym" => Some(RdpScancode::new(0x32, false)),
        "comma" => Some(RdpScancode::new(0x33, false)),
        "period" => Some(RdpScancode::new(0x34, false)),
        "slash" => Some(RdpScancode::new(0x35, false)),
        "shiftright" => Some(RdpScancode::new(0x36, false)),
        "printscreen" | "print" => Some(RdpScancode::new(0x37, true)),
        "altleft" | "alt" => Some(RdpScancode::new(0x38, false)),
        "altright" | "altgr" => Some(RdpScancode::new(0x38, true)),
        "space" | "spacebar" => Some(RdpScancode::new(0x39, false)),
        "capslock" => Some(RdpScancode::new(0x3A, false)),
        "f1" => Some(RdpScancode::new(0x3B, false)),
        "f2" => Some(RdpScancode::new(0x3C, false)),
        "f3" => Some(RdpScancode::new(0x3D, false)),
        "f4" => Some(RdpScancode::new(0x3E, false)),
        "f5" => Some(RdpScancode::new(0x3F, false)),
        "f6" => Some(RdpScancode::new(0x40, false)),
        "f7" => Some(RdpScancode::new(0x41, false)),
        "f8" => Some(RdpScancode::new(0x42, false)),
        "f9" => Some(RdpScancode::new(0x43, false)),
        "f10" => Some(RdpScancode::new(0x44, false)),
        "numlock" | "pause" | "break" => Some(RdpScancode::new(0x45, false)),
        "scrolllock" => Some(RdpScancode::new(0x46, false)),
        "home" => Some(RdpScancode::new(0x47, true)),
        "arrowup" | "up" => Some(RdpScancode::new(0x48, true)),
        "pageup" | "prior" => Some(RdpScancode::new(0x49, true)),
        "arrowleft" | "left" => Some(RdpScancode::new(0x4B, true)),
        "arrowright" | "right" => Some(RdpScancode::new(0x4D, true)),
        "end" => Some(RdpScancode::new(0x4F, true)),
        "arrowdown" | "down" => Some(RdpScancode::new(0x50, true)),
        "pagedown" | "next" => Some(RdpScancode::new(0x51, true)),
        "insert" => Some(RdpScancode::new(0x52, true)),
        "delete" | "del" => Some(RdpScancode::new(0x53, true)),
        "f11" => Some(RdpScancode::new(0x57, false)),
        "f12" => Some(RdpScancode::new(0x58, false)),
        "superleft" | "metaleft" | "osleft" | "super" | "meta" | "platform" => {
            Some(RdpScancode::new(0x5B, true))
        }
        "superright" | "metaright" | "osright" => Some(RdpScancode::new(0x5C, true)),
        "contextmenu" | "menu" => Some(RdpScancode::new(0x5D, true)),
        _ => None,
    }
}

fn scancode_from_ascii_char(ch: char) -> Option<RdpScancode> {
    let lower = ch.to_ascii_lowercase();
    let code = match lower {
        'a' => 0x1E,
        'b' => 0x30,
        'c' => 0x2E,
        'd' => 0x20,
        'e' => 0x12,
        'f' => 0x21,
        'g' => 0x22,
        'h' => 0x23,
        'i' => 0x17,
        'j' => 0x24,
        'k' => 0x25,
        'l' => 0x26,
        'm' => 0x32,
        'n' => 0x31,
        'o' => 0x18,
        'p' => 0x19,
        'q' => 0x10,
        'r' => 0x13,
        's' => 0x1F,
        't' => 0x14,
        'u' => 0x16,
        'v' => 0x2F,
        'w' => 0x11,
        'x' => 0x2D,
        'y' => 0x15,
        'z' => 0x2C,
        '1' | '!' => 0x02,
        '2' | '@' => 0x03,
        '3' | '#' => 0x04,
        '4' | '$' => 0x05,
        '5' | '%' => 0x06,
        '6' | '^' => 0x07,
        '7' | '&' => 0x08,
        '8' | '*' => 0x09,
        '9' | '(' => 0x0A,
        '0' | ')' => 0x0B,
        '-' | '_' => 0x0C,
        '=' | '+' => 0x0D,
        '[' | '{' => 0x1A,
        ']' | '}' => 0x1B,
        '\\' | '|' => 0x2B,
        ';' | ':' => 0x27,
        '\'' | '"' => 0x28,
        '`' | '~' => 0x29,
        ',' | '<' => 0x33,
        '.' | '>' => 0x34,
        '/' | '?' => 0x35,
        ' ' => 0x39,
        '\n' | '\r' => 0x1C,
        '\t' => 0x0F,
        '\u{0008}' => 0x0E,
        '\u{001B}' => 0x01,
        _ => return None,
    };
    Some(RdpScancode::new(code, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_ascii_shifted_symbols_modifiers_functions_navigation_and_unicode() {
        let lower_a = translate_key("a", Some("KeyA")).unwrap();
        assert_eq!(lower_a.keysym, b'a' as u32);
        assert_eq!(
            lower_a.rdp,
            RdpKeyAction::Scancode(RdpScancode::new(0x1E, false))
        );

        let upper_z = translate_key("Z", Some("KeyZ")).unwrap();
        assert_eq!(upper_z.keysym, b'Z' as u32);
        assert_eq!(
            upper_z.rdp,
            RdpKeyAction::Scancode(RdpScancode::new(0x2C, false))
        );

        let at_sign = translate_key("@", Some("Digit2")).unwrap();
        assert_eq!(at_sign.keysym, b'@' as u32);
        assert_eq!(
            at_sign.rdp,
            RdpKeyAction::Scancode(RdpScancode::new(0x03, false))
        );

        let alt_right = translate_key("AltRight", Some("AltRight")).unwrap();
        assert_eq!(alt_right.keysym, 0xFFEA);
        assert_eq!(
            alt_right.rdp,
            RdpKeyAction::Scancode(RdpScancode::new(0x38, true))
        );

        for (logical, physical, expected_keysym) in [
            ("Alt", "AltRight", 0xFFEA),
            ("Control", "ControlRight", 0xFFE4),
            ("Shift", "ShiftRight", 0xFFE2),
            ("Meta", "MetaRight", 0xFFEC),
        ] {
            let sided = translate_key(logical, Some(physical)).unwrap();
            assert_eq!(sided.keysym, expected_keysym);
        }

        let ctrl_left = translate_key("control", None).unwrap();
        assert_eq!(ctrl_left.keysym, 0xFFE3);
        assert_eq!(
            ctrl_left.rdp,
            RdpKeyAction::Scancode(RdpScancode::new(0x1D, false))
        );

        for (name, expected_keysym, expected_scancode) in [
            ("F1", 0xFFBE, 0x3B),
            ("f10", 0xFFC7, 0x44),
            ("F11", 0xFFC8, 0x57),
            ("F12", 0xFFC9, 0x58),
        ] {
            let mapped = translate_key(name, None).unwrap();
            assert_eq!(mapped.keysym, expected_keysym);
            assert_eq!(
                mapped.rdp,
                RdpKeyAction::Scancode(RdpScancode::new(expected_scancode, false))
            );
        }

        for (name, expected_keysym, expected_scancode) in [
            ("ArrowUp", 0xFF52, 0x48),
            ("down", 0xFF54, 0x50),
            ("ArrowLeft", 0xFF51, 0x4B),
            ("right", 0xFF53, 0x4D),
            ("Insert", 0xFF63, 0x52),
            ("Delete", 0xFFFF, 0x53),
            ("Home", 0xFF50, 0x47),
            ("End", 0xFF57, 0x4F),
            ("pageup", 0xFF55, 0x49),
            ("pagedown", 0xFF56, 0x51),
        ] {
            let mapped = translate_key(name, None).unwrap();
            assert_eq!(mapped.keysym, expected_keysym);
            assert_eq!(
                mapped.rdp,
                RdpKeyAction::Scancode(RdpScancode::new(expected_scancode, true))
            );
        }

        let viet = translate_key("ệ", None).unwrap();
        assert_eq!(viet.keysym, 0x0100_0000 | ('ệ' as u32));
        assert_eq!(viet.rdp, RdpKeyAction::Unicode('ệ' as u16));

        let vnc_cad = vnc_ctrl_alt_del_sequence();
        assert_eq!(
            vnc_cad,
            vec![
                (0xFFE3, true),
                (0xFFE9, true),
                (0xFFFF, true),
                (0xFFFF, false),
                (0xFFE9, false),
                (0xFFE3, false),
            ]
        );
        let rdp_cad = rdp_ctrl_alt_del_sequence();
        assert_eq!(rdp_cad[2], (RdpScancode::new(0x53, true), true));
        assert_eq!(rdp_cad[3], (RdpScancode::new(0x53, true), false));
    }
}
