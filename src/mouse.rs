//! Mouse event encoding using the SGR `1006` reporting format.

/// Mouse button involved in an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseButton {
    #[default]
    Left,
    Middle,
    Right,
    None,
}

/// Kind of mouse event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEventKind {
    Press,
    Release,
    Move,
    WheelUp,
    WheelDown,
}

/// A mouse event in 1-based terminal cell coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    pub kind: MouseEventKind,
    pub button: MouseButton,
    /// 1-based column.
    pub x: u16,
    /// 1-based row.
    pub y: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl MouseEvent {
    pub const fn new(kind: MouseEventKind, button: MouseButton, x: u16, y: u16) -> Self {
        Self {
            kind,
            button,
            x,
            y,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub const fn with_mods(mut self, ctrl: bool, alt: bool, shift: bool) -> Self {
        self.ctrl = ctrl;
        self.alt = alt;
        self.shift = shift;
        self
    }
}

/// Encode an SGR mouse report: `ESC [ < b ; x ; y M` (press/move/wheel) or
/// `m` (release).
pub fn encode_mouse(event: &MouseEvent) -> Vec<u8> {
    let mut code = match event.kind {
        MouseEventKind::Press | MouseEventKind::Release => button_code(event.button),
        MouseEventKind::Move => 32 + button_code(event.button),
        MouseEventKind::WheelUp => 64,
        MouseEventKind::WheelDown => 65,
    };
    if event.shift {
        code += 4;
    }
    if event.alt {
        code += 8;
    }
    if event.ctrl {
        code += 16;
    }
    let x = event.x.max(1);
    let y = event.y.max(1);
    let final_byte = match event.kind {
        MouseEventKind::Release => 'm',
        _ => 'M',
    };
    format!("\x1b[<{code};{x};{y}{final_byte}").into_bytes()
}

/// Alias for [`encode_mouse`].
pub fn encode(event: &MouseEvent) -> Vec<u8> {
    encode_mouse(event)
}

const fn button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::None => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_press_release_and_modifiers() {
        let press = MouseEvent::new(MouseEventKind::Press, MouseButton::Left, 10, 5);
        assert_eq!(encode_mouse(&press), b"\x1b[<0;10;5M");

        let release = MouseEvent::new(MouseEventKind::Release, MouseButton::Right, 3, 4);
        assert_eq!(encode_mouse(&release), b"\x1b[<2;3;4m");

        let modified = MouseEvent::new(MouseEventKind::Press, MouseButton::Middle, 1, 1)
            .with_mods(true, true, true);
        assert_eq!(encode_mouse(&modified), b"\x1b[<29;1;1M");
    }

    #[test]
    fn encodes_motion_and_wheel() {
        let motion = MouseEvent::new(MouseEventKind::Move, MouseButton::None, 7, 8);
        assert_eq!(encode_mouse(&motion), b"\x1b[<35;7;8M");
        let wheel = MouseEvent::new(MouseEventKind::WheelUp, MouseButton::None, 2, 2);
        assert_eq!(encode_mouse(&wheel), b"\x1b[<64;2;2M");
        let down = MouseEvent::new(MouseEventKind::WheelDown, MouseButton::None, 2, 2);
        assert_eq!(encode_mouse(&down), b"\x1b[<65;2;2M");
    }
}
