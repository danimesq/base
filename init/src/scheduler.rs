use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;

use crate::InitConfig;
use crate::service::ServiceOutcome;
use crate::unit::{Unit, UnitId, UnitKind, UnitStore};

pub struct Scheduler {
    pending: VecDeque<Job>,
    queued: BTreeSet<UnitId>,
    states: BTreeMap<UnitId, UnitState>,
}

struct Job {
    unit: UnitId,
    kind: JobKind,
}

enum JobKind {
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitState {
    Pending,
    Starting,
    Ready,
    Started,
    Failed,
    Skipped,
}

impl Scheduler {
    pub fn new() -> Scheduler {
        Scheduler {
            pending: VecDeque::new(),
            queued: BTreeSet::new(),
            states: BTreeMap::new(),
        }
    }

    #[cfg(not(test))]
    pub fn schedule_start_and_report_errors(
        &mut self,
        unit_store: &mut UnitStore,
        unit_id: UnitId,
    ) {
        let mut errors = vec![];
        self.schedule_start(unit_store, unit_id, &mut errors);
        for error in errors {
            eprintln!("init: {error}");
        }
    }

    pub fn schedule_start(
        &mut self,
        unit_store: &mut UnitStore,
        unit_id: UnitId,
        errors: &mut Vec<String>,
    ) {
        let loaded_units = unit_store.load_units(unit_id, errors);

        // Establish every state before queuing any job. This lets a unit see
        // that a strong dependency is pending even when the dependency appears
        // later in the queue (for example, after a mixed weak/strong cycle).
        for loaded_id in &loaded_units {
            if self.states.contains_key(loaded_id) {
                continue;
            }

            let state = if unit_store.is_load_failed(loaded_id) {
                UnitState::Failed
            } else if !unit_store.unit(loaded_id).conditions_met() {
                UnitState::Skipped
            } else {
                UnitState::Pending
            };
            self.states.insert(loaded_id.clone(), state);
        }

        // UnitStore returns dependency-first order. Weak dependencies therefore
        // retain their best-effort startup ordering without blocking on them.
        for loaded_id in loaded_units {
            if self.states.get(&loaded_id) == Some(&UnitState::Pending)
                && self.queued.insert(loaded_id.clone())
            {
                self.pending.push_back(Job {
                    unit: loaded_id,
                    kind: JobKind::Start,
                });
            }
        }
    }

    pub fn step(&mut self, unit_store: &mut UnitStore, init_config: &mut InitConfig) {
        while let Some(job) = self.pending.pop_front() {
            self.queued.remove(&job.unit);

            if self.states.get(&job.unit) != Some(&UnitState::Pending) {
                continue;
            }

            match job.kind {
                JobKind::Start => {
                    let required_dependencies = unit_store.unit(&job.unit).info.requires.clone();

                    let mut waiting_for = None;
                    let mut blocked_by = None;

                    for dependency_id in &required_dependencies {
                        match self.states.get(dependency_id) {
                            Some(UnitState::Ready) => {}
                            Some(UnitState::Pending | UnitState::Starting) => {
                                if self.queued.contains(dependency_id) {
                                    waiting_for = Some(dependency_id.clone());
                                    break;
                                } else {
                                    blocked_by = Some(format!(
                                        "required dependency {} is pending but has no scheduled job",
                                        dependency_id.0
                                    ));
                                    break;
                                }
                            }
                            Some(UnitState::Started) => {
                                blocked_by = Some(format!(
                                    "required dependency {} was started asynchronously without readiness",
                                    dependency_id.0
                                ));
                                break;
                            }
                            Some(UnitState::Failed) => {
                                blocked_by =
                                    Some(format!("required dependency {} failed", dependency_id.0));
                                break;
                            }
                            Some(UnitState::Skipped) => {
                                blocked_by = Some(format!(
                                    "required dependency {} was filtered by its conditions",
                                    dependency_id.0
                                ));
                                break;
                            }
                            None => {
                                blocked_by = Some(if unit_store.is_load_failed(dependency_id) {
                                    format!(
                                        "required dependency {} could not be loaded",
                                        dependency_id.0
                                    )
                                } else {
                                    format!(
                                        "required dependency {} was not scheduled",
                                        dependency_id.0
                                    )
                                });
                                break;
                            }
                        }
                    }

                    if let Some(dependency_id) = waiting_for {
                        if init_config.log_debug {
                            eprintln!(
                                "init: delaying {} until required dependency {} is ready",
                                job.unit.0, dependency_id.0
                            );
                        }
                        self.queued.insert(job.unit.clone());
                        self.pending.push_back(job);
                        continue;
                    }

                    if let Some(reason) = blocked_by {
                        eprintln!("init: not starting {}: {reason}", job.unit.0);
                        self.states.insert(job.unit, UnitState::Failed);
                        continue;
                    }

                    self.states.insert(job.unit.clone(), UnitState::Starting);
                    match run(unit_store.unit(&job.unit), init_config) {
                        Ok(ServiceOutcome::Ready) => {
                            self.states.insert(job.unit, UnitState::Ready);
                        }
                        Ok(ServiceOutcome::Started) => {
                            self.states.insert(job.unit, UnitState::Started);
                        }
                        Ok(ServiceOutcome::Skipped) => {
                            self.states.insert(job.unit, UnitState::Skipped);
                        }
                        Err(err) => {
                            eprintln!("init: failed to start {}: {err}", job.unit.0);
                            self.states.insert(job.unit, UnitState::Failed);
                        }
                    }
                }
            }
        }
    }
}

fn run(unit: &Unit, config: &mut InitConfig) -> io::Result<ServiceOutcome> {
    match &unit.kind {
        UnitKind::LegacyScript { script } => {
            let mut outcome = ServiceOutcome::Ready;
            for command in &script.commands {
                if config.log_debug {
                    eprintln!("init: running: {command:?}");
                }

                match command.run(config)? {
                    ServiceOutcome::Ready => {}
                    ServiceOutcome::Started if outcome != ServiceOutcome::Skipped => {
                        outcome = ServiceOutcome::Started;
                    }
                    ServiceOutcome::Started | ServiceOutcome::Skipped => {
                        outcome = ServiceOutcome::Skipped;
                    }
                }
            }
            Ok(outcome)
        }
        UnitKind::Service { service } => {
            if config.skip_cmd.contains(&service.cmd) {
                eprintln!("Skipping '{} {}'", service.cmd, service.args.join(" "));
                return Ok(ServiceOutcome::Skipped);
            }
            if config.log_debug {
                eprintln!(
                    "Starting {} ({})",
                    unit.info.description.as_ref().unwrap_or(&unit.id.0),
                    service.cmd,
                );
            }
            service.spawn(&config.envs)
        }
        UnitKind::Target {} => {
            if config.log_debug {
                eprintln!(
                    "Reached target {}",
                    unit.info.description.as_ref().unwrap_or(&unit.id.0),
                );
            }
            Ok(ServiceOutcome::Ready)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

    fn temp_config_dir() -> PathBuf {
        let id = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "redox-init-scheduler-tests-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_unit(dir: &Path, name: &str, contents: &str) {
        fs::write(dir.join(name), contents).unwrap();
    }

    fn target(requires: &str, extra: &str) -> String {
        format!(
            "[unit]\ndefault_dependencies = false\n\
             requires = {requires}\n{extra}"
        )
    }

    fn init_config() -> InitConfig {
        InitConfig {
            log_debug: false,
            skip_cmd: Vec::new(),
            envs: Default::default(),
            cwd: "/".into(),
        }
    }

    #[test]
    fn required_target_is_started_before_dependent() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"dep.target\"]", ""));
        write_unit(&dir, "dep.target", &target("[]", ""));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("root.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            scheduler.states.get(&UnitId("dep.target".into())),
            Some(&UnitState::Ready)
        );
        assert_eq!(
            scheduler.states.get(&UnitId("root.target".into())),
            Some(&UnitState::Ready)
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn main_startup_sequence_preserves_scheduler_state_across_switch_root() {
        let dir = temp_config_dir();

        write_unit(
            &dir,
            "00_logd.service",
            "[unit]\ndefault_dependencies = false\n\
             [service]\ncmd = \"/bin/sh\"\nargs = [\"-c\", \"exit 0\"]\ntype = \"oneshot\"\n",
        );
        let marker_path = dir.join("runtime-start-count");
        let marker_command = format!("printf x >> {}", marker_path.display());
        let marker_service = format!(
            "[unit]\ndefault_dependencies = false\n\
             [service]\ncmd = \"/bin/sh\"\nargs = [\"-c\", {:?}]\ntype = \"oneshot\"\n",
            marker_command
        );
        write_unit(&dir, "runtime-marker.service", &marker_service);
        write_unit(
            &dir,
            "00_runtime.target",
            &target(
                "[]",
                "requires_weak = [\"00_logd.service\", \"runtime-marker.service\"]\n",
            ),
        );
        write_unit(&dir, "40_drivers.target", &target("[]", ""));
        write_unit(
            &dir,
            "50_rootfs.service",
            "[unit]\nrequires_weak = [\"40_drivers.target\"]\n\
             [service]\ncmd = \"/bin/sh\"\nargs = [\"-c\", \"exit 0\"]\ntype = \"oneshot\"\n",
        );
        write_unit(
            &dir,
            "90_initfs.target",
            &target("[]", "requires_weak = [\"50_rootfs.service\"]\n"),
        );
        write_unit(&dir, "post-rootfs.target", "[unit]\n");

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();

        // Match main(): start logd before switching stdio to its scheme.
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("00_logd.service".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        // Queue runtime before setting the default weak dependency for later units.
        let runtime_target = UnitId("00_runtime.target".into());
        scheduler.schedule_start(&mut store, runtime_target.clone(), &mut errors);
        store.runtime_target = Some(runtime_target.clone());

        scheduler.schedule_start(&mut store, UnitId("90_initfs.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        // switch_root() changes the search path; this fixture uses the same
        // directory, but the scheduler and loaded runtime state remain intact.
        store.config_dirs = vec![dir.clone()];
        scheduler.schedule_start(&mut store, UnitId("post-rootfs.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert!(
            errors.is_empty(),
            "startup sequence load errors: {errors:?}"
        );
        for name in [
            "00_logd.service",
            "runtime-marker.service",
            "00_runtime.target",
            "40_drivers.target",
            "50_rootfs.service",
            "90_initfs.target",
            "post-rootfs.target",
        ] {
            assert_eq!(
                scheduler.states.get(&UnitId(name.into())),
                Some(&UnitState::Ready),
                "{name} did not become ready"
            );
        }
        assert_eq!(
            fs::read_to_string(&marker_path).unwrap(),
            "x",
            "runtime service must be started exactly once across startup phases"
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn condition_filtered_required_unit_blocks_dependent() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"dep.target\"]", ""));
        write_unit(
            &dir,
            "dep.target",
            &target(
                "[]",
                "condition_architecture = [\"no-such-architecture\"]\n",
            ),
        );

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("root.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert_eq!(
            scheduler.states.get(&UnitId("dep.target".into())),
            Some(&UnitState::Skipped)
        );
        assert_eq!(
            scheduler.states.get(&UnitId("root.target".into())),
            Some(&UnitState::Failed)
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mixed_dependency_cycle_waits_for_the_strong_edge() {
        let dir = temp_config_dir();
        write_unit(
            &dir,
            "root.target",
            &target("[]", "requires_weak = [\"dep.target\"]\n"),
        );
        write_unit(&dir, "dep.target", &target("[\"root.target\"]", ""));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("root.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            scheduler.states.get(&UnitId("root.target".into())),
            Some(&UnitState::Ready)
        );
        assert_eq!(
            scheduler.states.get(&UnitId("dep.target".into())),
            Some(&UnitState::Ready)
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_oneshot_exit_blocks_strong_dependent() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"broken.service\"]", ""));
        write_unit(
            &dir,
            "broken.service",
            "[unit]\ndefault_dependencies = false\n\
             [service]\ncmd = \"/bin/sh\"\nargs = [\"-c\", \"exit 23\"]\ntype = \"oneshot\"\n",
        );

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("root.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert_eq!(
            scheduler.states.get(&UnitId("broken.service".into())),
            Some(&UnitState::Failed)
        );
        assert_eq!(
            scheduler.states.get(&UnitId("root.target".into())),
            Some(&UnitState::Failed)
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn service_start_failure_blocks_strong_dependent() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"broken.service\"]", ""));
        write_unit(
            &dir,
            "broken.service",
            "[unit]\ndefault_dependencies = false\n\
             [service]\ncmd = \"/definitely/missing/redox-init-test-service\"\ntype = \"notify\"\n",
        );

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut scheduler = Scheduler::new();
        let mut errors = Vec::new();
        scheduler.schedule_start(&mut store, UnitId("root.target".into()), &mut errors);
        scheduler.step(&mut store, &mut init_config());

        assert_eq!(
            scheduler.states.get(&UnitId("broken.service".into())),
            Some(&UnitState::Failed)
        );
        assert_eq!(
            scheduler.states.get(&UnitId("root.target".into())),
            Some(&UnitState::Failed)
        );

        fs::remove_dir_all(dir).unwrap();
    }
}
