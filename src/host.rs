//! Host event loop wiring PTY, terminal parser and Wayland backend.

use crate::cli::{Backend as BackendChoice, DEFAULT_COLS, DEFAULT_ROWS, Options};
use crate::input::{InputEvent, encode_key_with_mods};
use crate::mouse::{MouseButton, MouseEvent, MouseEventKind, encode_mouse};
use crate::pty::Pty;
use crate::repeat::KeyRepeat;
use crate::vt::{MouseMode, Terminal};
use crate::window::WindowBackend;
use std::io;
use std::mem::MaybeUninit;
use std::time::{Duration, Instant};

pub fn run(options: &Options) -> Result<(), String> {
    let _instance_lock = if options.single_instance {
        Some(crate::lock::InstanceLock::acquire_or_replace()?)
    } else {
        None
    };
    let (cols, rows) = initial_grid(options);
    configure_child_env(options, cols, rows);
    let argv: Vec<&str> = options.command.iter().map(String::as_str).collect();
    let mut pty =
        Pty::spawn(&argv, cols, rows).map_err(|err| format!("failed to spawn command: {err}"))?;

    let signals = match Signals::new() {
        Ok(signals) => signals,
        Err(err) => {
            terminate_child(&mut pty);
            return Err(format!("failed to set up signal handling: {err}"));
        }
    };

    let mut backend = match connect_backend(options, cols, rows) {
        Ok(backend) => backend,
        Err(err) => {
            terminate_child(&mut pty);
            return Err(err);
        }
    };

    let mut terminal = Terminal::new(cols as usize, rows as usize);
    let mut state = LoopState {
        dirty: true,
        input_events: Vec::with_capacity(16),
        repeat: KeyRepeat::new(options.key_repeat),
        started: Instant::now(),
    };
    let result = event_loop(
        &mut pty,
        &mut terminal,
        backend.as_mut(),
        &signals,
        &mut state,
    );
    terminate_child(&mut pty);
    result
}

fn wayland_available() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some()
    {
        return true;
    }
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if std::path::Path::new(&runtime_dir)
            .join("wayland-0")
            .exists()
        {
            return true;
        }
    }
    false
}

fn x11_available() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn initial_grid(options: &Options) -> (u16, u16) {
    if options.normal_window {
        (DEFAULT_COLS, DEFAULT_ROWS)
    } else {
        (options.cols, options.rows)
    }
}

fn connect_backend(
    options: &Options,
    cols: u16,
    rows: u16,
) -> Result<Box<dyn WindowBackend>, String> {
    let wayland = |options: &Options| -> Result<Box<dyn WindowBackend>, String> {
        crate::wayland::Backend::connect(
            options.font.as_deref(),
            options.font_px,
            options.scale,
            cols as usize,
            rows as usize,
            options.format,
            options.normal_window,
        )
        .map(|backend| Box::new(backend) as Box<dyn WindowBackend>)
    };
    let x11 = |options: &Options| -> Result<Box<dyn WindowBackend>, String> {
        crate::x11::Backend::connect(
            options.font.as_deref(),
            options.font_px,
            options.scale,
            cols as usize,
            rows as usize,
            options.format,
            options.normal_window,
        )
        .map(|backend| Box::new(backend) as Box<dyn WindowBackend>)
    };
    match options.backend {
        BackendChoice::Wayland => wayland(options),
        BackendChoice::X11 => x11(options),
        BackendChoice::Auto => {
            let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            let prefer_wayland = match session.as_str() {
                "wayland" => true,
                "x11" => false,
                _ => wayland_available(),
            };
            if prefer_wayland {
                match wayland(options) {
                    Ok(backend) => Ok(backend),
                    Err(err) if x11_available() => x11(options).map_err(|x11_err| {
                        format!("Wayland failed: {err}; X11 fallback failed: {x11_err}")
                    }),
                    Err(err) => Err(err),
                }
            } else if x11_available() {
                x11(options)
            } else if wayland_available() {
                wayland(options)
            } else {
                Err("no display server detected: set WAYLAND_DISPLAY or DISPLAY".to_string())
            }
        }
    }
}

struct LoopState {
    dirty: bool,
    input_events: Vec<InputEvent>,
    repeat: KeyRepeat,
    started: Instant,
}

fn event_loop(
    pty: &mut Pty,
    terminal: &mut Terminal,
    backend: &mut dyn WindowBackend,
    signals: &Signals,
    state: &mut LoopState,
) -> Result<(), String> {
    loop {
        backend.dispatch_pending()?;
        if backend.should_close() {
            return Ok(());
        }
        if let Some((cols, rows)) = backend.take_resize() {
            terminal.resize(cols as usize, rows as usize);
            pty.resize(cols, rows)
                .map_err(|err| format!("failed to resize PTY: {err}"))?;
            state.dirty = true;
        }
        forward_input(
            backend,
            terminal,
            pty,
            &mut state.input_events,
            &mut state.repeat,
            state.started.elapsed(),
        );

        if let Some(status) = pty
            .try_wait()
            .map_err(|err| format!("failed to query child: {err}"))?
        {
            let _ = status;
            return Ok(());
        }

        if state.dirty || backend.take_redraw() {
            if backend.is_configured() {
                if backend.present(terminal.grid(), terminal.cursor_visible())? {
                    state.dirty = false;
                } else {
                    backend.request_redraw();
                }
            } else {
                backend.request_redraw();
            }
        }

        backend.flush()?;

        let mut fds = [
            libc::pollfd {
                fd: pty.master_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: backend.poll_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: signals.fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        let timeout = state
            .repeat
            .timeout(state.started.elapsed())
            .map(|wait| {
                let millis = wait.as_millis() as i64;
                let rounded = if wait.subsec_nanos() % 1_000_000 == 0 {
                    millis
                } else {
                    millis + 1
                };
                rounded.clamp(0, i32::MAX as i64) as libc::c_int
            })
            .unwrap_or(-1);
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll failed: {err}"));
        }

        if fds[2].revents & libc::POLLIN != 0 {
            let _ = signals.drain();
            return Ok(());
        }

        if fds[1].revents != 0 {
            backend.read_events()?;
        }

        if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            let mut buf = [0u8; 8192];
            match pty.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    terminal.feed(&buf[..n]);
                    state.dirty = true;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("PTY read failed: {err}")),
            }
        }
    }
}

fn forward_input(
    backend: &mut dyn WindowBackend,
    terminal: &Terminal,
    pty: &mut Pty,
    events: &mut Vec<InputEvent>,
    repeat: &mut KeyRepeat,
    now: Duration,
) {
    backend.drain_input_into(events);
    for &event in events.iter() {
        match event {
            InputEvent::Key { key, mods } => {
                repeat.press(key, mods, now);
                let bytes = encode_key_with_mods(key, mods, terminal.app_cursor_keys());
                let _ = pty.write_all(&bytes);
            }
            InputEvent::KeyRelease { key } => repeat.release(key),
            InputEvent::Mouse { kind, button, x, y } => {
                let mode = terminal.mouse_mode();
                if mode == MouseMode::Off {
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

fn configure_child_env(options: &Options, cols: u16, rows: u16) {
    // GNOME keybindings launch commands without WAYLAND_DISPLAY; rterm can
    // infer the default Wayland socket, and children/apps need the variable.
    let wants_wayland = match options.backend {
        BackendChoice::Wayland => true,
        BackendChoice::X11 => false,
        BackendChoice::Auto => {
            let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
            session != "x11" && std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty())
        }
    };
    if wants_wayland
        && std::env::var_os("WAYLAND_DISPLAY").is_none_or(|value| value.is_empty())
        && let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && std::path::Path::new(&runtime_dir)
            .join("wayland-0")
            .exists()
    {
        // SAFETY: called once before the PTY is forked and before any threads exist.
        unsafe {
            std::env::set_var("WAYLAND_DISPLAY", "wayland-0");
        }
    }
    // SAFETY: called once before the PTY is forked and before any threads exist.
    unsafe {
        std::env::set_var("TERM", "xterm-256color");
        std::env::set_var("COLORTERM", "truecolor");
        std::env::set_var("COLUMNS", cols.to_string());
        std::env::set_var("LINES", rows.to_string());
    }
}

fn terminate_child(pty: &mut Pty) {
    if let Ok(Some(_)) = pty.try_wait() {
        return;
    }
    let _ = pty.kill(libc::SIGTERM);
    for _ in 0..20 {
        if let Ok(Some(_)) = pty.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = pty.kill(libc::SIGKILL);
    let _ = pty.wait();
}

struct Signals {
    fd: libc::c_int,
}

impl Signals {
    fn new() -> io::Result<Self> {
        let mut set = MaybeUninit::<libc::sigset_t>::uninit();
        let fd = unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            let mut set = set.assume_init();
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            if libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) < 0 {
                return Err(io::Error::last_os_error());
            }
            libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK)
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd })
    }

    fn fd(&self) -> libc::c_int {
        self.fd
    }

    fn drain(&self) -> bool {
        let mut info = MaybeUninit::<libc::signalfd_siginfo>::zeroed();
        let n = unsafe {
            libc::read(
                self.fd,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<libc::signalfd_siginfo>(),
            )
        };
        n > 0
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}
