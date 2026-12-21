//! Per-session single-instance lock for the desktop host window.
//!
//! Uses a non-blocking `flock(2)` on `$XDG_RUNTIME_DIR/roxi-desktop.lock`
//! (shared with legacy `roxi --desktop`). The descriptor is `O_CLOEXEC`, so
//! the hosted command and applications never inherit the lock while the host
//! process itself keeps it until exit.
//!
//! `--single-instance` also makes the launcher follow the current workspace
//! without needing a workspace protocol: if another `rterm` window is already
//! open (possibly on another workspace), the new invocation terminates it,
//! waits for the lock, and opens a fresh window on the currently active
//! workspace. Thus there is at most one window per session and it always
//! appears where Super+D was pressed.

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct InstanceLock {
    fd: libc::c_int,
}

impl InstanceLock {
    /// Acquire the session lock, replacing an existing launcher window if one
    /// is open. The old `rterm` receives SIGTERM (then SIGKILL after the grace
    /// period) so its replacement opens on the current workspace.
    pub fn acquire_or_replace() -> Result<Self, String> {
        let path = lock_path();
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| "invalid lock file path".to_string())?;
        // SAFETY: `c_path` is a valid NUL-terminated path and the mode is used
        // because O_CREAT is set.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC,
                0o600 as libc::mode_t,
            )
        };
        if fd < 0 {
            return Err(format!(
                "failed to open lock file '{}': {}",
                path.display(),
                io::Error::last_os_error()
            ));
        }

        let deadline = Instant::now() + Duration::from_millis(1500);
        let kill_deadline = deadline + Duration::from_millis(1000);
        let mut signaled: Option<libc::pid_t> = None;
        loop {
            // SAFETY: `fd` is an open, owned descriptor.
            if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                if let Err(err) = write_pid(fd) {
                    // SAFETY: `fd` is closed exactly once on this error path.
                    unsafe { libc::close(fd) };
                    return Err(err);
                }
                return Ok(Self { fd });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::WouldBlock {
                // SAFETY: `fd` is closed exactly once on this error path.
                unsafe { libc::close(fd) };
                return Err(format!("failed to lock '{}': {error}", path.display()));
            }

            let now = Instant::now();
            if let Some(pid) = read_pid(&path) {
                if is_rterm(pid) {
                    if signaled != Some(pid) && now <= kill_deadline {
                        // Polite shutdown first; the old rterm cleans up its
                        // PTY child and releases the lock.
                        // SAFETY: pid was verified as an rterm process.
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                        signaled = Some(pid);
                    } else if now > deadline {
                        // SAFETY: pid was verified as an rterm process.
                        unsafe { libc::kill(pid, libc::SIGKILL) };
                    }
                }
            }
            if now > kill_deadline {
                // SAFETY: `fd` is closed exactly once on this error path.
                unsafe { libc::close(fd) };
                return Err(format!(
                    "another launcher holds '{}' and did not exit",
                    path.display()
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // SAFETY: `fd` is owned by this guard and closed exactly once.
        unsafe { libc::close(self.fd) };
    }
}

fn write_pid(fd: libc::c_int) -> Result<(), String> {
    let text = format!("{}\n", std::process::id());
    // SAFETY: `fd` is a valid open lock descriptor; truncating and seeking to
    // zero before writing our PID.
    let truncated = unsafe { libc::ftruncate(fd, 0) };
    // SAFETY: lseek on our lock descriptor.
    let seeked = unsafe { libc::lseek(fd, 0, libc::SEEK_SET) };
    if truncated != 0 || seeked < 0 {
        return Err(format!(
            "failed to prepare lock file: {}",
            io::Error::last_os_error()
        ));
    }
    // SAFETY: writing `text` bytes from a valid slice to our lock descriptor.
    let written = unsafe { libc::write(fd, text.as_ptr().cast(), text.len()) };
    if written != text.len() as isize {
        return Err(format!(
            "failed to write lock file: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn read_pid(path: &Path) -> Option<libc::pid_t> {
    let content = std::fs::read_to_string(path).ok()?;
    content
        .trim()
        .parse::<libc::pid_t>()
        .ok()
        .filter(|pid| *pid > 1)
}

fn is_rterm(pid: libc::pid_t) -> bool {
    let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
        return false;
    };
    comm.trim() == "rterm"
}

fn lock_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        let dir = PathBuf::from(dir);
        if dir.is_dir() {
            return dir.join("roxi-desktop.lock");
        }
    }
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    Path::new("/tmp").join(format!("roxi-desktop-{uid}.lock"))
}
