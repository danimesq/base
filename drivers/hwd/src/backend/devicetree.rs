use std::error::Error;
use std::fs;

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
        let fdt = RuntimeFdt::parse(&blob)
            .map_err(|err| {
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

        log::info!(
            "runtime FDT discovery complete: {} enabled nodes / {} total nodes",
            enabled_count,
            self.fdt.nodes.len()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::runtime_fdt::decode_string_list;

    #[test]
    fn compatible_lists_are_nul_separated() {
        assert_eq!(
            decode_string_list(b"allwinner,sun7i-a20-mmc\\0vendor,other\\0"),
            vec!["allwinner,sun7i-a20-mmc", "vendor,other"]
        );
    }
}
