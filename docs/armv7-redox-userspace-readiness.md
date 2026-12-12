# 🌈 Redox ARMv7 userspace readiness audit

**Review date:** 2026-12-12  
**Repository:** `danimesq/base`  
**Reviewed revision:** `d3922d7d64028ac798a7f8a639f85d20dadfd645`  
**Purpose:** record the userspace-side work still required after the ARMv7 bootloader/kernel handoff work. This is an inspection report, not an implementation.

## 🌈 Executive summary

The imported `base` tree contains the Redox userspace, drivers, bootstrap and build configuration, but its inspected architecture selection does not include ARMv7. Reaching a kernel entry point is therefore only one part of the boot path: userspace bootstrap, device discovery, DMA policy, storage transport and image/build selection must also agree on the ARMv7 platform.

The most important integration boundary is storage. The existing VirtIO block driver path is PCI-oriented. A typical QEMU ARM `virt` machine exposes VirtIO devices through MMIO, so adding an existing PCI driver to InitFS does not by itself provide a usable block device.

## 🌈 Findings

### 1. Architecture selection and bootstrap

- The repository README documents `x86_64`, `aarch64`, `i586` and `riscv64gc` builds.
- `check.sh` accepts `x86_64-unknown-redox`, `i586-unknown-redox`, `aarch64-unknown-redox` and `riscv64gc-unknown-redox`; there is no ARMv7 target in the inspected list.
- `bootstrap/src/main.rs` selects architecture modules using Rust target cfgs. The inspected modules include AArch64, x86, x86_64 and RISC-V, but no ARM/ARMv7 backend.
- The AArch64 bootstrap backend is not an ARMv7 implementation. Register conventions, instruction-set state, syscall ABI and linker/startup assumptions must be handled for ARMv7 rather than copied across.
- The Makefile contains architecture-specific build selection, including AArch64-specific components, but no ARMv7 branch was found.

**Implication:** add an explicit ARMv7 bootstrap/startup and linker path, then thread the target through build scripts and image composition. Keep this separate from the already-existing bootloader/kernel handoff implementation.

### 2. Device Tree and hardware discovery

- `drivers/hwd/src/backend/devicetree.rs` reads `/scheme/kernel.dtb`, parses the Device Tree and enumerates/logs nodes and their `compatible` properties.
- The inspected HWD entry point still contains TODOs around locating PCI/XHCI devices and starting drivers from ACPI and Device Tree.
- `drivers/storage/bcm2835-sdhcid` is a concrete, board-specific example: it searches for `brcm,bcm2835-sdhci`, reads `reg`, translates `/soc/ranges`, and maps the physical region as device memory.

**Implication:** DTB parsing exists, but it should not be mistaken for a complete generic ARM device-discovery and driver-start pipeline. A QEMU `virt` target needs its own DT-driven discovery path for the devices it actually exposes.

### 3. VirtIO transport

- `drivers/virtio-core` provides reusable VirtIO abstractions, including feature negotiation, split virtqueues and DMA-related support.
- The inspected transport/probe path is PCI-based and uses PCI functions/capabilities; the existing block driver is correspondingly PCI-oriented.
- `drivers/virtio-blkd` is the existing PCI VirtIO block driver.
- `drivers/initfs.toml` contains PCI matching entries for VirtIO block and GPU device IDs.
- `drivers/pcid-spawner` reads this configuration, enumerates `/scheme/pci`, matches devices and starts the selected drivers.
- No VirtIO-MMIO transport implementation was found in the inspected tree.

**Implication:** for a QEMU ARM `virt` machine, plan a VirtIO-MMIO transport and DT-compatible matching path. Reusing the block-device logic above the transport boundary may be possible, but the PCI transport cannot simply be relabelled as MMIO.

### 4. DMA and memory attributes

- `drivers/common/src/dma.rs` selects `DMA_MEMTY` for x86/x86_64, AArch64 and RISC-V.
- The fallback branch for other architectures panics with `invalid arch`; ARMv7 therefore has no defined policy in the inspected code.
- The AArch64 and RISC-V branches use uncacheable memory, with a FIXME on the RISC-V branch. This is not evidence that the same setting is correct for ARMv7.
- `drivers/common/src/lib.rs` provides physical mapping and memory-type helpers. Its comments describe limitations in the cross-platform memory-type API; `DeviceMemory` is documented as AArch64-specific.
- The memory-type enum values are coupled to the `mmap_prep` handling in the PCI scheme, so changing them requires checking the kernel/userspace ABI together.

**Implication:** define ARMv7 DMA semantics from the target's actual cache/coherency model. Account for physical contiguity, address translation, device mappings, cache maintenance and ordering barriers. Do not copy the AArch64 setting without proving the platform contract.

### 5. InitFS and startup

- `drivers/initfs.toml` describes PCI device-to-driver matching.
- `pcid-spawner` uses that configuration to start PCI drivers.
- `init.initfs.d/40_pcid-spawner-initfs.service` starts the PCI spawner and has a weak dependency on HWD.
- `init.initfs.d/50_rootfs.service` participates in the root filesystem startup path.

**Implication:** ARMv7 needs a coherent startup path for DT discovery and the chosen storage transport. Merely adding a driver binary to InitFS does not ensure that the device is discovered, matched, started and ready before rootfs is mounted. The complete service dependency graph should be rechecked when implementing the ARM path.

## 🌈 Recommended implementation order

1. **Freeze the boot contract.** Document the ARMv7 kernel entry ABI, CPU mode/state, MMU/cache state, memory map, FDT address/format, reserved regions and handoff ownership. Keep this aligned with `danimesq/bootloader` and the kernel work.
2. **Add ARMv7 bootstrap support.** Implement the architecture-specific startup/linker path and target selection. Do not reuse AArch64 assembly or ABI assumptions.
3. **Define ARMv7 memory/DMA support.** Resolve physical addressing, mapping attributes, cache maintenance and barriers with the kernel ABI.
4. **Implement the required VirtIO-MMIO transport.** Keep transport-specific discovery separate from reusable VirtIO queue/device logic where the current abstractions permit it.
5. **Connect Device Tree discovery to driver startup.** Parse the relevant nodes and ranges, match compatible strings, and start the appropriate drivers.
6. **Wire the ARMv7 build and InitFS.** Add target checks, build rules, image contents and service ordering only after the driver path is defined.
7. **Boot-test incrementally.** First prove bootstrap and scheme startup, then block-device enumeration and I/O, then RedoxFS/rootfs, and finally broader userspace services.

## 🌈 Scope and confidence

This report records source-level inspection of the imported tree. It does not claim that ARMv7 boots, that VirtIO-MMIO has been implemented, or that the suggested order has been tested. No source code, build configuration or runtime behavior was changed as part of this audit.

Before implementation, re-check the current kernel and bootloader branches and inspect the PCI scheme's configuration-space assumptions and any DT PCI-host-bridge support. Those details can affect whether PCI devices are also available on a particular ARM board; they do not remove the need for MMIO support on a QEMU platform that exposes VirtIO-MMIO devices.
