use std::collections::BTreeMap;
use std::{env, io, iter};

use crate::InitConfig;
use crate::service::ServiceOutcome;
use crate::unit::UnitId;

pub fn subst_env(arg: &str) -> String {
    if let Some(stripped) = arg.strip_prefix('$') {
        env::var(stripped).unwrap_or_default()
    } else {
        arg.to_owned()
    }
}

pub struct Script {
    pub commands: Vec<Command>,
    pub requires: Vec<UnitId>,
    pub requires_weak: Vec<UnitId>,
}

impl Script {
    pub fn from_str(config: &str, errors: &mut Vec<String>) -> io::Result<Script> {
        let mut commands = vec![];
        let mut requires = vec![];
        let mut requires_weak = vec![];

        for line_raw in config.lines() {
            let line = line_raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let args = line.split(' ').map(subst_env);

            match Command::parse(args, &mut requires, &mut requires_weak) {
                Ok(None) => {}
                Ok(Some(command)) => commands.push(command),
                Err(err) => errors.push(err),
            }
        }

        Ok(Script {
            commands,
            requires,
            requires_weak,
        })
    }

    pub fn supports_strong_readiness(&self) -> bool {
        self.commands
            .iter()
            .all(Command::supports_strong_readiness)
    }
}

#[derive(Clone, Debug)]
pub struct Command {
    process: Process,
    kind: CommandKind,
}

#[derive(Clone, Debug)]
enum CommandKind {
    Oneshot,
    OneshotAsync,
}

impl Command {
    fn parse(
        mut args: impl Iterator<Item = String>,
        requires: &mut Vec<UnitId>,
        requires_weak: &mut Vec<UnitId>,
    ) -> Result<Option<Command>, String> {
        let Some(cmd) = args.next() else {
            return Ok(None);
        };

        match cmd.as_str() {
            "requires" => {
                requires.extend(args.map(UnitId));
                Ok(None)
            }
            "requires_weak" => {
                requires_weak.extend(args.map(UnitId));
                Ok(None)
            }
            "nowait" => {
                let process = Process::parse(args)?;
                Ok(Some(Command {
                    process,
                    kind: CommandKind::OneshotAsync,
                }))
            }
            _ => {
                let process = Process::parse(iter::once(cmd).chain(args))?;
                Ok(Some(Command {
                    process,
                    kind: CommandKind::Oneshot,
                }))
            }
        }
    }

    fn supports_strong_readiness(&self) -> bool {
        !matches!(&self.kind, CommandKind::OneshotAsync)
    }

    pub fn run(&self, config: &mut InitConfig) -> io::Result<ServiceOutcome> {
        let Command { process, kind } = self;

        if config.skip_cmd.contains(&process.cmd) {
            eprintln!(
                "init: skipping '{} {}'",
                process.cmd,
                process.args.join(" ")
            );
            return Ok(ServiceOutcome::Skipped);
        }

        let mut command = std::process::Command::new(&process.cmd);
        command.args(process.args.iter().map(|arg| subst_env(arg)));
        command.env_clear();
        command.envs(&config.envs).envs(&process.envs);
        command.current_dir(&config.cwd);

        let mut child = command.spawn()?;

        match kind {
            CommandKind::Oneshot => {
                let exit_status = child.wait()?;
                if exit_status.success() {
                    Ok(ServiceOutcome::Ready)
                } else {
                    Err(io::Error::other(format!(
                        "{command:?} exited unsuccessfully: {exit_status}"
                    )))
                }
            }
            CommandKind::OneshotAsync => Ok(ServiceOutcome::Started),
        }
    }
}

#[derive(Clone, Debug)]
struct Process {
    cmd: String,
    args: Vec<String>,
    envs: BTreeMap<String, String>,
}

impl Process {
    fn parse(parts: impl Iterator<Item = String>) -> Result<Process, String> {
        let mut cmd = None;
        let mut args = vec![];
        let mut envs = BTreeMap::new();

        for arg in parts {
            if cmd.is_none() {
                if let Some((env, value)) = arg.split_once('=') {
                    let value = if value == "$" {
                        env::var(env).unwrap_or_default()
                    } else {
                        subst_env(value)
                    };
                    if !value.is_empty() {
                        envs.insert(env.to_owned(), value);
                    }
                } else {
                    cmd = Some(arg);
                }
            } else {
                args.push(arg);
            }
        }

        if let Some(cmd) = cmd {
            Ok(Process { cmd, args, envs })
        } else {
            Err("no command given".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strong_and_weak_dependencies_separately() {
        let mut errors = Vec::new();
        let script = Script::from_str(
            "requires storage.service network.target\nrequires_weak logd.service\n",
            &mut errors,
        )
        .unwrap();

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            script.requires,
            vec![
                UnitId("storage.service".into()),
                UnitId("network.target".into())
            ]
        );
        assert_eq!(script.requires_weak, vec![UnitId("logd.service".into())]);
    }

    #[test]
    fn asynchronous_commands_are_not_strong_readiness_providers() {
        let mut errors = Vec::new();
        let script = Script::from_str("nowait worker --background\n", &mut errors).unwrap();

        assert!(errors.is_empty(), "{errors:?}");
        assert!(!script.supports_strong_readiness());
    }
}
