use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::Deserialize;

use crate::script::Script;
use crate::service::{Service, ServiceType};

pub struct UnitStore {
    pub config_dirs: Vec<PathBuf>,
    units: BTreeMap<UnitId, Unit>,
    runtime_target: Option<UnitId>,
    load_failures: BTreeSet<UnitId>,
}

impl UnitStore {
    pub fn new() -> Self {
        UnitStore {
            config_dirs: vec![],
            units: BTreeMap::new(),
            runtime_target: None,
            load_failures: BTreeSet::new(),
        }
    }

    pub fn set_runtime_target(&mut self, unit_id: UnitId) {
        assert!(self.runtime_target.is_none());
        assert!(self.units.contains_key(&unit_id));
        self.runtime_target = Some(unit_id);
    }

    fn load_single_unit(&mut self, unit_id: UnitId, errors: &mut Vec<String>) -> Option<UnitId> {
        let (filename, instance) = if let Some((base_service, rest)) = unit_id.0.split_once('@') {
            let Some((instance, ext)) = rest.rsplit_once('.') else {
                errors.push(format!("script {} can't be instanced", unit_id.0));
                return None;
            };
            (format!("{base_service}@.{ext}"), Some(instance))
        } else {
            (unit_id.0.clone(), None)
        };

        let Some(path) = self
            .config_dirs
            .iter()
            .rev()
            .map(|dir| dir.join(&filename))
            .find(|path| path.exists())
        else {
            errors.push(format!("unit {} not found", unit_id.0));
            return None;
        };

        let mut unit = match Unit::from_file(unit_id.clone(), &path, instance, errors) {
            Ok(unit) => unit,
            Err(err) => {
                errors.push(format!("{}: {err}", path.display()));
                return None;
            }
        };

        if unit.info.default_dependencies {
            if let Some(runtime_target) = self.runtime_target.clone() {
                unit.info.requires_weak.push(runtime_target);
            } else {
                errors.push(format!(
                    "{}: dependency of the runtime target must have default dependencies disabled",
                    path.display(),
                ));
            }
        }

        self.units.insert(unit_id.clone(), unit);

        Some(unit_id)
    }

    /// Loads a unit and its dependency closure in dependency-first order.
    ///
    /// Strong dependency failures are retained so the scheduler can fail closed.
    /// Weak dependencies are still loaded best-effort and never make their owner
    /// fail merely because they are missing or part of a weak cycle.
    pub fn load_units(&mut self, root_unit: UnitId, errors: &mut Vec<String>) -> Vec<UnitId> {
        let mut visited = BTreeSet::new();
        let mut visiting = Vec::new();
        let mut ordered_units = Vec::new();

        self.load_unit_recursive(
            root_unit,
            false,
            &mut visited,
            &mut visiting,
            &mut ordered_units,
            errors,
        );

        ordered_units
    }

    fn load_unit_recursive(
        &mut self,
        unit_id: UnitId,
        via_strong_dependency: bool,
        visited: &mut BTreeSet<UnitId>,
        visiting: &mut Vec<(UnitId, bool)>,
        ordered_units: &mut Vec<UnitId>,
        errors: &mut Vec<String>,
    ) -> bool {
        // A cycle is fatal only when every edge in the cycle is strong.
        // Mixed/weak cycles remain best-effort; the scheduler still enforces
        // readiness for any strong edge when the units are actually started.
        if let Some(cycle_start) = visiting.iter().position(|(id, _)| id == &unit_id) {
            let strong_cycle = via_strong_dependency
                && visiting[cycle_start + 1..]
                    .iter()
                    .all(|(_, strong)| *strong);

            if strong_cycle {
                let mut cycle = Vec::new();
                for (cycle_id, _) in &visiting[cycle_start..] {
                    self.load_failures.insert(cycle_id.clone());
                    cycle.push(cycle_id.0.clone());
                }
                self.load_failures.insert(unit_id.clone());
                cycle.push(unit_id.0.clone());
                errors.push(format!("strong dependency cycle: {}", cycle.join(" -> ")));
                return false;
            }

            return true;
        }

        if visited.contains(&unit_id) {
            return !self.load_failures.contains(&unit_id);
        }

        if !self.units.contains_key(&unit_id)
            && self.load_single_unit(unit_id.clone(), errors).is_none()
        {
            visited.insert(unit_id.clone());
            self.load_failures.insert(unit_id);
            return false;
        }

        visited.insert(unit_id.clone());
        visiting.push((unit_id.clone(), via_strong_dependency));

        let (requires, requires_weak) = {
            let unit = self.unit(&unit_id);
            (unit.info.requires.clone(), unit.info.requires_weak.clone())
        };

        let mut strong_dependencies_ready = true;

        for dependency_id in requires {
            let dependency_ready = self.load_unit_recursive(
                dependency_id.clone(),
                true,
                visited,
                visiting,
                ordered_units,
                errors,
            );

            let dependency_supports_readiness = self
                .units
                .get(&dependency_id)
                .is_some_and(Unit::supports_strong_readiness);

            if !dependency_ready || !dependency_supports_readiness {
                if !dependency_supports_readiness && self.units.contains_key(&dependency_id) {
                    errors.push(format!(
                        "{}: required dependency {} does not provide synchronous readiness; \
                         OneshotAsync cannot be used by requires",
                        unit_id.0, dependency_id.0
                    ));
                }
                strong_dependencies_ready = false;
            }
        }

        for dependency_id in requires_weak.into_iter().rev() {
            let _ = self.load_unit_recursive(
                dependency_id,
                false,
                visited,
                visiting,
                ordered_units,
                errors,
            );
        }

        visiting.pop();

        if !strong_dependencies_ready {
            self.load_failures.insert(unit_id.clone());
        }

        // Post-order ensures dependencies are queued before their dependents.
        ordered_units.push(unit_id.clone());
        !self.load_failures.contains(&unit_id)
    }

    pub fn unit(&self, unit: &UnitId) -> &Unit {
        self.units.get(unit).unwrap()
    }

    pub fn is_load_failed(&self, unit: &UnitId) -> bool {
        self.load_failures.contains(unit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(transparent)]
pub struct UnitId(pub String);

pub struct Unit {
    pub id: UnitId,

    pub info: UnitInfo,
    pub kind: UnitKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitInfo {
    pub description: Option<String>,
    #[serde(default = "true_bool")]
    pub default_dependencies: bool,
    #[serde(default)]
    pub requires: Vec<UnitId>,
    #[serde(default)]
    pub requires_weak: Vec<UnitId>,
    pub condition_architecture: Option<Vec<String>>,
    // FIXME replace this with hwd reading from the devicetree
    pub condition_board: Option<Vec<String>>,
}

fn true_bool() -> bool {
    true
}

pub enum UnitKind {
    LegacyScript { script: Script },
    Service { service: Service },
    Target {},
}

impl Unit {
    /// Whether this unit can be used as a strong readiness dependency.
    pub fn supports_strong_readiness(&self) -> bool {
        match &self.kind {
            UnitKind::LegacyScript { script } => script.supports_strong_readiness(),
            UnitKind::Service { service } => !matches!(&service.type_, ServiceType::OneshotAsync),
            UnitKind::Target {} => true,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SerializedService {
    unit: UnitInfo,
    service: Service,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SerializedTarget {
    unit: UnitInfo,
}

fn instance_toml(value: toml::Value, instance: &str) -> toml::Value {
    match value {
        toml::Value::Integer(_)
        | toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_) => value,
        toml::Value::String(s) => toml::Value::String(s.replace("$INSTANCE", instance)),
        toml::Value::Array(values) => toml::Value::Array(
            values
                .into_iter()
                .map(|value| instance_toml(value, instance))
                .collect(),
        ),
        toml::Value::Table(map) => toml::Value::Table(
            map.into_iter()
                .map(|(key, value)| (key, instance_toml(value, instance)))
                .collect(),
        ),
    }
}

impl Unit {
    pub fn from_file(
        id: UnitId,
        config_path: &Path,
        instance: Option<&str>,
        errors: &mut Vec<String>,
    ) -> io::Result<Self> {
        let config = fs::read_to_string(config_path)?;

        let Some(ext) = config_path.extension().map(|ext| ext.to_str().unwrap()) else {
            let errors_before_parse = errors.len();
            let script = Script::from_str(&config, errors)?;
            if errors.len() > errors_before_parse {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "invalid legacy script: {}",
                        errors[errors_before_parse..].join("; ")
                    ),
                ));
            }

            return Ok(Unit {
                id,
                info: UnitInfo {
                    description: None,
                    default_dependencies: true,
                    requires: script.requires.clone(),
                    requires_weak: script.requires_weak.clone(),
                    condition_architecture: None,
                    condition_board: None,
                },
                kind: UnitKind::LegacyScript { script },
            });
        };

        let toml_value: toml::Value = toml::from_str(&config)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let toml_value = if let Some(instance) = instance {
            instance_toml(toml_value, instance)
        } else {
            toml_value
        };

        let (info, kind) = match ext {
            "service" => {
                let service: SerializedService = toml_value
                    .try_into()
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                (
                    service.unit,
                    UnitKind::Service {
                        service: service.service,
                    },
                )
            }
            "target" => {
                let target: SerializedTarget = toml_value
                    .try_into()
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                (target.unit, UnitKind::Target {})
            }
            _ => return Err(io::Error::other("invalid file extension")),
        };

        Ok(Unit { id, info, kind })
    }

    pub fn conditions_met(&self) -> bool {
        if let Some(condition_architecture) = &self.info.condition_architecture
            && !condition_architecture
                .iter()
                .any(|arch| arch == std::env::consts::ARCH)
        {
            return false;
        }

        if let Some(condition_board) = &self.info.condition_board
            && !condition_board
                .iter()
                .any(|board| Some(&**board) == option_env!("BOARD"))
        {
            return false;
        }

        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

    fn temp_config_dir() -> PathBuf {
        let id = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("redox-init-unit-tests-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_unit(dir: &Path, name: &str, contents: &str) {
        fs::write(dir.join(name), contents).unwrap();
    }

    fn target(requires: &str, requires_weak: &str) -> String {
        format!(
            "[unit]\ndefault_dependencies = false\nrequires = {requires}\n\
             requires_weak = {requires_weak}\n"
        )
    }

    #[test]
    fn strong_dependencies_are_loaded_before_their_owner() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"dep.target\"]", "[]"));
        write_unit(&dir, "dep.target", &target("[]", "[]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        let loaded = store.load_units(UnitId("root.target".into()), &mut errors);

        assert_eq!(
            loaded,
            vec![UnitId("dep.target".into()), UnitId("root.target".into())]
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!store.is_load_failed(&UnitId("root.target".into())));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn weak_dependencies_keep_the_legacy_reverse_declaration_order() {
        let dir = temp_config_dir();
        write_unit(
            &dir,
            "root.target",
            &target("[]", "[\"first.target\", \"second.target\"]"),
        );
        write_unit(&dir, "first.target", &target("[]", "[]"));
        write_unit(&dir, "second.target", &target("[]", "[]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        let loaded = store.load_units(UnitId("root.target".into()), &mut errors);

        assert_eq!(
            loaded,
            vec![
                UnitId("second.target".into()),
                UnitId("first.target".into()),
                UnitId("root.target".into())
            ]
        );
        assert!(errors.is_empty(), "{errors:?}");

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_strong_dependency_fails_closed() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"missing.target\"]", "[]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(store.is_load_failed(&UnitId("root.target".into())));
        assert!(errors.iter().any(|error| error.contains("missing.target")));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn malformed_legacy_strong_dependency_fails_closed() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target(r#"["broken"]"#, "[]"));
        write_unit(&dir, "broken", "nowait\n");

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(store.is_load_failed(&UnitId("root.target".into())));
        assert!(
            errors
                .iter()
                .any(|error| error.contains("no command given")),
            "expected legacy script parse error, got {errors:?}"
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn strong_dependency_cycles_fail_closed() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"dep.target\"]", "[]"));
        write_unit(&dir, "dep.target", &target("[\"root.target\"]", "[]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(store.is_load_failed(&UnitId("root.target".into())));
        assert!(store.is_load_failed(&UnitId("dep.target".into())));
        assert!(
            errors
                .iter()
                .any(|error| error.contains("strong dependency cycle"))
        );

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_weak_dependency_does_not_fail_its_owner() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[]", "[\"optional.target\"]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(!store.is_load_failed(&UnitId("root.target".into())));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mixed_weak_and_strong_cycle_is_not_a_strong_cycle() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[]", "[\"dep.target\"]"));
        write_unit(&dir, "dep.target", &target("[\"root.target\"]", "[]"));

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(!store.is_load_failed(&UnitId("root.target".into())));
        assert!(!store.is_load_failed(&UnitId("dep.target".into())));
        assert!(errors.is_empty(), "{errors:?}");

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn production_initfs_dependency_graph_loads_through_rootfs() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("Init crate must live directly under the repository root");

        let mut store = UnitStore::new();
        store
            .config_dirs
            .push(repository_root.join("init.initfs.d"));

        // Mirror main(): logd is loaded first so its Scheme can become stdio.
        let logd = UnitId("00_logd.service".into());
        let mut errors = Vec::new();
        let logd_units = store.load_units(logd.clone(), &mut errors);
        assert!(errors.is_empty(), "logd load errors: {errors:?}");
        assert!(logd_units.contains(&logd));

        // Then Init loads the runtime target and makes it the default weak
        // dependency for the remaining initfs units.
        let runtime_target = UnitId("00_runtime.target".into());
        let runtime_units = store.load_units(runtime_target.clone(), &mut errors);

        assert!(errors.is_empty(), "runtime target load errors: {errors:?}");
        assert!(runtime_units.contains(&runtime_target));
        assert!(runtime_units.contains(&logd));
        assert!(!store.is_load_failed(&runtime_target));

        store.runtime_target = Some(runtime_target.clone());

        let initfs_target = UnitId("90_initfs.target".into());
        let initfs_units = store.load_units(initfs_target.clone(), &mut errors);

        assert!(errors.is_empty(), "initfs target load errors: {errors:?}");
        assert!(initfs_units.contains(&UnitId("40_drivers.target".into())));
        assert!(initfs_units.contains(&UnitId("40_sunxi-mmc.target".into())));
        assert!(initfs_units.contains(&UnitId("40_sunxi-mmcd.service".into())));
        assert!(initfs_units.contains(&UnitId("50_rootfs.service".into())));
        assert!(initfs_units.contains(&runtime_target));
        assert!(initfs_units.contains(&initfs_target));
        assert!(!store.is_load_failed(&initfs_target));

        // Check the actual dependency-first order, not merely graph membership.
        let position = |name: &str| {
            initfs_units
                .iter()
                .position(|unit| unit.0 == name)
                .unwrap_or_else(|| panic!("{} missing from initfs graph: {initfs_units:?}", name))
        };
        assert!(position("00_runtime.target") < position("40_drivers.target"));
        assert!(position("40_drivers.target") < position("50_rootfs.service"));
        assert!(position("50_rootfs.service") < position("90_initfs.target"));
    }

    #[test]
    fn h3_sunxi_mmc_startup_requires_the_daemon_readiness_notification() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("Init crate must live directly under the repository root");
        let initfs_dir = repository_root.join("init.initfs.d");
        let mut errors = Vec::new();

        let service = Unit::from_file(
            UnitId("40_sunxi-mmcd.service".into()),
            &initfs_dir.join("40_sunxi-mmcd.service"),
            None,
            &mut errors,
        )
        .expect("sunxi-mmcd service must parse");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            service
                .info
                .condition_architecture
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == "arm"))
        );
        assert!(
            service
                .info
                .condition_board
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == "orangepi-pc")
                    && values.iter().any(|value| value == "orangepi-one"))
        );
        match service.kind {
            UnitKind::Service { service } => {
                assert_eq!(service.cmd, "sunxi-mmcd");
                assert!(matches!(service.type_, ServiceType::Notify));
            }
            _ => panic!("sunxi-mmcd must be a service"),
        }

        let storage_target = Unit::from_file(
            UnitId("40_sunxi-mmc.target".into()),
            &initfs_dir.join("40_sunxi-mmc.target"),
            None,
            &mut errors,
        )
        .expect("H3 storage target must parse");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            storage_target
                .info
                .requires
                .iter()
                .any(|dependency| dependency.0 == "40_sunxi-mmcd.service")
        );
        assert!(
            storage_target
                .info
                .condition_architecture
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == "arm"))
        );
        assert!(
            storage_target
                .info
                .condition_board
                .as_ref()
                .is_some_and(|values| values.iter().any(|value| value == "orangepi-pc")
                    && values.iter().any(|value| value == "orangepi-one"))
        );
    }

    #[test]
    fn production_rootfs_init_units_resolve_their_dependency_closures() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("Init crate must live directly under the repository root");

        let mut store = UnitStore::new();
        store
            .config_dirs
            .push(repository_root.join("init.initfs.d"));

        // Keep the units that main() loaded before switch_root, then point new
        // lookups at the post-rootfs init.d directory, just like switch_root().
        let runtime_target = UnitId("00_runtime.target".into());
        let mut errors = Vec::new();
        store.load_units(runtime_target.clone(), &mut errors);
        assert!(errors.is_empty(), "runtime target load errors: {errors:?}");
        store.runtime_target = Some(runtime_target);
        store.config_dirs = vec![repository_root.join("init.d")];

        let init_dir = repository_root.join("init.d");
        let mut checked_roots = 0;

        for entry in fs::read_dir(&init_dir)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", init_dir.display()))
        {
            let entry = entry.expect("failed to read init.d entry");
            let path = entry.path();
            if !path.is_file() {
                continue;
            }

            let filename = entry
                .file_name()
                .into_string()
                .expect("unit filenames must be valid UTF-8");

            // main() leaves template definitions dormant until an instance is
            // explicitly requested by another unit.
            if filename.contains('@') {
                continue;
            }

            let mut errors = Vec::new();
            let loaded = store.load_units(UnitId(filename.clone()), &mut errors);
            assert!(
                !loaded.is_empty(),
                "post-rootfs unit {filename} did not load"
            );
            assert!(
                errors.is_empty(),
                "post-rootfs unit {filename} dependency errors: {errors:?}"
            );
            checked_roots += 1;
        }

        assert!(checked_roots > 0, "no post-rootfs Init units were checked");
    }

    #[test]
    fn production_init_unit_files_parse_with_the_current_schema() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("Init crate must live directly under the repository root");

        let mut parsed_units = 0;

        for directory in ["init.initfs.d", "init.d"] {
            let directory_path = repository_root.join(directory);
            for entry in fs::read_dir(&directory_path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", directory_path.display()))
            {
                let entry = entry.expect("failed to read unit directory entry");
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }

                let filename = entry
                    .file_name()
                    .into_string()
                    .expect("unit filenames must be valid UTF-8");
                let instance = filename.contains("@.").then_some("2");
                let unit_id = if instance.is_some() {
                    UnitId(filename.replace("@.", "@2."))
                } else {
                    UnitId(filename)
                };

                let mut errors = Vec::new();
                let unit = Unit::from_file(unit_id.clone(), &path, instance, &mut errors)
                    .unwrap_or_else(|err| {
                        panic!(
                            "failed to parse {} ({}): {err}; {errors:?}",
                            path.display(),
                            unit_id.0
                        )
                    });

                assert!(
                    errors.is_empty(),
                    "legacy unit {} produced parse errors: {errors:?}",
                    unit.id.0
                );
                parsed_units += 1;
            }
        }

        assert!(parsed_units > 0, "no production Init units were parsed");
    }

    #[test]
    fn oneshot_async_cannot_be_a_strong_dependency() {
        let dir = temp_config_dir();
        write_unit(&dir, "root.target", &target("[\"async.service\"]", "[]"));
        write_unit(
            &dir,
            "async.service",
            "[unit]\ndefault_dependencies = false\n\
             [service]\ncmd = \"async-worker\"\ntype = \"oneshot_async\"\n",
        );

        let mut store = UnitStore::new();
        store.config_dirs.push(dir.clone());
        let mut errors = Vec::new();
        store.load_units(UnitId("root.target".into()), &mut errors);

        assert!(store.is_load_failed(&UnitId("root.target".into())));
        assert!(errors.iter().any(|error| error.contains("OneshotAsync")));

        fs::remove_dir_all(dir).unwrap();
    }
}
