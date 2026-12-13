# 🌈 Redox ARMv7 userspace readiness audit

**Review date:** 2026-12-13  
**Repository:** `danimesq/base`  
**Reviewed revision:** `0eb9ada499c3d076b360feea8f0d88e9b3b674a4` (HWD inventory, including disabled-node status reporting)  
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

- `drivers/hwd/src/backend/devicetree.rs` reads `/scheme/kernel.dtb`, parses the Device Tree and enumerates nodes and `compatible` properties. The 2026-12-13 update also logs raw `reg`, interrupt, clock, reset, pinctrl, status, DMA-range, PHY and address/size-cell properties, preserving provider arguments as big-endian cells rather than guessing their meaning.
- This is an observability/inventory step only. HWD still does not resolve all clock/reset/pinctrl providers, initialize H3 hardware, or automatically launch all DT-matched drivers.
- The inspected HWD entry point still contains TODOs around locating PCI/XHCI devices and starting drivers from ACPI and Device Tree.
- `drivers/storage/bcm2835-sdhcid` is a concrete, board-specific example: it searches for `brcm,bcm2835-sdhci`, reads `reg`, translates `/soc/ranges`, maps the physical region as device memory, and exposes storage through `driver-block`.
- The standalone upstream `redox-os/drivers` repository is archived; the active driver workspace in this fork is part of `danimesq/base`. The native H3 MMC daemon belongs under `drivers/storage/sunxi-mmc/`, with Cargo workspace, initfs and service wiring in this repository.

**Implication:** DTB parsing exists, but it should not be mistaken for a complete generic ARM device-discovery and driver-start pipeline. A QEMU `virt` target needs its own DT-driven discovery path for the devices it actually exposes.

### 🌈 2.1 Allwinner H3 / Orange Pi PC bring-up boundary

The H3/Orange Pi PC path is separate from the generic QEMU ARM `virt` path:

- QEMU's `orangepi-pc` model emulates H3 peripherals (UART, GIC, timer, MMC, EMAC, USB, CCU and TWI), but does not synthesize the guest FDT used by the Redox handoff.
- The bootloader CI captures the control FDT compiled by U-Boot `orangepi_pc_defconfig` (`sun8i-h3-orangepi-pc.dts`). This is not the post-fixup runtime FDT; that must be captured when the future H3 kernel handoff actually passes control to Redox.
- The Orange Pi PC control tree describes UART0 as `snps,dw-apb-uart` at `0x01c28000`, with 32-bit registers, a 4-byte register stride, CCU clock/reset dependencies, and PA4/PA5 pinmux. HWD inventory now makes these bindings observable, but no H3 CCU/PIO daemon or clock resolver is claimed.
- The tree declares the ARM architected timer `arm,armv7-timer`; the kernel's ARMv7 timer implementation selects the non-secure physical interrupt at index 1. The SoC also has a separate Allwinner PIT at `0x01c20c00`.
- The U-Boot CI test proves U-Boot SD reads only. It does not prove a native Redox MMC driver or RedoxFS reads via Redox block scheme.
- The first native MMC implementation should be PIO-based and live in `drivers/storage/sunxi-mmc/`. This avoids depending on the still-undefined ARMv7 DMA/cache-coherency policy in `drivers/common/src/dma.rs`.

Do not treat QEMU's device inventory as proof that Redox drivers are implemented or that the Orange Pi One has identical RAM, DTB fixups, regulators, pin routing or PHY wiring.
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
