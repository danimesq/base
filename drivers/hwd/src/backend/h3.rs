//! Allwinner H3 board identification and device-to-driver matching.
//!
//! This module only identifies known H3 devices and their intended Redox
//! driver targets. It deliberately does not launch drivers or touch hardware.

use super::runtime_fdt::RuntimeFdt;

const H3_SOC_COMPATIBLE: &str = "allwinner,sun8i-h3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum H3DeviceKind {
    Ccu,
    Pio,
    Mmc,
}

impl H3DeviceKind {
    pub fn driver_target(self) -> &'static str {
        match self {
            Self::Ccu => "sunxi-ccu",
            Self::Pio => "sunxi-pio",
            Self::Mmc => "sunxi-mmc",
        }
    }

    pub fn implementation_status(self) -> &'static str {
        // Matching is intentionally separate from implementation readiness.
        // These drivers are the next hardware bring-up targets.
        match self {
            Self::Ccu => "matched; initialization pending",
            Self::Pio => "matched; initialization pending",
            Self::Mmc => "matched; PIO-only implementation pending",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H3DeviceMatch {
    pub node_index: usize,
    pub path: String,
    pub compatible: &'static str,
    pub kind: H3DeviceKind,
}

#[derive(Debug, Clone, Copy)]
struct CompatibleBinding {
    compatible: &'static str,
    kind: H3DeviceKind,
}

// Keep this table narrow and evidence-based. The H3 uses the A20-compatible
// sunxi MMC controller IP; the root SoC compatible gates that shared binding
// so it is not misidentified on unrelated Allwinner platforms.
const H3_BINDINGS: &[CompatibleBinding] = &[
    CompatibleBinding {
        compatible: "allwinner,sun8i-h3-ccu",
        kind: H3DeviceKind::Ccu,
    },
    CompatibleBinding {
        compatible: "allwinner,sun8i-h3-pinctrl",
        kind: H3DeviceKind::Pio,
    },
    CompatibleBinding {
        compatible: "allwinner,sun7i-a20-mmc",
        kind: H3DeviceKind::Mmc,
    },
];

pub fn is_h3_board(fdt: &RuntimeFdt) -> bool {
    fdt.nodes
        .first()
        .map(|root| root.compatible().contains(&H3_SOC_COMPATIBLE))
        .unwrap_or(false)
}

/// Match enabled nodes against the H3-specific driver table.
///
/// Device-tree compatible strings are ordered from most specific to fallback.
/// We preserve that order and bind the first compatible known to this table.
/// Disabled nodes and all non-H3 boards are excluded.
pub fn discover_h3_devices(fdt: &RuntimeFdt) -> Vec<H3DeviceMatch> {
    if !is_h3_board(fdt) {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for (node_index, node) in fdt.nodes.iter().enumerate().skip(1) {
        if !node.enabled {
            continue;
        }

        let compatible = node.compatible();
        let binding = compatible.iter().find_map(|candidate| {
            H3_BINDINGS
                .iter()
                .find(|binding| binding.compatible == *candidate)
        });

        if let Some(binding) = binding {
            matches.push(H3DeviceMatch {
                node_index,
                path: node.path.clone(),
                compatible: binding.compatible,
                kind: binding.kind,
            });
        }
    }

    matches
}

#[cfg(test)]
mod tests {
    use super::{H3DeviceKind, H3_BINDINGS, H3_SOC_COMPATIBLE};

    fn match_compatible<'a>(
        root_compatible: &[&str],
        node_compatible: &'a [&str],
    ) -> Option<(&'a str, H3DeviceKind)> {
        if !root_compatible.contains(&H3_SOC_COMPATIBLE) {
            return None;
        }

        node_compatible.iter().find_map(|candidate| {
            H3_BINDINGS
                .iter()
                .find(|binding| binding.compatible == *candidate)
                .map(|binding| (*candidate, binding.kind))
        })
    }

    #[test]
    fn matches_h3_ccu_pio_and_shared_mmc_ip() {
        let root = ["xunlong,orangepi-pc", H3_SOC_COMPATIBLE];

        assert_eq!(
            match_compatible(&root, &["allwinner,sun8i-h3-ccu"]),
            Some(("allwinner,sun8i-h3-ccu", H3DeviceKind::Ccu))
        );
        assert_eq!(
            match_compatible(&root, &["allwinner,sun8i-h3-pinctrl"]),
            Some(("allwinner,sun8i-h3-pinctrl", H3DeviceKind::Pio))
        );
        assert_eq!(
            match_compatible(&root, &["allwinner,sun7i-a20-mmc"]),
            Some(("allwinner,sun7i-a20-mmc", H3DeviceKind::Mmc))
        );
    }

    #[test]
    fn does_not_match_h3_devices_on_another_soc() {
        let root = ["allwinner,sun50i-a64"];
        assert_eq!(
            match_compatible(&root, &["allwinner,sun8i-h3-ccu"]),
            None
        );
        assert_eq!(
            match_compatible(&root, &["allwinner,sun7i-a20-mmc"]),
            None
        );
    }

    #[test]
    fn prefers_first_supported_compatible_in_device_tree_order() {
        let root = [H3_SOC_COMPATIBLE];
        assert_eq!(
            match_compatible(
                &root,
                &["vendor,board-specific-mmc", "allwinner,sun7i-a20-mmc"]
            ),
            Some(("allwinner,sun7i-a20-mmc", H3DeviceKind::Mmc))
        );
    }

    #[test]
    fn reports_distinct_driver_targets_and_pending_state() {
        assert_eq!(H3DeviceKind::Ccu.driver_target(), "sunxi-ccu");
        assert_eq!(H3DeviceKind::Pio.driver_target(), "sunxi-pio");
        assert_eq!(H3DeviceKind::Mmc.driver_target(), "sunxi-mmc");
        assert!(H3DeviceKind::Mmc
            .implementation_status()
            .contains("PIO-only"));
    }
}
