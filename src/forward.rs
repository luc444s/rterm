//! Translate backend input events to PTY bytes, including key repeat and
//! normal-window scrollback wheel handling.

use crate::input::{InputEvent, encode_key_with_mods};
use crate::mouse::{MouseButton, MouseEvent, MouseEventKind, encode_mouse};
use crate::pty::Pty;
use crate::repeat::KeyRepeat;
use crate::vt::{MouseMode, Terminal};
use crate::window::WindowBackend;
use std::time::Duration;

#[allow(clippy::too_many_arguments)]
pub(crate) fn forward_input(
    backend: &mut dyn WindowBackend,
    terminal: &mut Terminal,
    pty: &mut Pty,
    events: &mut Vec<InputEvent>,
    repeat: &mut KeyRepeat,
    now: Duration,
    dirty: &mut bool,
    normal_window: bool,
) {
    backend.drain_input_into(events);
    for &event in events.iter() {
        match event {
            InputEvent::Key { key, mods } => {
                repeat.press(key, mods, now);
                if terminal.reset_scroll() {
                    *dirty = true;
                }
                let bytes = encode_key_with_mods(key, mods, terminal.app_cursor_keys());
                let _ = pty.write_all(&bytes);
            }
            InputEvent::KeyRelease { key } => repeat.release(key),
            InputEvent::Mouse { kind, button, x, y } => {
                let mode = terminal.mouse_mode();
                if mode == MouseMode::Off {
                    let changed = match kind {
                        MouseEventKind::WheelUp if normal_window => {
                            terminal.scroll_up(crate::scrollback::WHEEL_LINES)
                        }
                        MouseEventKind::WheelDown if normal_window => {
                            terminal.scroll_down(crate::scrollback::WHEEL_LINES)
                        }
                        _ => false,
                    };
                    if changed {
                        *dirty = true;
                    }
                    continue;
                }
                let send = match kind {
                    MouseEventKind::Move => match mode {
                        MouseMode::Motion => true,
                        MouseMode::Drag => button != MouseButton::None,
                        _ => false,
                    },
                    _ => true,
                };
                if !send {
                    continue;
                }
                let mouse = MouseEvent::new(kind, button, x, y);
                let bytes = encode_mouse(&mouse);
                let _ = pty.write_all(&bytes);
            }
        }
    }
    while let Some((key, mods)) = repeat.next_due(now) {
        let bytes = encode_key_with_mods(key, mods, terminal.app_cursor_keys());
        let _ = pty.write_all(&bytes);
    }
}
