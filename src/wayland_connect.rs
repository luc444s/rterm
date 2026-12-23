//! Wayland socket connection fallback when the launcher omits `WAYLAND_DISPLAY`.

use std::env;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use wayland_client::Connection;

pub(crate) fn connect_wayland() -> Result<Connection, String> {
    match Connection::connect_to_env() {
        Ok(connection) => Ok(connection),
        Err(first_error) => {
            if env::var_os("WAYLAND_DISPLAY").is_none() && env::var_os("WAYLAND_SOCKET").is_none() {
                if let Some(runtime_dir) = env::var_os("XDG_RUNTIME_DIR") {
                    let path = PathBuf::from(runtime_dir).join("wayland-0");
                    if path.exists() {
                        let stream = UnixStream::connect(&path).map_err(|err| {
                            format!("failed to connect to {}: {err}", path.display())
                        })?;
                        return Connection::from_socket(stream).map_err(|err| {
                            format!("failed to initialize Wayland connection: {err}")
                        });
                    }
                }
            }
            Err(format!("failed to connect to Wayland: {first_error}"))
        }
    }
}
