//! A library for creating and managing daemons for RedoxOS.
#![feature(never_type)]

use std::io::{self, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

use libredox::Fd;
use redox_scheme::Socket;
use redox_scheme::scheme::{SchemeAsync, SchemeSync};

unsafe fn get_fd(var: &str) -> RawFd {
    let fd: RawFd = std::env::var(var)
        .unwrap_or_else(|_| {
            panic!(
                "Daemons can't be started manually. \
            Add a service config to make init start this daemon instead."
            )
        })
        .parse()
        .unwrap();
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        panic!(
            "daemon: failed to set CLOEXEC flag for {var} fd: {}",
            io::Error::last_os_error()
        );
    }
    fd
}

unsafe fn pass_fd(cmd: &mut Command, env: &str, fd: RawFd) {
    cmd.env(env, format!("{}", fd));
    unsafe {
        cmd.pre_exec(move || {
            // Pass notify pipe to child
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

/// A long running background process that handles requests.
#[must_use = "Daemon::ready must be called"]
pub struct Daemon {
    write_pipe: PipeWriter,
}

impl Daemon {
    /// Create a new daemon.
    #[expect(clippy::new_ret_no_self, reason = "Daemon is not intented to return")]
    pub fn new(f: impl FnOnce(Self) -> !) -> ! {
        let write_pipe = unsafe { io::PipeWriter::from_raw_fd(get_fd("INIT_NOTIFY")) };

        f(Daemon { write_pipe })
    }

    /// Notify the process that the daemon is ready to accept requests.
    pub fn ready(mut self) {
        self.write_pipe.write_all(&[0]).unwrap();
    }

    /// Executes a child process and waits for its readiness notification.
    ///
    /// The timeout bounds the wait for the child's `daemon.ready()` call.
    /// If the child exits or does not notify before the deadline, it is
    /// terminated and the failure is returned to the caller.
    pub fn spawn_with_timeout(mut cmd: Command, timeout: Duration) -> io::Result<()> {
        let (mut read_pipe, write_pipe) = io::pipe()?;

        unsafe { pass_fd(&mut cmd, "INIT_NOTIFY", write_pipe.as_raw_fd()) };

        let mut child = cmd.spawn()?;
        drop(write_pipe);

        match wait_for_readiness(&mut read_pipe, timeout) {
            Ok(()) => Ok(()),
            Err(err) => {
                let cleanup = match terminate_child(&mut child) {
                    Ok(status) => format!("child cleanup status: {status}"),
                    Err(cleanup_err) => {
                        format!("failed to terminate/reap child: {cleanup_err}")
                    }
                };
                Err(io::Error::new(
                    err.kind(),
                    format!(
                        "daemon: {cmd:?} failed to signal readiness within {timeout:?}: {err}; {cleanup}"
                    ),
                ))
            }
        }
    }

    /// Executes `Command` as a child process using a 60-second readiness timeout.
    ///
    /// Prefer `spawn_with_timeout` when the caller needs a different policy
    /// or wants to handle readiness failures explicitly.
    // FIXME remove once the service spawning of hwd and pcid-spawner is moved to init
    #[deprecated]
    pub fn spawn(cmd: Command) -> io::Result<()> {
        Self::spawn_with_timeout(cmd, Duration::from_secs(60))
    }
}

/// Wait for the one-byte notification written by `Daemon::ready()`.
///
/// Polling is supported by Redox's POSIX layer and lets this helper enforce a
/// deadline without leaving a detached reader thread behind.
fn wait_for_readiness(read_pipe: &mut io::PipeReader, timeout: Duration) -> io::Result<()> {
    let started = Instant::now();
    let mut notification = [0];

    loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        let timeout_ms = remaining
            .as_nanos()
            .saturating_add(999_999)
            .checked_div(1_000_000)
            .unwrap_or(0)
            .min(i32::MAX as u128) as i32;

        let mut descriptor = libc::pollfd {
            fd: read_pipe.as_raw_fd(),
            events: libc::POLLIN | libc::POLLHUP,
            revents: 0,
        };

        let result = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
        if result < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }

        if result == 0 {
            if started.elapsed() >= timeout {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "child did not send daemon readiness notification before the deadline",
                ));
            }
            continue;
        }

        if descriptor.revents & libc::POLLNVAL != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "readiness pipe became invalid while waiting for the child",
            ));
        }

        if descriptor.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            return read_pipe.read_exact(&mut notification);
        }

        if descriptor.revents & libc::POLLERR != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "readiness pipe reported a poll error",
            ));
        }

        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!(
                "unexpected poll event while waiting for daemon readiness: 0x{:x}",
                descriptor.revents
            ),
        ));
    }
}

/// Kill and reap a child whose readiness protocol failed.
fn terminate_child(child: &mut std::process::Child) -> io::Result<std::process::ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Ok(status);
    }

    child.kill()?;
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_readiness_notification() {
        let (mut reader, mut writer) = io::pipe().unwrap();
        writer.write_all(&[0]).unwrap();

        assert!(wait_for_readiness(&mut reader, Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn rejects_a_child_that_closes_without_ready() {
        let (mut reader, writer) = io::pipe().unwrap();
        drop(writer);

        let error = wait_for_readiness(&mut reader, Duration::from_secs(1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn times_out_when_the_child_stays_silent() {
        let (mut reader, _writer) = io::pipe().unwrap();

        let error = wait_for_readiness(&mut reader, Duration::from_millis(10)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn terminates_a_child_that_never_announces_readiness() {
        let mut command = Command::new("sleep");
        command.arg("30");

        let error = Daemon::spawn_with_timeout(command, Duration::from_millis(50)).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("child cleanup status"));
    }

    #[test]
    fn reports_a_child_spawn_failure() {
        let error = Daemon::spawn_with_timeout(
            Command::new("/definitely/not/a/real/redox-daemon"),
            Duration::from_secs(1),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}

/// A long running background process that handles requests using schemes.
#[must_use = "SchemeDaemon::ready must be called"]
pub struct SchemeDaemon {
    write_pipe: PipeWriter,
}

impl SchemeDaemon {
    /// Create a new daemon for use with schemes.
    #[expect(clippy::new_ret_no_self)]
    pub fn new(f: impl FnOnce(SchemeDaemon) -> !) -> ! {
        let write_pipe = unsafe { io::PipeWriter::from_raw_fd(get_fd("INIT_NOTIFY")) };

        f(SchemeDaemon { write_pipe })
    }

    /// Notify the process that the scheme daemon is ready to accept requests.
    pub fn ready_with_fd(self, cap_fd: Fd) -> syscall::Result<()> {
        libredox::call::call_wo(
            self.write_pipe.as_raw_fd() as usize,
            &cap_fd.into_raw().to_ne_bytes(),
            syscall::CallFlags::FD,
            &[],
        )?;
        Ok(())
    }

    /// Notify the process that the synchronous scheme daemon is ready to accept requests.
    pub fn ready_sync_scheme<S: SchemeSync>(
        self,
        socket: &Socket,
        scheme: &mut S,
    ) -> syscall::Result<()> {
        let cap_id = scheme.scheme_root()?;
        let cap_fd = socket.create_this_scheme_fd(0, cap_id, 0, 0)?;
        self.ready_with_fd(Fd::new(cap_fd))
    }

    /// Notify the process that the asynchronous scheme daemon is ready to accept requests.
    pub fn ready_async_scheme<S: SchemeAsync>(
        self,
        socket: &Socket,
        scheme: &mut S,
    ) -> syscall::Result<()> {
        let cap_id = scheme.scheme_root()?;
        let cap_fd = socket.create_this_scheme_fd(0, cap_id, 0, 0)?;
        self.ready_with_fd(Fd::new(cap_fd))
    }
}
