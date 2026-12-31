use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::process::Command;
use std::time::Duration;

use amlserde::{AmlSerde, AmlSerdeValue};
use libredox::Fd;
use syscall::flag::{AcpiVerb, CallFlags};

use super::Backend;

/// Returned only when the kernel ACPI scheme itself is absent.
#[derive(Debug)]
pub struct AcpiSchemeUnavailable(io::Error);

impl fmt::Display for AcpiSchemeUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "ACPI scheme /scheme/kernel.acpi is unavailable: {}",
            self.0
        )
    }
}

impl Error for AcpiSchemeUnavailable {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

/// Preserve the distinction between an absent ACPI scheme and later I/O errors.
///
/// In particular, Command::spawn also returns NotFound when the acpid
/// executable is missing. That must never be interpreted as an absent scheme.
fn classify_acpi_scheme_metadata_error(error: io::Error) -> Box<dyn Error> {
    if error.kind() == io::ErrorKind::NotFound {
        Box::new(AcpiSchemeUnavailable(error))
    } else {
        Box::new(error)
    }
}

fn ensure_acpi_scheme_available() -> Result<(), Box<dyn Error>> {
    fs::metadata("/scheme/kernel.acpi")
        .map(|_| ())
        .map_err(classify_acpi_scheme_metadata_error)
}

pub struct AcpiBackend {
    rxsdt: Vec<u8>,
}

impl Backend for AcpiBackend {
    fn new() -> Result<Self, Box<dyn Error>> {
        // Only absence of this exact scheme is eligible for the legacy fallback.
        // Errors opening it, reading tables, or starting acpid remain fatal.
        ensure_acpi_scheme_available()?;
        let kernel_handle = Fd::open("/scheme/kernel.acpi", libredox::flag::O_CLOEXEC, 0)?;
        let len =
            kernel_handle.call_ro(&mut [], CallFlags::empty(), &[AcpiVerb::ReadRxsdt as u64])?;
        let mut rxsdt = vec![0_u8; len];
        kernel_handle.call_ro(
            &mut rxsdt,
            CallFlags::empty(),
            &[AcpiVerb::ReadRxsdt as u64],
        )?;

        // Spawn acpid

        // TODO: rather than put it in the namespace, have init pass the acpi handle to hwd, and
        // then pass it to acpid?

        daemon::Daemon::spawn_with_timeout(Command::new("acpid"), Duration::from_secs(30))?;

        Ok(Self { rxsdt })
    }

    fn probe(&mut self) -> Result<(), Box<dyn Error>> {
        // Read symbols from acpi scheme
        let entries = fs::read_dir("/scheme/acpi/symbols")?;
        // TODO: Reimplement with getdents?
        let symbols_fd = libredox::Fd::open(
            "/scheme/acpi/symbols",
            libredox::flag::O_DIRECTORY | libredox::flag::O_RDONLY,
            0,
        )?;
        for entry_res in entries {
            let entry = entry_res?;
            if let Some(file_name) = entry.file_name().to_str() {
                if file_name.ends_with("_CID") || file_name.ends_with("_HID") {
                    let symbol_fd = symbols_fd.openat(file_name, libredox::flag::O_RDONLY, 0)?;
                    let stat = symbol_fd.stat()?;
                    let mut buf: Vec<u8> = vec![0u8; stat.st_size as usize];
                    let count = symbol_fd.read(&mut buf)?;
                    buf.truncate(count);
                    let ron = String::from_utf8(buf)?;
                    let AmlSerde { name, value } = ron::from_str(&ron)?;
                    let id = match value {
                        AmlSerdeValue::Integer(integer) => {
                            let vendor = integer & 0xFFFF;
                            let device = (integer >> 16) & 0xFFFF;
                            let vendor_rev = ((vendor & 0xFF) << 8) | vendor >> 8;
                            let vendor_1 = (((vendor_rev >> 10) & 0x1f) as u8 + 64) as char;
                            let vendor_2 = (((vendor_rev >> 5) & 0x1f) as u8 + 64) as char;
                            let vendor_3 = (((vendor_rev >> 0) & 0x1f) as u8 + 64) as char;
                            //TODO: simplify this nibble swap
                            let device_1 = (device >> 4) & 0xF;
                            let device_2 = (device >> 0) & 0xF;
                            let device_3 = (device >> 12) & 0xF;
                            let device_4 = (device >> 8) & 0xF;
                            format!(
                                "{}{}{}{:01X}{:01X}{:01X}{:01X}",
                                vendor_1,
                                vendor_2,
                                vendor_3,
                                device_1,
                                device_2,
                                device_3,
                                device_4
                            )
                        }
                        AmlSerdeValue::String(string) => string,
                        _ => {
                            log::warn!("{}: unsupported value {:x?}", name, value);
                            continue;
                        }
                    };
                    let what = match id.as_str() {
                        // https://uefi.org/specs/ACPI/6.5/05_ACPI_Software_Programming_Model.html
                        "ACPI0003" => "Power source",
                        "ACPI0006" => "GPE block",
                        "ACPI0007" => "Processor",
                        "ACPI0010" => "Processor control",
                        // https://uefi.org/sites/default/files/resources/devids%20%285%29.txt
                        "PNP0000" => "AT interrupt controller",
                        "PNP0100" => "AT timer",
                        "PNP0103" => "HPET",
                        "PNP0200" => "AT DMA controller",
                        "PNP0303" => "IBM Enhanced (101/102-key, PS/2 mouse support)",
                        "PNP030B" => "PS/2 keyboard",
                        "PNP0400" => "Standard LPT printer port",
                        "PNP0501" => "16550A-compatible COM port",
                        "PNP0A03" | "PNP0A08" => "PCI bus",
                        "PNP0A05" => "Generic ACPI bus",
                        "PNP0A06" => "Generic ACPI Extended-IO bus (EIO bus)",
                        "PNP0B00" => "AT real-time clock",
                        "PNP0C01" => "System board",
                        "PNP0C02" => "Reserved resources",
                        "PNP0C04" => "Math coprocessor",
                        "PNP0C09" => "Embedded controller",
                        "PNP0C0A" => "Battery",
                        "PNP0C0B" => "Fan",
                        "PNP0C0C" => "Power button",
                        "PNP0C0D" => "Lid sensor",
                        "PNP0C0E" => "Sleep button",
                        "PNP0C0F" => "PCI interrupt link",
                        "PNP0C50" => "I2C HID",
                        "PNP0F13" => "PS/2 port for PS/2-style mouse",
                        _ => "?",
                    };
                    log::debug!("{}: {} ({})", name, id, what);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_scheme_metadata_is_eligible_for_legacy_fallback() {
        let missing_scheme = classify_acpi_scheme_metadata_error(io::Error::new(
            io::ErrorKind::NotFound,
            "kernel ACPI scheme is absent",
        ));
        assert!(missing_scheme
            .downcast_ref::<AcpiSchemeUnavailable>()
            .is_some());

        let denied_scheme = classify_acpi_scheme_metadata_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "kernel ACPI scheme cannot be inspected",
        ));
        assert!(denied_scheme
            .downcast_ref::<AcpiSchemeUnavailable>()
            .is_none());

        // Command::spawn reports a missing acpid binary as a plain NotFound.
        // It must not acquire the marker reserved for metadata on the ACPI scheme.
        let missing_acpid = Box::new(io::Error::new(
            io::ErrorKind::NotFound,
            "acpid executable is missing",
        )) as Box<dyn Error>;
        assert!(missing_acpid
            .downcast_ref::<AcpiSchemeUnavailable>()
            .is_none());
    }
}
