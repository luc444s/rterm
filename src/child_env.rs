//! Environment prepared for the PTY child process.

use crate::cli::{Backend as BackendChoice, Options};

/// Variables inherited from an outer terminal multiplexer. Leaving them set
/// makes nested shells/tools believe they are still inside the outer session
/// (for example, `.bashrc` wraps `zellij` with `[ -n "$ZELLIJ" ] && return`,
/// silently doing nothing inside a new terminal window).
fn is_multiplexer_var(name: &str) -> bool {
    matches!(
        name,
        "ZELLIJ"
            | "ZELLIJ_SESSION_NAME"
            | "ZELLIJ_SESSION_ID"
            | "ZELLIJ_PANE_ID"
            | "ZELLIJ_ORIGIN_PANE_ID"
            | "ZELLIJ_SOCKET_DIR"
            | "ZELLIJ_SERVER_SOCKET"
            | "TMUX"
            | "TMUX_PANE"
            | "STY"
            | "WINDOW"
    )
}

pub(crate) fn configure_child_env(options: &Options, cols: u16, rows: u16) {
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
        for (name, _) in std::env::vars_os() {
            if let Some(name) = name.to_str() {
                if is_multiplexer_var(name) {
                    std::env::remove_var(name);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_multiplexer_variables() {
        assert!(is_multiplexer_var("ZELLIJ"));
        assert!(is_multiplexer_var("ZELLIJ_SESSION_NAME"));
        assert!(is_multiplexer_var("TMUX"));
        assert!(is_multiplexer_var("STY"));
        assert!(!is_multiplexer_var("TERM"));
        assert!(!is_multiplexer_var("COLORTERM"));
    }
}
