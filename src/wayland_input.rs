//! Input decoding for the Wayland backend (keyboard via xkbcommon and pointer).

use crate::input::{InputEvent, Key, Modifiers};
use crate::mouse::{MouseButton, MouseEventKind};
use crate::wayland::State;
use std::collections::HashMap;
use wayland_client::protocol::{wl_keyboard, wl_pointer};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::xdg_toplevel;
use xkbcommon::xkb::{self, keysyms as ks};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) cell_w: usize,
    pub(crate) cell_h: usize,
    pub(crate) titlebar_h: usize,
}

struct Xkb {
    _context: xkb::Context,
    _keymap: xkb::Keymap,
    state: xkb::State,
}

pub(crate) struct InputState {
    pub(crate) geometry: Geometry,
    xkb: Option<Xkb>,
    pub(crate) pending_input: Vec<InputEvent>,
    pressed_keys: HashMap<u32, Key>,
    pointer_pos: (f64, f64),
    pointer_focus: bool,
    pointer_button: Option<MouseButton>,
    titlebar_press: bool,
}

impl InputState {
    pub(crate) fn new() -> Self {
        Self {
            geometry: Geometry {
                cols: 1,
                rows: 1,
                cell_w: 1,
                cell_h: 1,
                titlebar_h: 0,
            },
            xkb: None,
            pending_input: Vec::with_capacity(16),
            pressed_keys: HashMap::new(),
            pointer_pos: (0.0, 0.0),
            pointer_focus: false,
            pointer_button: None,
            titlebar_press: false,
        }
    }
    fn cell_at(&self, x: f64, y: f64) -> (u16, u16) {
        let cell_w = self.geometry.cell_w.max(1) as f64;
        let cell_h = self.geometry.cell_h.max(1) as f64;
        let y = y - self.geometry.titlebar_h as f64;
        let col = if x <= 0.0 { 0 } else { (x / cell_w) as usize };
        let row = if y <= 0.0 { 0 } else { (y / cell_h) as usize };
        let col = col.min(self.geometry.cols.saturating_sub(1)) as u16 + 1;
        let row = row.min(self.geometry.rows.saturating_sub(1)) as u16 + 1;
        (col, row)
    }

    fn release_key(&mut self, raw_key: u32) {
        if let Some(key) = self.pressed_keys.remove(&raw_key) {
            self.pending_input.push(InputEvent::KeyRelease { key });
        }
    }

    fn release_all_keys(&mut self) {
        for (_, key) in self.pressed_keys.drain() {
            self.pending_input.push(InputEvent::KeyRelease { key });
        }
    }

    fn in_titlebar(&self) -> bool {
        self.geometry.titlebar_h > 0
            && self.pointer_pos.1 >= 0.0
            && self.pointer_pos.1 < self.geometry.titlebar_h as f64
    }

    fn window_size(&self) -> (f64, f64) {
        let width = (self.geometry.cols * self.geometry.cell_w) as f64;
        let height = (self.geometry.rows * self.geometry.cell_h + self.geometry.titlebar_h) as f64;
        (width, height)
    }

    fn resize_edge(&self, x: f64, y: f64) -> Option<xdg_toplevel::ResizeEdge> {
        if self.geometry.titlebar_h == 0 {
            return None;
        }
        let border = 6.0;
        let (width, height) = self.window_size();
        let left = x < border;
        let right = x >= width - border;
        let top = y < border;
        let bottom = y >= height - border;
        match (left, right, top, bottom) {
            (true, _, true, _) => Some(xdg_toplevel::ResizeEdge::TopLeft),
            (_, true, true, _) => Some(xdg_toplevel::ResizeEdge::TopRight),
            (true, _, _, true) => Some(xdg_toplevel::ResizeEdge::BottomLeft),
            (_, true, _, true) => Some(xdg_toplevel::ResizeEdge::BottomRight),
            (true, _, _, _) => Some(xdg_toplevel::ResizeEdge::Left),
            (_, true, _, _) => Some(xdg_toplevel::ResizeEdge::Right),
            (_, _, true, _) => Some(xdg_toplevel::ResizeEdge::Top),
            (_, _, _, true) => Some(xdg_toplevel::ResizeEdge::Bottom),
            _ => None,
        }
    }

    fn emit_mouse(&mut self, kind: MouseEventKind, button: MouseButton) {
        let (x, y) = self.cell_at(self.pointer_pos.0, self.pointer_pos.1);
        self.pending_input
            .push(InputEvent::Mouse { kind, button, x, y });
    }

    fn pointer_button_from_code(code: u32) -> Option<MouseButton> {
        match code {
            0x110 => Some(MouseButton::Left),
            0x111 => Some(MouseButton::Right),
            0x112 => Some(MouseButton::Middle),
            _ => None,
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.input.pointer_focus = true;
                state.input.pointer_pos = (surface_x, surface_y);
            }
            wl_pointer::Event::Leave { .. } => {
                state.input.pointer_focus = false;
                state.input.pointer_button = None;
                state.input.titlebar_press = false;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.input.pointer_pos = (surface_x, surface_y);
                if state.input.pointer_focus && !state.input.in_titlebar() {
                    let button = state.input.pointer_button.unwrap_or(MouseButton::None);
                    state.input.emit_mouse(MouseEventKind::Move, button);
                }
            }
            wl_pointer::Event::Button {
                button,
                state: bs,
                serial,
                ..
            } => {
                let Some(mapped) = InputState::pointer_button_from_code(button) else {
                    return;
                };
                if let WEnum::Value(button_state) = bs {
                    match button_state {
                        wl_pointer::ButtonState::Pressed => {
                            if mapped == MouseButton::Left {
                                let (x, y) = state.input.pointer_pos;
                                if let Some(edge) = state.input.resize_edge(x, y) {
                                    if let (Some(seat), Some(toplevel)) =
                                        (state.seat.clone(), state.xdg_toplevel.clone())
                                    {
                                        toplevel.resize(&seat, serial, edge);
                                    }
                                    state.input.titlebar_press = true;
                                    return;
                                }
                                if state.input.in_titlebar() {
                                    let (width, _) = state.input.window_size();
                                    let title_h = state.input.geometry.titlebar_h as f64;
                                    if x >= width - title_h && state.input.geometry.titlebar_h > 0 {
                                        state.should_close = true;
                                    } else if x >= width - 2.0 * title_h
                                        && state.input.geometry.titlebar_h > 0
                                    {
                                        if let Some(toplevel) = state.xdg_toplevel.clone() {
                                            if state.maximized {
                                                toplevel.unset_maximized();
                                            } else {
                                                toplevel.set_maximized();
                                            }
                                            state.maximized = !state.maximized;
                                        }
                                    } else if let (Some(seat), Some(toplevel)) =
                                        (state.seat.clone(), state.xdg_toplevel.clone())
                                    {
                                        toplevel._move(&seat, serial);
                                    }
                                    state.input.titlebar_press = true;
                                    return;
                                }
                                if state.input.in_titlebar() {
                                    state.input.titlebar_press = true;
                                    return;
                                }
                            }
                            state.input.pointer_button = Some(mapped);
                            state.input.emit_mouse(MouseEventKind::Press, mapped);
                        }
                        wl_pointer::ButtonState::Released => {
                            if state.input.titlebar_press {
                                state.input.titlebar_press = false;
                                return;
                            }
                            state.input.pointer_button = None;
                            state.input.emit_mouse(MouseEventKind::Release, mapped);
                        }
                        _ => {}
                    }
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                let kind = if value < 0.0 {
                    MouseEventKind::WheelUp
                } else {
                    MouseEventKind::WheelDown
                };
                state.input.emit_mouse(kind, MouseButton::None);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                state.input.release_all_keys();
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
                let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                };
                if let Ok(Some(keymap)) = keymap {
                    let xkb_state = xkb::State::new(&keymap);
                    state.input.xkb = Some(Xkb {
                        _context: context,
                        _keymap: keymap,
                        state: xkb_state,
                    });
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb) = state.input.xkb.as_mut() {
                    xkb.state
                        .update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Leave { .. } => {
                state.input.release_all_keys();
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                let WEnum::Value(direction) = key_state else {
                    return;
                };
                let pressed = direction == wl_keyboard::KeyState::Pressed;
                let mapped = {
                    let Some(xkb) = state.input.xkb.as_mut() else {
                        return;
                    };
                    let keycode = xkb::Keycode::new(key + 8);
                    let dir = if pressed {
                        xkb::KeyDirection::Down
                    } else {
                        xkb::KeyDirection::Up
                    };
                    let _ = xkb.state.update_key(keycode, dir);
                    if !pressed {
                        None
                    } else {
                        let mods = Modifiers::new(
                            xkb.state
                                .mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE),
                            xkb.state
                                .mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE),
                            xkb.state
                                .mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE),
                        );
                        let sym = xkb.state.key_get_one_sym(keycode);
                        map_keysym(sym.raw(), &xkb.state, keycode, mods).map(|key| (key, mods))
                    }
                };
                if pressed {
                    if let Some((logical, mods)) = mapped {
                        state.input.pressed_keys.insert(key, logical);
                        state
                            .input
                            .pending_input
                            .push(InputEvent::Key { key: logical, mods });
                    }
                } else {
                    state.input.release_key(key);
                }
            }
            _ => {}
        }
    }
}

fn map_keysym(raw: u32, state: &xkb::State, keycode: xkb::Keycode, mods: Modifiers) -> Option<Key> {
    let key = match raw {
        ks::KEY_Escape => Key::Escape,
        ks::KEY_Return | ks::KEY_KP_Enter => Key::Enter,
        ks::KEY_BackSpace => Key::Backspace,
        ks::KEY_Tab => {
            if mods.shift {
                Key::BackTab
            } else {
                Key::Tab
            }
        }
        ks::KEY_ISO_Left_Tab => Key::BackTab,
        ks::KEY_Up => Key::Up,
        ks::KEY_Down => Key::Down,
        ks::KEY_Left => Key::Left,
        ks::KEY_Right => Key::Right,
        ks::KEY_Home => Key::Home,
        ks::KEY_End => Key::End,
        ks::KEY_Insert => Key::Insert,
        ks::KEY_Delete => Key::Delete,
        ks::KEY_Page_Up => Key::PageUp,
        ks::KEY_Page_Down => Key::PageDown,
        ks::KEY_F1..=ks::KEY_F12 => Key::F((raw - ks::KEY_F1 + 1) as u8),
        _ => {
            let utf8 = state.key_get_utf8(keycode);
            let ch = utf8.chars().next()?;
            Key::Char(ch)
        }
    };
    Some(key)
}
