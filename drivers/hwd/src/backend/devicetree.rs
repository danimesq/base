use std::error::Error;
use std::fs;

use super::h3::{discover_h3_devices, is_h3_board};
use super::runtime_fdt::RuntimeFdt;
use super::Backend;

/// HWD backend for the post-fixup FDT exposed by the kernel scheme.
pub struct DeviceTreeBackend {
    fdt: RuntimeFdt,
}

impl Backend for DeviceTreeBackend {
    fn new() -> Result<Self, Box<dyn Error>> {
        // This is the runtime DTB supplied through the kernel scheme, not a
        // build-time board control tree.
        let blob = fs::read("/scheme/kernel.dtb")?;
        let fdt = RuntimeFdt::parse(&blob).map_err(|err| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("failed to parse runtime FDT: {err}"),
            )
        })?;
        log::info!(
            "loaded runtime FDT ({} bytes, {} nodes)",
            blob.len(),
            fdt.nodes.len()
        );
        Ok(Self { fdt })
    }

    fn probe(&mut self) -> Result<(), Box<dyn Error>> {
        let root = self
            .fdt
            .nodes
            .first()
            .ok_or_else(|| "runtime FDT has no root node".to_owned())?;

        if let Some(model) = root.property("model") {
            log::info!(
                "DeviceTree model: {}",
                super::runtime_fdt::decode_string_list(model).join(" | ")
            );
        }
        let compatible = root.compatible();
        if !compatible.is_empty() {
            log::info!("DeviceTree compatible: {}", compatible.join(", "));
        }

        let h3_board = is_h3_board(&self.fdt);
        if h3_board {
            log::info!("Allwinner H3 board detected; applying H3 driver matching table");
        }

        let mut enabled_count = 0usize;
        for index in 0..self.fdt.nodes.len() {
            let node = &self.fdt.nodes[index];
            if !node.enabled {
                continue;
            }
            enabled_count += 1;
            let compatible = node.compatible();
            if compatible.is_empty() {
                log::debug!("runtime FDT node: {}", node.path);
            } else {
                log::info!(
                    "runtime FDT device: {} [{}]",
                    node.path,
                    compatible.join(", ")
                );
            }

            if node.property("reg").is_some() {
                match self.fdt.reg_ranges(index) {
                    Ok(ranges) => {
                        for (range_index, range) in ranges.iter().enumerate() {
                            log::info!(
                                "  reg[{range_index}]: address={:#018x} size={:#x}",
                                range.address,
                                range.size
                            );
                        }
                    }
                    Err(err) => log::warn!("  cannot resolve {} reg: {}", node.path, err),
                }
            }

            match self.fdt.provider_references(index) {
                Ok(references) => {
                    for reference in references {
                        log::info!(
                            "  {} -> {} args={:?}",
                            reference.property,
                            reference.provider_path,
                            reference.arguments
                        );
                    }
                }
                Err(err) => log::warn!("  cannot resolve {} providers: {}", node.path, err),
            }
        }

        if h3_board {
            let matches = discover_h3_devices(&self.fdt);
            for device in &matches {
                let node = &self.fdt.nodes[device.node_index];
                let resource_status = match self.fdt.reg_ranges(device.node_index) {
                    Ok(ranges) if !ranges.is_empty() => {
                        format!("{} MMIO range(s) resolved", ranges.len())
                    }
                    Ok(_) => "no MMIO ranges declared".to_owned(),
                    Err(err) => format!("MMIO resolution failed: {err}"),
                };

                log::info!(
                    "H3 match: {} compatible={} target={} state='{}' resources='{}'",
                    device.path,
                    device.compatible,
                    device.kind.driver_target(),
                    device.kind.implementation_status(),
                    resource_status
                );

                if !node.enabled {
                    // Defensive assertion in the reporting path: matching
                    // must never turn a disabled DT node into a candidate.
                    return Err(format!("H3 matcher returned disabled node {}", node.path).into());
                }
            }

            log::info!(
                "H3 matching complete: {} driver candidate(s); no hardware driver was launched",
                matches.len()
            );
        }

        log::info!(
            "runtime FDT discovery complete: {} enabled nodes / {} total nodes",
            enabled_count,
            self.fdt.nodes.len()
        );
        Ok(())
    }
}
