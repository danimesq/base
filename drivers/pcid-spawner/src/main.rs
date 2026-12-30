use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use pcid_interface::config::Config;
use pcid_interface::PciFunctionHandle;

fn is_qemu_virtio_blk_device(class: u8, subclass: u8, vendor: u16, device: u16) -> bool {
    class == 0x01
        && subclass == 0x00
        && vendor == 0x1AF4
        && matches!(device, 0x1001 | 0x1042)
}

fn is_virtio_blk_scheme_name(name: &str) -> bool {
    name.starts_with("disk.pci") && name.ends_with("_virtio_blk")
}

/// Wait for the scheme published by the QEMU PCI VirtIO block driver.
/// Matching the concrete scheme name avoids accepting an unrelated disk
/// (for example a bootloader-provided RAM/virtio-mmio disk) as readiness.
fn wait_for_virtio_blk_scheme(timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let found = fs::read_dir("/scheme")
            .context("failed to enumerate schemes while waiting for PCI VirtIO storage")?
            .filter_map(std::result::Result::ok)
            .any(|entry| is_virtio_blk_scheme_name(&entry.file_name().to_string_lossy()));

        if found {
            log::info!("pcid-spawner: PCI VirtIO block scheme registered and ready");
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out waiting for the PCI VirtIO block scheme"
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
    let mut storage_driver_ready = false;
    let mut storage_driver_error = None;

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
        let is_storage_device = is_qemu_virtio_blk_device(
            full_device_id.class,
            full_device_id.subclass,
            full_device_id.vendor_id,
            full_device_id.device_id,
        );
        if is_storage_device {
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

        match daemon::Daemon::spawn_with_timeout(command, Duration::from_secs(30)) {
            Ok(()) => {
                if is_storage_device {
                    storage_driver_ready = true;
                }
            }
            Err(err) => {
                log::error!(
                    "pcid-spawner: driver for {} failed its readiness handshake: {err}",
                    device_path.display()
                );
                if is_storage_device {
                    storage_driver_error = Some(err.to_string());
                }
            }
        }
        libredox::call::close(channel_fd as usize).unwrap();
    }

    if wait_for_storage {
        if !storage_driver_spawned {
            return Err(anyhow!(
                "--wait-for-storage was requested but no PCI mass-storage driver matched"
            ));
        }
        if !storage_driver_ready {
            let detail = storage_driver_error
                .as_deref()
                .unwrap_or("no matching PCI VirtIO block driver announced readiness");
            return Err(anyhow!(
                "PCI VirtIO block driver failed its readiness handshake: {detail}"
            ));
        }
        wait_for_virtio_blk_scheme(Duration::from_secs(60))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_qemu_virtio_pci_block_devices() {
        assert!(is_qemu_virtio_blk_device(0x01, 0x00, 0x1AF4, 0x1001));
        assert!(is_qemu_virtio_blk_device(0x01, 0x00, 0x1AF4, 0x1042));
        assert!(!is_qemu_virtio_blk_device(0x03, 0x00, 0x1AF4, 0x1042));
        assert!(!is_qemu_virtio_blk_device(0x01, 0x06, 0x1AF4, 0x1042));
        assert!(!is_qemu_virtio_blk_device(0x01, 0x00, 0x1234, 0x1042));
        assert!(!is_qemu_virtio_blk_device(0x01, 0x00, 0x1AF4, 0x9999));
    }

    #[test]
    fn recognizes_only_the_pci_virtio_block_scheme() {
        assert!(is_virtio_blk_scheme_name("disk.pci0000:00:04.0_virtio_blk"));
        assert!(!is_virtio_blk_scheme_name("disk.mmc"));
        assert!(!is_virtio_blk_scheme_name("disk.pci0_ahci"));
        assert!(!is_virtio_blk_scheme_name("gpu"));
        assert!(!is_virtio_blk_scheme_name("input"));
    }
}
