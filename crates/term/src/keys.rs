//! Encodes key presses into the byte sequences a terminal program expects (xterm style).
//!
//! The encoder only handles keys that are *not* plain text. Printable characters,
//! including text produced by an input method, are delivered through the text input
//! path instead, so that IME composition keeps working.

/// A key press, independent of any GUI toolkit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyInput<'a> {
    /// The key's name: `"enter"`, `"left"`, `"f5"`, or the character on the key, such as `"a"`.
    pub key: &'a str,
    pub ctrl: bool,
    /// Option on macOS. Treated as Meta: Option+key sends ESC followed by the key.
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS.
    pub cmd: bool,
}

/// Terminal modes that change how keys are encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM: cursor keys send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
}

/// Returns the bytes to send for `input`, or `None` if the key should be handled as
/// text input (or by the application, for Command shortcuts).
pub fn encode_key(input: KeyInput<'_>, modes: KeyModes) -> Option<Vec<u8>> {
    let KeyInput {
        key,
        ctrl,
        alt,
        shift,
        cmd,
    } = input;

    if cmd {
        // A few Command shortcuts are conventional line-editing keys on macOS.
        // Every other Command shortcut belongs to the application.
        return match (key, ctrl || alt || shift) {
            ("backspace", false) => Some(b"\x15".to_vec()), // kill line (Ctrl-U)
            ("left", false) => Some(b"\x01".to_vec()),      // start of line (Ctrl-A)
            ("right", false) => Some(b"\x05".to_vec()),     // end of line (Ctrl-E)
            _ => None,
        };
    }

    let modifier = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let csi_or_ss3 = |letter: char| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}").into_bytes()
        } else if modes.app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde = |code: u8| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[{code};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let meta = |bytes: &[u8]| -> Vec<u8> {
        if alt {
            [b"\x1b".as_slice(), bytes].concat()
        } else {
            bytes.to_vec()
        }
    };

    let bytes = match key {
        "enter" => meta(b"\r"),
        "tab" if shift => b"\x1b[Z".to_vec(),
        "tab" => meta(b"\t"),
        "escape" => meta(b"\x1b"),
        "backspace" if ctrl => meta(b"\x08"),
        "backspace" => meta(b"\x7f"),
        "space" if ctrl => b"\x00".to_vec(),
        "space" if alt => b"\x1b ".to_vec(),
        // Option+Left/Right move by word, as in macOS terminals.
        "left" if alt && !ctrl && !shift => b"\x1bb".to_vec(),
        "right" if alt && !ctrl && !shift => b"\x1bf".to_vec(),
        "up" => csi_or_ss3('A'),
        "down" => csi_or_ss3('B'),
        "right" => csi_or_ss3('C'),
        "left" => csi_or_ss3('D'),
        "home" => csi_or_ss3('H'),
        "end" => csi_or_ss3('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" | "f2" | "f3" | "f4" => {
            let letter = (b'P' + key.as_bytes()[1] - b'1') as char;
            if modifier > 1 {
                format!("\x1b[1;{modifier}{letter}").into_bytes()
            } else {
                format!("\x1bO{letter}").into_bytes()
            }
        }
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            if ctrl {
                meta(&[control_byte(c)?])
            } else if alt && c.is_ascii() {
                let c = if shift { c.to_ascii_uppercase() } else { c };
                meta(&[c as u8])
            } else {
                // Plain text: deliver through the text input path.
                return None;
            }
        }
    };
    Some(bytes)
}

/// The C0 control byte for Ctrl+`c`, if there is one.
fn control_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str) -> KeyInput<'_> {
        KeyInput {
            key,
            ..Default::default()
        }
    }

    fn enc(input: KeyInput<'_>) -> Option<Vec<u8>> {
        encode_key(input, KeyModes::default())
    }

    #[test]
    fn plain_text_is_left_to_text_input() {
        assert_eq!(enc(key("a")), None);
        assert_eq!(
            enc(KeyInput {
                shift: true,
                ..key("a")
            }),
            None
        );
        assert_eq!(enc(key("中")), None);
    }

    #[test]
    fn special_keys() {
        assert_eq!(enc(key("enter")).unwrap(), b"\r");
        assert_eq!(enc(key("backspace")).unwrap(), b"\x7f");
        assert_eq!(enc(key("escape")).unwrap(), b"\x1b");
        assert_eq!(
            enc(KeyInput {
                shift: true,
                ..key("tab")
            })
            .unwrap(),
            b"\x1b[Z"
        );
        assert_eq!(enc(key("delete")).unwrap(), b"\x1b[3~");
        assert_eq!(enc(key("f1")).unwrap(), b"\x1bOP");
        assert_eq!(enc(key("f12")).unwrap(), b"\x1b[24~");
    }

    #[test]
    fn cursor_keys_respect_app_cursor_mode() {
        assert_eq!(enc(key("up")).unwrap(), b"\x1b[A");
        let app = KeyModes { app_cursor: true };
        assert_eq!(encode_key(key("up"), app).unwrap(), b"\x1bOA");
        assert_eq!(
            enc(KeyInput {
                shift: true,
                ..key("up")
            })
            .unwrap(),
            b"\x1b[1;2A"
        );
        assert_eq!(
            enc(KeyInput {
                ctrl: true,
                ..key("right")
            })
            .unwrap(),
            b"\x1b[1;5C"
        );
    }

    #[test]
    fn control_and_meta() {
        assert_eq!(
            enc(KeyInput {
                ctrl: true,
                ..key("c")
            })
            .unwrap(),
            b"\x03"
        );
        assert_eq!(
            enc(KeyInput {
                ctrl: true,
                ..key("[")
            })
            .unwrap(),
            b"\x1b"
        );
        assert_eq!(
            enc(KeyInput {
                alt: true,
                ..key("b")
            })
            .unwrap(),
            b"\x1bb"
        );
        assert_eq!(
            enc(KeyInput {
                alt: true,
                shift: true,
                ..key("b")
            })
            .unwrap(),
            b"\x1bB"
        );
        assert_eq!(
            enc(KeyInput {
                alt: true,
                ..key("enter")
            })
            .unwrap(),
            b"\x1b\r"
        );
        assert_eq!(
            enc(KeyInput {
                alt: true,
                ..key("left")
            })
            .unwrap(),
            b"\x1bb"
        );
    }

    #[test]
    fn command_shortcuts() {
        assert_eq!(
            enc(KeyInput {
                cmd: true,
                ..key("backspace")
            })
            .unwrap(),
            b"\x15"
        );
        assert_eq!(
            enc(KeyInput {
                cmd: true,
                ..key("left")
            })
            .unwrap(),
            b"\x01"
        );
        assert_eq!(
            enc(KeyInput {
                cmd: true,
                ..key("c")
            }),
            None
        );
        assert_eq!(
            enc(KeyInput {
                cmd: true,
                ..key("v")
            }),
            None
        );
    }
}
