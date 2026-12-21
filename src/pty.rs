//! Linux PTY allocation and child process spawning without a shell.
//!
//! Uses `posix_openpt`, `grantpt`, `unlockpt` and `fork` + `execvp` from libc.
//! The child inherits the full environment of the parent and the program is
//! executed directly from `argv` (no `sh -c` wrapper).

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::ptr;

/// A spawned child attached to a new pseudo-terminal master/slave pair.
pub struct Pty {
    master: libc::c_int,
    child: libc::pid_t,
    reaped: Option<libc::c_int>,
}

impl Pty {
    /// Allocate a PTY with initial size `cols` x `rows` and execute `argv`
    /// directly. An empty `argv` is an error.
    pub fn spawn(argv: &[&str], cols: u16, rows: u16) -> io::Result<Self> {
        if argv.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "argv must not be empty",
            ));
        }
        let cstrings = argv
            .iter()
            .map(|arg| CString::new(*arg))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "argument contains NUL"))?;
        let mut cargv: Vec<*const libc::c_char> = cstrings.iter().map(|arg| arg.as_ptr()).collect();
        cargv.push(ptr::null());

        let master = open_pty_master()?;
        // Ensure the master fd is closed on every error path below.
        let result = (|| -> io::Result<Pty> {
            set_winsize(master, cols, rows)?;
            let slave_path = slave_name(master)?;
            let slave = unsafe {
                libc::open(
                    slave_path.as_ptr(),
                    libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
                )
            };
            if slave < 0 {
                return Err(io::Error::last_os_error());
            }

            let pid = unsafe { libc::fork() };
            if pid < 0 {
                let err = io::Error::last_os_error();
                unsafe { libc::close(slave) };
                return Err(err);
            }
            if pid == 0 {
                // Child: create a new session, adopt the slave as controlling
                // terminal, wire stdio and exec the requested program.
                unsafe {
                    libc::close(master);
                    if libc::setsid() < 0 {
                        libc::_exit(127);
                    }
                    if libc::ioctl(slave, libc::TIOCSCTTY as _, 0) < 0 {
                        libc::_exit(127);
                    }
                    if libc::dup2(slave, 0) < 0
                        || libc::dup2(slave, 1) < 0
                        || libc::dup2(slave, 2) < 0
                    {
                        libc::_exit(127);
                    }
                    if slave > 2 {
                        libc::close(slave);
                    }
                    libc::execvp(cargv[0], cargv.as_ptr());
                    libc::_exit(127);
                }
            }

            // Parent: the child owns the slave side.
            unsafe { libc::close(slave) };
            Ok(Pty {
                master,
                child: pid,
                reaped: None,
            })
        })();

        if result.is_err() {
            unsafe { libc::close(master) };
        }
        result
    }

    /// Alias for [`Pty::spawn`].
    pub fn new(argv: &[&str], cols: u16, rows: u16) -> io::Result<Self> {
        Self::spawn(argv, cols, rows)
    }

    /// Raw master file descriptor.
    pub fn master_fd(&self) -> libc::c_int {
        self.master
    }

    /// Child process id.
    pub fn child_pid(&self) -> libc::pid_t {
        self.child
    }

    /// Update the PTY window size.
    pub fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        set_winsize(self.master, cols, rows)
    }

    /// Write all bytes to the PTY master.
    pub fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let written = unsafe { libc::write(self.master, data.as_ptr().cast(), data.len()) };
            if written < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            data = &data[written as usize..];
        }
        Ok(())
    }

    /// Read up to `buf.len()` bytes from the PTY master. Returns `Ok(0)` on
    /// EOF (including the Linux `EIO` condition after the slave closes).
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = unsafe { libc::read(self.master, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::EIO) => return Ok(0),
                _ => return Err(err),
            }
        }
    }

    /// Non-blocking check for child termination.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.reaped {
            return Ok(Some(ExitStatus::from_raw(status)));
        }
        loop {
            let mut status = 0;
            let pid = unsafe { libc::waitpid(self.child, &mut status, libc::WNOHANG) };
            if pid < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if pid == 0 {
                return Ok(None);
            }
            self.reaped = Some(status);
            return Ok(Some(ExitStatus::from_raw(status)));
        }
    }

    /// Block until the child exits and return its exit status.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.reaped {
            return Ok(ExitStatus::from_raw(status));
        }
        loop {
            let mut status = 0;
            let pid = unsafe { libc::waitpid(self.child, &mut status, 0) };
            if pid < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            self.reaped = Some(status);
            return Ok(ExitStatus::from_raw(status));
        }
    }

    /// Send `signal` to the child process.
    pub fn kill(&mut self, signal: libc::c_int) -> io::Result<()> {
        let rc = unsafe { libc::kill(self.child, signal) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe { libc::close(self.master) };
        if self.reaped.is_none() {
            // Best effort: avoid leaving a live child or zombie behind.
            if let Ok(None) = self.try_wait() {
                unsafe {
                    libc::kill(self.child, libc::SIGHUP);
                    let mut status = 0;
                    libc::waitpid(self.child, &mut status, 0);
                }
            }
        }
    }
}

fn open_pty_master() -> io::Result<libc::c_int> {
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if master < 0 {
        return Err(io::Error::last_os_error());
    }
    let grant = unsafe { libc::grantpt(master) };
    let unlock = unsafe { libc::unlockpt(master) };
    if grant != 0 || unlock != 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(master) };
        return Err(err);
    }
    Ok(master)
}

fn slave_name(master: libc::c_int) -> io::Result<CString> {
    let mut buf = [0 as libc::c_char; 128];
    let rc = unsafe { libc::ptsname_r(master, buf.as_mut_ptr(), buf.len()) };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc));
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr()) };
    Ok(name.to_owned())
}

fn set_winsize(master: libc::c_int, cols: u16, rows: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe {
        libc::ioctl(
            master,
            libc::TIOCSWINSZ as libc::c_ulong,
            &size as *const libc::winsize,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_argv_is_an_error() {
        let result = Pty::spawn(&[], 80, 24);
        assert!(result.is_err());
    }

    #[test]
    fn spawns_child_directly_and_reads_output() {
        let mut pty = Pty::spawn(&["/bin/echo", "hello pty"], 80, 24).expect("spawn pty");
        let mut output = Vec::new();
        let mut buf = [0u8; 128];
        loop {
            match pty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("hello pty"), "unexpected output: {text:?}");
        let status = pty.wait().expect("wait");
        assert!(status.success());
    }

    #[test]
    fn writes_to_child_and_waits_for_exit() {
        let mut pty = Pty::spawn(&["/bin/cat"], 80, 24).expect("spawn pty");
        pty.write_all(b"ping\n").expect("write");
        let mut buf = [0u8; 64];
        let mut output = Vec::new();
        for _ in 0..10 {
            let n = pty.read(&mut buf).expect("read");
            if n == 0 {
                break;
            }
            output.extend_from_slice(&buf[..n]);
            if output.windows(4).any(|w| w == b"ping") {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("ping"));
        pty.kill(libc::SIGKILL).expect("kill");
        let status = pty.wait().expect("wait");
        assert!(!status.success());
    }

    #[test]
    fn resize_and_try_wait_work() {
        let mut pty = Pty::spawn(&["/bin/sleep", "5"], 80, 24).expect("spawn pty");
        pty.resize(100, 30).expect("resize");
        assert!(pty.try_wait().expect("try_wait").is_none());
        pty.kill(libc::SIGKILL).expect("kill");
        let status = pty.wait().expect("wait");
        assert!(!status.success());
        assert!(pty.try_wait().expect("try_wait after").is_some());
    }
}
