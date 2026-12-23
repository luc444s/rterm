//! Keyboard input encoding to VT escape sequences and normalized input events.

use crate::mouse::{MouseButton, MouseEventKind};

/// A logical key independent of keyboard layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A printable character (UTF-8 encoded on output).
    Char(char),
    Enter,
    Tab,
    BackTab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    /// Function key `F1` through `F12`.
    F(u8),
}

/// Modifier keys held during a key event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const fn new(ctrl: bool, alt: bool, shift: bool) -> Self {
        Self { ctrl, alt, shift }
    }

    pub const fn is_empty(&self) -> bool {
        !self.ctrl && !self.alt && !self.shift
    }

    /// xterm modifier parameter (`1 + shift + 2*alt + 4*ctrl`).
    const fn xterm_param(&self) -> u8 {
        1 + (self.shift as u8) + 2 * (self.alt as u8) + 4 * (self.ctrl as u8)
    }
}

/// Encode `key` using the normal cursor-key mode and no modifiers.
pub fn encode_key(key: Key, app_cursor_keys: bool) -> Vec<u8> {
    encode_key_with_mods(key, Modifiers::default(), app_cursor_keys)
}

/// Encode `key` plus modifiers to bytes, honoring normal (`ESC [`) or
/// application (`ESC O`) cursor-key mode.
pub fn encode_key_with_mods(key: Key, mods: Modifiers, app_cursor_keys: bool) -> Vec<u8> {
    let mut out = Vec::new();
    match key {
        Key::Char(ch) => {
            if mods.ctrl {
                if let Some(byte) = control_byte(ch) {
                    if mods.alt {
                        out.push(0x1b);
                    }
                    out.push(byte);
                    return out;
                }
            }
            if mods.alt {
                out.push(0x1b);
            }
            let mut buf = [0u8; 4];
            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            return out;
        }
        Key::Enter => out.push(b'\r'),
        Key::Tab => out.push(b'\t'),
        Key::BackTab => {
            out.extend_from_slice(b"\x1b[Z");
            return out;
        }
        Key::Backspace => out.push(0x7f),
        Key::Escape => out.push(0x1b),
        _ => {
            let param = mods.xterm_param();
            let modified = param > 1;
            let (prefix, final_byte) = match key {
                Key::Up => (b'A', None),
                Key::Down => (b'B', None),
                Key::Left => (b'D', None),
                Key::Right => (b'C', None),
                Key::Home => (b'H', None),
                Key::End => (b'F', None),
                Key::Insert => (b'~', Some(b"2")),
                Key::Delete => (b'~', Some(b"3")),
                Key::PageUp => (b'~', Some(b"5")),
                Key::PageDown => (b'~', Some(b"6")),
                Key::F(n) => return encode_function(n, mods),
                _ => unreachable!(),
            };
            if modified {
                out.extend_from_slice(b"\x1b[");
                if let Some(num) = final_byte {
                    out.extend_from_slice(num);
                } else {
                    out.extend_from_slice(b"1");
                }
                if param > 1 {
                    out.push(b';');
                    push_u8(&mut out, param);
                }
                if final_byte.is_none() {
                    // Cursor keys with a modifier always use CSI form.
                }
                out.push(if final_byte.is_some() { b'~' } else { prefix });
                return out;
            }
            if final_byte.is_some() {
                out.extend_from_slice(b"\x1b[");
                if let Some(num) = final_byte {
                    out.extend_from_slice(num);
                }
                out.push(b'~');
            } else if app_cursor_keys {
                out.extend_from_slice(b"\x1bO");
                out.push(prefix);
            } else {
                out.extend_from_slice(b"\x1b[");
                out.push(prefix);
            }
            return out;
        }
    }
    if mods.alt {
        let mut prefixed = vec![0x1b];
        prefixed.extend_from_slice(&out);
        prefixed
    } else {
        out
    }
}

fn encode_function(n: u8, mods: Modifiers) -> Vec<u8> {
    let param = mods.xterm_param();
    let mut out = Vec::new();
    if (1..=4).contains(&n) {
        if param > 1 {
            out.extend_from_slice(b"\x1b[1;");
            push_u8(&mut out, param);
            out.push(b'P' + (n - 1));
        } else {
            out.extend_from_slice(b"\x1bO");
            out.push(b'P' + (n - 1));
        }
        return out;
    }
    let code = match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        _ => {
            let mut buf = [0u8; 4];
            out.extend_from_slice(b"\x1b[");
            out.extend_from_slice('F'.encode_utf8(&mut buf).as_bytes());
            push_u8(&mut out, n);
            out.push(b'~');
            return out;
        }
    };
    out.extend_from_slice(b"\x1b[");
    push_u8(&mut out, code);
    if param > 1 {
        out.push(b';');
        push_u8(&mut out, param);
    }
    out.push(b'~');
    out
}

fn push_u8(out: &mut Vec<u8>, value: u8) {
    let mut buf = [0u8; 3];
    let mut n = value;
    if n >= 100 {
        buf[0] = b'0' + n / 100;
        n %= 100;
        buf[1] = b'0' + n / 10;
        buf[2] = b'0' + n % 10;
        out.extend_from_slice(&buf);
    } else if n >= 10 {
        buf[0] = b'0' + n / 10;
        buf[1] = b'0' + n % 10;
        out.extend_from_slice(&buf[..2]);
    } else {
        out.push(b'0' + n);
    }
}

const fn control_byte(ch: char) -> Option<u8> {
    let cp = ch as u32;
    match cp {
        0x40..=0x5f => Some((cp as u8) - 0x40),
        0x61..=0x7a => Some((cp as u8) - 0x60),
        0x20 => Some(0),
        0x3f => Some(0x7f),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_plain_and_utf8_characters() {
        assert_eq!(encode_key(Key::Char('a'), false), b"a");
        assert_eq!(encode_key(Key::Char('é'), false), "é".as_bytes());
        assert_eq!(encode_key(Key::Char('中'), true), "中".as_bytes());
    }

    #[test]
    fn encodes_cursor_keys_in_normal_and_application_modes() {
        assert_eq!(encode_key(Key::Up, false), b"\x1b[A");
        assert_eq!(encode_key(Key::Up, true), b"\x1bOA");
        assert_eq!(encode_key(Key::Home, false), b"\x1b[H");
        assert_eq!(encode_key(Key::End, true), b"\x1bOF");
    }

    #[test]
    fn encodes_editing_and_function_keys() {
        assert_eq!(encode_key(Key::Delete, false), b"\x1b[3~");
        assert_eq!(encode_key(Key::PageUp, false), b"\x1b[5~");
        assert_eq!(encode_key(Key::F(1), false), b"\x1bOP");
        assert_eq!(encode_key(Key::F(5), false), b"\x1b[15~");
        assert_eq!(encode_key(Key::F(12), false), b"\x1b[24~");
    }

    #[test]
    fn encodes_ctrl_alt_and_modifiers() {
        assert_eq!(
            encode_key_with_mods(Key::Char('c'), Modifiers::new(true, false, false), false),
            vec![0x03]
        );
        assert_eq!(
            encode_key_with_mods(Key::Char('x'), Modifiers::new(false, true, false), false),
            b"\x1bx"
        );
        assert_eq!(
            encode_key_with_mods(Key::Right, Modifiers::new(true, false, false), false),
            b"\x1b[1;5C"
        );
        assert_eq!(
            encode_key_with_mods(Key::F(5), Modifiers::new(false, false, true), false),
            b"\x1b[15;2~"
        );
    }
}

/// Input event produced by a window backend, awaiting terminal encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Key {
        key: Key,
        mods: Modifiers,
    },
    KeyRelease {
        key: Key,
    },
    Mouse {
        kind: MouseEventKind,
        button: MouseButton,
        x: u16,
        y: u16,
    },
}
