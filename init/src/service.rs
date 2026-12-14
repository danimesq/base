use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::{env, io};

use serde::Deserialize;

use crate::script::subst_env;

/// Result of starting a unit.
///
/// `Ready` is safe for strong dependents. `Started` means an asynchronous
/// process was spawned, but it has not established a readiness contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceOutcome {
    Ready,
    Started,
    Skipped,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub envs: BTreeMap<String, String>,
    #[serde(default)]
    pub inherit_envs: BTreeSet<String>,
    #[serde(rename = "type")]
    pub type_: ServiceType,
    #[serde(default)]
    pub priority: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceType {
    #[default]
    Notify,
    Scheme(String),
    Oneshot,
    OneshotAsync,
}

impl Service {
    /// Starts the service and returns only after its readiness contract succeeds.
    ///
    /// OneshotAsync deliberately reports `Started`, not `Ready`, because no
    /// completion or readiness handshake is available for its child process.
    pub fn spawn(&self, base_envs: &BTreeMap<String, OsString>) -> io::Result<ServiceOutcome> {
        // Scheme registration relies on Redox namespace syscalls and cannot be
        // emulated by a Linux host test. Reject it before spawning the service.
        #[cfg(not(target_os = "redox"))]
        if let ServiceType::Scheme(scheme) = &self.type_ {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("Scheme service {scheme:?} readiness is only available on Redox"),
            ));
        }

        let mut command = Command::new(&self.cmd);
        command.args(self.args.iter().map(|arg| subst_env(arg)));
        command.env_clear();
        for env in &self.inherit_envs {
            if let Some(value) = env::var_os(env) {
                command.env(env, value);
            }
        }
        command.envs(base_envs).envs(&self.envs);

        let (mut read_pipe, write_pipe) = io::pipe()?;
        unsafe { pass_fd(&mut command, "INIT_NOTIFY", write_pipe.as_raw_fd()) };

        if let Some(priority) = self.priority {
            unsafe {
                command.pre_exec(move || {
                    if libc::setpriority(libc::PRIO_PROCESS, 0, priority) == -1 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
        }

        let mut child = command.spawn()?;
        drop(write_pipe);

        match &self.type_ {
            ServiceType::Notify => {
                let mut notification = [0];
                read_pipe.read_exact(&mut notification).map_err(|err| {
                    io::Error::other(format!(
                        "{command:?} exited or failed before notifying readiness: {err}"
                    ))
                })?;
                Ok(ServiceOutcome::Ready)
            }
            #[cfg(target_os = "redox")]
            ServiceType::Scheme(scheme) => {
                let mut new_fd = usize::MAX;

                loop {
                    match libredox::call::call_ro(
                        read_pipe.as_raw_fd() as usize,
                        unsafe { plain::as_mut_bytes(&mut new_fd) },
                        syscall::CallFlags::FD | syscall::CallFlags::FD_UPPER,
                        &[],
                    ) {
                        Err(err) if err.is_interrupt() => continue,
                        Ok(0) => {
                            return Err(io::Error::other(format!(
                                "{command:?} exited without registering scheme readiness"
                            )));
                        }
                        Ok(1) => break,
                        Ok(n) => {
                            return Err(io::Error::other(format!(
                                "{command:?} returned an invalid number of scheme fds: {n}"
                            )));
                        }
                        Err(err) => {
                            return Err(io::Error::other(format!(
                                "failed waiting for {command:?} scheme readiness: {err}"
                            )));
                        }
                    }
                }

                let current_namespace_fd = libredox::call::getns().map_err(|err| {
                    io::Error::other(format!(
                        "failed to obtain namespace while registering {scheme}: {err}"
                    ))
                })?;
                libredox::call::register_scheme_to_ns(current_namespace_fd, scheme, new_fd)
                    .map_err(|err| {
                        io::Error::other(format!(
                            "failed to register scheme {scheme} from {command:?}: {err}"
                        ))
                    })?;

                Ok(ServiceOutcome::Ready)
            }
            #[cfg(not(target_os = "redox"))]
            ServiceType::Scheme(_) => unreachable!("host Scheme requests are rejected above"),
            ServiceType::Oneshot => {
                drop(read_pipe);
                let exit_status = child.wait()?;
                if exit_status.success() {
                    Ok(ServiceOutcome::Ready)
                } else {
                    Err(io::Error::other(format!(
                        "{command:?} exited unsuccessfully: {exit_status}"
                    )))
                }
            }
            ServiceType::OneshotAsync => {
                drop(read_pipe);
                Ok(ServiceOutcome::Started)
            }
        }
    }
}

unsafe fn pass_fd(cmd: &mut Command, env: &str, fd: RawFd) {
    cmd.env(env, format!("{fd}"));
    unsafe {
        cmd.pre_exec(move || {
            // Pass the readiness pipe to the child process.
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(cmd: &str, args: &[&str], type_: ServiceType) -> Service {
        Service {
            cmd: cmd.into(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            envs: BTreeMap::new(),
            inherit_envs: BTreeSet::new(),
            type_,
            priority: None,
        }
    }

    #[test]
    fn spawn_failure_is_returned_to_the_scheduler() {
        let missing =
            std::env::temp_dir().join(format!("missing-init-service-{}", std::process::id()));
        let service = service(&missing.display().to_string(), &[], ServiceType::Notify);

        assert!(service.spawn(&BTreeMap::new()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notify_is_ready_only_after_the_child_signals() {
        let service = service(
            "/bin/bash",
            &["-c", "printf x >&\"$INIT_NOTIFY\""],
            ServiceType::Notify,
        );

        assert_eq!(
            service.spawn(&BTreeMap::new()).unwrap(),
            ServiceOutcome::Ready
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn notify_eof_is_a_readiness_failure() {
        let service = service("/bin/sh", &["-c", "exit 0"], ServiceType::Notify);

        assert!(service.spawn(&BTreeMap::new()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oneshot_nonzero_exit_is_a_startup_failure() {
        let service = service("/bin/sh", &["-c", "exit 23"], ServiceType::Oneshot);

        assert!(service.spawn(&BTreeMap::new()).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scheme_readiness_is_explicitly_unsupported_on_hosts() {
        let service = service(
            "/bin/sh",
            &["-c", "exit 0"],
            ServiceType::Scheme("test".into()),
        );

        let error = service.spawn(&BTreeMap::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oneshot_async_reports_started_instead_of_ready() {
        let service = service("/bin/sh", &["-c", "exit 0"], ServiceType::OneshotAsync);

        assert_eq!(
            service.spawn(&BTreeMap::new()).unwrap(),
            ServiceOutcome::Started
        );
    }
}
