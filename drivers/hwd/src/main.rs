use std::process;
use std::time::Duration;

mod backend;
use self::backend::{AcpiBackend, Backend, DeviceTreeBackend, LegacyBackend};

fn daemon(daemon: daemon::Daemon) -> ! {
    common::setup_logging(
        "misc",
        "hwd",
        "hwd",
        common::output_level(),
        common::file_level(),
    );

    // Prefer DTB if available (matches kernel preference)
    let mut backend: Box<dyn Backend> = match DeviceTreeBackend::new() {
        Ok(ok) => {
            log::info!("using devicetree backend");
            Box::new(ok)
        }
        Err(err)
            if err
                .downcast_ref::<std::io::Error>()
                .map(|io_error| io_error.kind() == std::io::ErrorKind::NotFound)
                .unwrap_or(false) =>
        {
            log::debug!("runtime DTB is unavailable: {}", err);
            match AcpiBackend::new() {
                Ok(ok) => {
                    log::info!("using ACPI backend");
                    Box::new(ok)
                }
                Err(err)
                    if err
                        .downcast_ref::<std::io::Error>()
                        .map(|io_error| io_error.kind() == std::io::ErrorKind::NotFound)
                        .unwrap_or(false) =>
                {
                    log::debug!("ACPI scheme is unavailable: {}", err);
                    log::info!("using legacy backend");
                    Box::new(LegacyBackend)
                }
                Err(err) => {
                    // If an ACPI scheme is present but fails to initialize (including
                    // an acpid readiness timeout), do not claim HWD is ready via legacy.
                    log::error!("ACPI backend is present but unusable: {}", err);
                    process::exit(1);
                }
            }
        }
        Err(err) => {
            // A present but malformed/unreadable runtime DTB must not silently
            // fall back to a legacy inventory and hide a broken boot handoff.
            log::error!("runtime DTB is present but unusable: {}", err);
            process::exit(1);
        }
    };

    //TODO: launch pcid based on backend information?
    // Must launch after acpid but before probe calls /scheme/acpi/symbols
    if let Err(err) =
        daemon::Daemon::spawn_with_timeout(process::Command::new("pcid"), Duration::from_secs(30))
    {
        log::error!("failed to start PCI daemon: {err}");
        process::exit(1);
    }

    // Publish readiness only after the selected hardware backend has
    // completed its discovery pass. Init must not observe HWD as ready while
    // runtime-DTB parsing and resource resolution are still in progress.
    match backend.probe() {
        Ok(()) => {
            daemon.ready();
            process::exit(0);
        }
        Err(err) => {
            log::error!("failed to probe with error {}", err);
            process::exit(1);
        }
    }
}

fn main() {
    daemon::Daemon::new(daemon);
}
