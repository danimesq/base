# 🌈 Redox ARMv7 userspace readiness audit

**Review date:** 2026-12-14  
**Repository:** `danimesq/base`  
**Reviewed base revision:** `23f791581dd3b22ddd7ce1449ec5f8a2c7d37fe6` (HWD inventory, including disabled-node status reporting)  
**Active review branch:** `armv7-h3-dma-storage-bootstrap`  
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

### 🌈 1.1 Rust target, relibc and syscall ABI prerequisites

The bootstrap gap is larger than a missing `#[cfg(target_arch = "arm")]` module:

- The Rust platform-support page currently lists Redox targets for `x86_64`, `aarch64`, `i586` and `riscv64gc`; it does not list an AArch32/ARMv7 Redox target: [Rust `*-unknown-redox` support](https://doc.rust-lang.org/rustc/platform-support/redox.html).
- The current relibc target configuration provides Redox cross-tool names for those supported targets, but no ARMv7 Redox target: [relibc `config.mk`](https://github.com/redox-os/relibc/blob/master/config.mk).
- The active `base` bootstrap has no `arm` startup module, and the build/check scripts do not select an ARMv7 target.

Before enabling an ARMv7 target in `check.sh` or the Makefile, the port must define and validate the complete AArch32 userspace contract: ELF and linker ABI, hard/soft-float agreement, initial process state, stack mapping, Redox syscall instruction/register convention, syscall error encoding, and relibc startup/runtime support. The userspace syscall crate and kernel exception path must agree; a standalone `SVC` instruction in `bootstrap/src/armv7.rs` is not sufficient if the runtime's syscall wrappers and linker toolchain still have no AArch32 Redox backend.

**Implementation gate:** first establish a minimal AArch32 Redox userspace ELF that can enter through the real H3 handoff, request a stack with `SYS_FMAP`, issue `SYS_WRITE` through the agreed syscall ABI, and exit cleanly. Only then integrate the full `bootstrap` crate and the rest of `base`. Track this as a separate userspace-port milestone from the already-working kernel-entry test.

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
- The latest H3 workflow proves the BootROM/U-Boot/H3-loader/RAM-backed-RedoxFS/kernel-entry chain through `ARMV7: KMAIN ENTERED`. U-Boot still performs MMC I/O; native Redox MMC access and RedoxFS reads through a native block scheme remain unimplemented.
- The native MMC daemon belongs in `drivers/storage/sunxi-mmc/` and should start PIO-only. The ARMv7 DMA foundation is now conservative and non-cacheable, but H3 IDMA is not part of the first storage milestone.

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

- `drivers/common/src/dma.rs` now selects `MemoryType::Uncacheable` on ARMv7 rather than falling through to `panic!("invalid arch")`.
- This is tied to the paired kernel's concrete LPAE contract: `rmm/src/arch/armv7.rs` maps Uncacheable through AttrIdx 2, and `src/arch/armv7/paging.rs` configures AttrIdx 2 as Normal non-cacheable memory. AttrIdx 1 is Device-nGnRE and is not suitable for DMA RAM.
- The allocator validates physical page adjacency at runtime in release builds and exposes `Dma::sync_for_device()` / `Dma::sync_for_cpu()` ordering points using `DMB SY` on ARMv7.
- Ordinary userspace drivers cannot perform privileged CP15 cache maintenance. The companion kernel change therefore cleans+invalidates the cacheable linear-map alias of each allocated frame with `DCCIMVAC` before exposing the grant through its Normal non-cacheable userspace mapping. The `Dma` methods in this repository provide ownership barriers (`DMB SY`), not cache operations.
- This kernel-side maintenance is local to the current single-core ARMv7 bring-up. Enabling SMP requires a cache-maintenance rendezvous across all online CPUs. Drivers must access the buffer only through the non-cacheable mapping while they own it. A cacheable DMA mode still needs privileged, direction-aware maintenance and explicit alias handling.
- The H3 MMC path should begin with PIO and must not depend on DMA or IDMA.

**Implication:** this branch implements the user-side physically-contiguous non-cacheable DMA contract and explicit ordering points. It relies on the companion kernel alias-maintenance change in [danimesq/kernel#8](https://github.com/danimesq/kernel/pull/8). Neither PR validates H3 DMA/IDMA, and the base ARMv7 target/bootstrap remains a separate integration requirement.

**Host validation:** [base DMA policy run 49249825823](https://github.com/danimesq/base/actions/runs/49249825823) passed on branch commit `d4a69f0e5aa29368eeeee472926da0f2e69ebcf3`. The job ran the `drivers/common` unit tests: **2 passed, 0 failed**, covering page-length rounding and rejection of empty/overflowing lengths. This is host-side validation only: it does not compile the ARMv7-only assembly path, execute DMA against a device, or validate cache coherency on a board. The workflow's follow-up formatting check is being added separately and must pass before it is counted as CI evidence.

**Remaining tracked gates:** [base#3](https://github.com/danimesq/base/issues/3) defines the AArch32 userspace target/syscall/bootstrap contract; [base#4](https://github.com/danimesq/base/issues/4) defines fail-closed Init readiness dependencies; [base#5](https://github.com/danimesq/base/issues/5) tracks H3 CCU/PIO providers and the native PIO-only `sunxi-mmc` daemon.

### 5. InitFS and startup

- `drivers/initfs.toml` describes PCI device-to-driver matching.
- `pcid-spawner` uses that configuration to start PCI drivers.
- `init.initfs.d/40_pcid-spawner-initfs.service` starts the PCI spawner and has a weak dependency on HWD.
- `init.initfs.d/50_rootfs.service` participates in the root filesystem startup path.

**Implication:** ARMv7 needs a coherent startup path for DT discovery and the chosen storage transport. Merely adding a driver binary to InitFS does not ensure that the device is discovered, matched, started and ready before rootfs is mounted. The current Init model has only weak dependencies and does not track service readiness/failure as a strong dependency state; see [base#4](https://github.com/danimesq/base/issues/4).

## 🌈 Recommended implementation order

1. **Freeze the boot contract.** Document the ARMv7 kernel entry ABI, CPU mode/state, MMU/cache state, memory map, FDT address/format, reserved regions and handoff ownership. Keep this aligned with `danimesq/bootloader` and the kernel work.
2. **Add ARMv7 bootstrap support.** Implement the architecture-specific startup/linker path and target selection. Do not reuse AArch64 assembly or ABI assumptions.
3. **Define ARMv7 memory/DMA support.** The initial non-cacheable, physically-contiguous allocation and ownership barriers are now implemented; defer cacheable DMA until privileged cache maintenance is available.
4. **Define H3 providers and native storage.** Implement the typed CCU/PIO dependencies and the PIO-only MMC0 daemon in [base#5](https://github.com/danimesq/base/issues/5); keep QEMU virt/VirtIO-MMIO separate.
5. **Connect Device Tree discovery to driver startup.** Parse the post-fixup runtime FDT, resolve provider phandles/arguments, match compatible strings, and start the appropriate drivers.
6. **Make service readiness fail-closed.** Implement strong dependency semantics and board-specific rootfs selection from [base#4](https://github.com/danimesq/base/issues/4).
7. **Wire the ARMv7 userspace build and InitFS.** Complete the AArch32 ELF/syscall/relibc/bootstrap work in [base#3](https://github.com/danimesq/base/issues/3) before claiming the H3 daemon can boot as a normal Redox userspace service.
8. **Boot-test incrementally.** First prove bootstrap and scheme startup, then block-device enumeration and I/O, then RedoxFS/rootfs, and finally broader userspace services.

## 🌈 Scope and confidence

This report records source inspection plus the implementation update dated 2026-12-14. The paired H3 bootloader workflow now reaches the real kernel entry, the ARMv7 non-cacheable DMA policy has been added in this branch, and its two host unit tests passed in run 49249825823. It does not claim native H3 MMC I/O, mounting rootfs from SD after handoff, completion of ARMv7 userspace bootstrap, or physical-board validation. The permanent DMA contract is in [danimesq/kernel/docs/ARMV7-DMA-COHERENCY.md](https://github.com/danimesq/kernel/blob/armv7-dma-cache-alias-maintenance/docs/ARMV7-DMA-COHERENCY.md); see also `docs/armv7-h3-storage-bringup.md` and tracked gates [#3](https://github.com/danimesq/base/issues/3), [#4](https://github.com/danimesq/base/issues/4) and [#5](https://github.com/danimesq/base/issues/5).

Before implementation, re-check the current kernel and bootloader branches and inspect the PCI scheme's configuration-space assumptions and any DT PCI-host-bridge support. Those details can affect whether PCI devices are also available on a particular ARM board; they do not remove the need for MMIO support on a QEMU platform that exposes VirtIO-MMIO devices.
