use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use pcid_interface::config::Config;
use pcid_interface::PciFunctionHandle;

fn is_pci_mass_storage(class: u8, subclass: u8) -> bool {
    class == 0x01 && subclass == 0x00
}

fn is_disk_scheme_name(name: &str) -> bool {
    name.starts_with("disk.")
}

/// Wait for at least one registered block scheme after launching a matched
/// PCI storage daemon. The normal spawner remains asynchronous; this opt-in
/// mode gives Init a real readiness boundary before mounting the rootfs.
fn wait_for_disk_scheme(timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let found = fs::read_dir("/scheme")
            .context("failed to enumerate schemes while waiting for PCI storage")?
            .filter_map(std::result::Result::ok)
            .any(|entry| is_disk_scheme_name(&entry.file_name().to_string_lossy()));

        if found {
            log::info!("pcid-spawner: block scheme registered and ready");
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out waiting for a registered disk.* scheme from the PCI storage driver"
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn main() -> Result<()> {
    let mut args = pico_args::Arguments::from_env();
    let initfs = args.contains("--initfs");
    let wait_for_storage = args.contains("--wait-for-storage");
    let mut storage_driver_spawned = false;

    common::setup_logging(
        "bus",
        "pci",
        "pci-spawner.log",
        common::output_level(),
        common::file_level(),
    );

    let mut config_data = String::new();
    for path in if initfs {
        config::config_for_initfs("pcid")?
    } else {
        config::config("pcid")?
    } {
        if let Ok(tmp) = fs::read_to_string(path) {
            config_data.push_str(&tmp);
        }
    }

    let config: Config = toml::from_str(&config_data)?;

    for entry in fs::read_dir("/scheme/pci")? {
        let entry = entry.context("failed to get entry")?;
        let device_path = entry.path();
        log::trace!("ENTRY: {}", device_path.to_string_lossy());

        let mut handle = match PciFunctionHandle::connect_by_path(&device_path) {
            Ok(handle) => handle,
            Err(err) if err.raw_os_error() == Some(syscall::ENOLCK) => {
                log::debug!(
                    "pcid-spawner: {} already in use: {err}",
                    device_path.display(),
                );
                continue;
            }
            Err(err) => {
                log::error!(
                    "pcid-spawner: failed to open channel for {}: {err}",
                    device_path.display(),
                );
                continue;
            }
        };

        let full_device_id = handle.config().func.full_device_id;

        log::debug!(
            "pcid-spawner enumerated: PCI {} {}",
            handle.config().func.addr,
            full_device_id.display()
        );

        let Some(driver) = config
            .drivers
            .iter()
            .find(|driver| driver.match_function(&full_device_id))
        else {
            log::debug!("no driver for {}, continuing", handle.config().func.addr);
            continue;
        };

        // QEMU's ARMv7 acceptance guest uses a PCI VirtIO block device
        // (class 01:00). Its scheme must be registered before redoxfs scans
        // /scheme for the bootloader-provided filesystem UUID.
        if is_pci_mass_storage(full_device_id.class, full_device_id.subclass) {
            storage_driver_spawned = true;
        }

        let mut args = driver.command.iter();

        let program = args
            .next()
            .ok_or_else(|| anyhow!("driver configuration entry did not have any command!"))?;
        let program = if program.starts_with('/') {
            program.to_owned()
        } else {
            "/usr/lib/drivers/".to_owned() + program
        };

        let mut command = Command::new(program);
        command.args(args);

        log::info!("pcid-spawner: spawn {:?}", command);

        handle.enable_device();

        let channel_fd = handle.into_inner_fd();
        command.env("PCID_CLIENT_CHANNEL", channel_fd.to_string());

        #[allow(deprecated, reason = "we can't yet move this to init")]
        daemon::Daemon::spawn(command);
        libredox::call::close(channel_fd as usize).unwrap();
    }

    if wait_for_storage {
        if !storage_driver_spawned {
            return Err(anyhow!(
                "--wait-for-storage was requested but no PCI mass-storage driver matched"
            ));
        }
        wait_for_disk_scheme(Duration::from_secs(60))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_virtio_pci_block_class_only() {
        assert!(is_pci_mass_storage(0x01, 0x00));
        assert!(!is_pci_mass_storage(0x03, 0x00));
        assert!(!is_pci_mass_storage(0x01, 0x06));
    }

    #[test]
    fn recognizes_registered_disk_schemes() {
        assert!(is_disk_scheme_name("disk.pci0"));
        assert!(is_disk_scheme_name("disk.pci0000:00:04.0"));
        assert!(!is_disk_scheme_name("gpu"));
        assert!(!is_disk_scheme_name("input"));
        assert!(!is_disk_scheme_name("disk"));
    }
}
