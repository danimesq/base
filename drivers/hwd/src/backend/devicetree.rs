use std::error::Error;
use std::fmt::Write;
use std::fs;

use fdt::properties::Compatible;

use super::Backend;

type FdtParser<'a> = (
    fdt::parsing::unaligned::UnalignedParser<'a>,
    fdt::parsing::Panic,
);
type Fdt<'a> = fdt::Fdt<'a, FdtParser<'a>>;
type FdtNode<'a> = fdt::nodes::Node<'a, FdtParser<'a>>;

/// FDT properties that help identify a device's resources and dependencies.
///
/// Values are logged in their raw big-endian cell representation. HWD does
/// not guess the meaning of provider-specific clock/reset/pinctrl cells.
const INVENTORY_PROPERTIES: &[(&str, bool)] = &[
    ("device_type", true),
    ("model", true),
    ("status", true),
    ("reg", false),
    ("reg-names", true),
    ("interrupt-parent", false),
    ("interrupts", false),
    ("interrupts-extended", false),
    ("clocks", false),
    ("clock-names", true),
    ("clock-frequency", false),
    ("resets", false),
    ("reset-names", true),
    ("pinctrl-names", true),
    ("pinctrl-0", false),
    ("reg-shift", false),
    ("reg-io-width", false),
    ("#address-cells", false),
    ("#size-cells", false),
    ("ranges", false),
    ("dma-ranges", false),
    ("phy-mode", true),
    ("phys", false),
    ("phy-names", true),
    ("pins", true),
    ("function", true),
    ("drive-strength", false),
    ("bias-pull-up", false),
    ("bias-pull-down", false),
];

pub struct DeviceTreeBackend {
    dtb: Vec<u8>,
}

impl DeviceTreeBackend {
    /// Format a property without interpreting provider-specific cell layouts.
    ///
    /// String properties are decoded as NUL-separated UTF-8 strings. Other
    /// properties are rendered as big-endian 32-bit cells where possible.
    fn format_property(value: &[u8], is_string: bool) -> String {
        if value.is_empty() {
            return "<empty>".to_owned();
        }

        if is_string {
            let strings = value
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(std::str::from_utf8)
                .collect::<Result<Vec<_>, _>>();

            return match strings {
                Ok(strings) if !strings.is_empty() => strings.join(" | "),
                _ => Self::format_bytes(value),
            };
        }

        if value.len().is_multiple_of(4) {
            return value
                .chunks_exact(4)
                .map(|cell| {
                    let bytes: [u8; 4] = [cell[0], cell[1], cell[2], cell[3]];
                    format!("0x{:08x}", u32::from_be_bytes(bytes))
                })
                .collect::<Vec<_>>()
                .join(" ");
        }

        Self::format_bytes(value)
    }

    /// Render arbitrary bytes for malformed or non-cell property values.
    fn format_bytes(value: &[u8]) -> String {
        value
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A missing status means enabled in Device Tree. Unknown/malformed
    /// status strings fail closed so HWD does not advertise disabled nodes as
    /// active hardware.
    fn status_enabled(status: Option<&[u8]>) -> bool {
        match status {
            None => true,
            Some(value) => {
                value == b"okay\\0"
                    || value == b"ok\\0"
                    || value == b"okay"
                    || value == b"ok"
            }
        }
    }

    fn dump(node: FdtNode<'_>, level: usize, parent_enabled: bool) {
        let status = node.raw_property("status").map(|property| property.value);
        let enabled = parent_enabled && Self::status_enabled(status);
        let indent = "  ".repeat(level);
        if enabled {
            let mut line = String::new();
            write!(line, "{}{}", indent, node.name()).unwrap();

            if let Some(compatible) = node.property::<Compatible>() {
                line.push(':');
                for id in compatible.all() {
                    line.push(' ');
                    line.push_str(id);
                }
            }
            log::info!("{line}");

            // Keep resource and dependency values visible without trying to
            // enable a device or decode controller-specific phandle arguments.
            for (name, is_string) in INVENTORY_PROPERTIES {
                if let Some(property) = node.raw_property(name) {
                    let value = Self::format_property(&property.value, *is_string);
                    log::info!("{indent}  {name} = {value}");
                }
            }
        } else if let Some(status) = node.raw_property("status") {
            log::info!(
                "{indent}{} [status={}]",
                node.name(),
                Self::format_property(&status.value, true)
            );
        }

        for child in node.children() {
            Self::dump(child, level + 1, enabled);
        }
    }
}

impl Backend for DeviceTreeBackend {
    fn new() -> Result<Self, Box<dyn Error>> {
        let dtb = fs::read("/scheme/kernel.dtb")?;
        // FIXME: cache this parsed result for probing?
        let _dt =
            Fdt::new_unaligned(&dtb).map_err(|err| format!("failed to parse dtb: {err}"))?;
        Ok(Self { dtb })
    }

    fn probe(&mut self) -> Result<(), Box<dyn Error>> {
        let dt =
            Fdt::new_unaligned(&self.dtb).map_err(|err| format!("failed to parse dtb: {err}"))?;
        let root = dt
            .find_node("/")
            .ok_or_else(|| "failed to find root node".to_owned())?;

        if let Some(model) = root.raw_property("model") {
            log::info!(
                "DeviceTree model: {}",
                Self::format_property(&model.value, true)
            );
        }
        if let Some(compatible) = root.property::<Compatible>() {
            log::info!(
                "DeviceTree compatible: {}",
                compatible.all().collect::<Vec<_>>().join(", ")
            );
        }

        Self::dump(root, 0, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::DeviceTreeBackend;

    #[test]
    fn treats_missing_and_valid_status_as_enabled() {
        assert!(DeviceTreeBackend::status_enabled(None));
        assert!(DeviceTreeBackend::status_enabled(Some(&b"okay\\0"[..])));
        assert!(DeviceTreeBackend::status_enabled(Some(&b"ok\\0"[..])));
    }

    #[test]
    fn treats_disabled_or_malformed_status_as_not_enabled() {
        assert!(!DeviceTreeBackend::status_enabled(Some(&b"disabled\\0"[..])));
        assert!(!DeviceTreeBackend::status_enabled(Some(&b"broken"[..])));
    }

    #[test]
    fn formats_string_lists_without_trailing_nulls() {
        assert_eq!(
            DeviceTreeBackend::format_property(b"okay\0uart0\0", true),
            "okay | uart0"
        );
    }

    #[test]
    fn formats_big_endian_cells_without_host_endian_assumptions() {
        assert_eq!(
            DeviceTreeBackend::format_property(&[0x01, 0xc2, 0x80, 0x00], false),
            "0x01c28000"
        );
    }

    #[test]
    fn preserves_unaligned_or_non_cell_data_as_bytes() {
        assert_eq!(
            DeviceTreeBackend::format_property(&[0x01, 0xc2, 0x80], false),
            "01 c2 80"
        );
    }
}
