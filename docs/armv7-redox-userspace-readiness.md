# 🌈 Redox ARMv7 userspace readiness audit

**Review date:** 2026-12-14  
**Repository:** `danimesq/base`  
**Reviewed base revision:** `796d577c1a17f57627856bfd9d5a4a41f7a04fa9` (main, including the merged AArch32 syscall-source pin)  
**Paired kernel revision:** `4bb7370d3183297f787910eea7e780ad14b493b7` (main)  
**Bootloader evidence:** [danimesq/bootloader#1](https://github.com/danimesq/bootloader/pull/1), QEMU run [49122407406](https://github.com/danimesq/bootloader/actions/runs/49122407406)  
**Purpose:** record what the paired kernel and bootloader now prove, and what remains missing from the AArch32 userspace/runtime path. This is an inspection report, not an implementation.

## 🌈 Executive summary

The imported `base` tree still has no ARMv7 userspace target, bootstrap backend or relibc startup path. The paired kernel now has an AArch32 SVC dispatcher, and the bootloader's QEMU `virt` test enters a real User-mode ELF and completes one real `SYS_WRITE`. That is a concrete first-syscall milestone, not a complete userspace runtime: the smoke ELF does not yet map its own stack with `SYS_FMAP` or exit through the Proc scheme.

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

**Progress boundary:** the bootloader's QEMU `virt` smoke already enters a real AArch32 User-mode ELF, opens the Debug scheme with `SYS_OPENAT_INTO2`, and writes a serial marker with `SYS_WRITE`. It loops forever after that marker. It does not yet exercise `SYS_FMAP`, validate a newly mapped userspace stack, or exit the process through `SYS_CALL` and `ProcCall::Exit`. The H3 QEMU track currently proves loader-to-kernel handoff with a RAM-backed RedoxFS image; it is not the same as the QEMU `virt` userspace SVC test.

**Implementation gate:** extend the minimal AArch32 ELF to map its initial stack with `SYS_FMAP`, emit its marker with `SYS_WRITE`, and exit cleanly through the process scheme. Before integrating the full bootstrap, make its raw syscall crate resolve to the same AArch32-capable source as the paired kernel and validate the target/ELF/float ABI. Keep the full relibc startup port as a separate dependency, not an assumed consequence of a passing assembly smoke test.

### 🌈 1.2 Paired kernel ABI and the published syscall-crate mismatch

The paired kernel source now contains a real AArch32 syscall backend. The reviewed kernel revision is `4bb7370d3183297f787910eea7e780ad14b493b7`.

- `syscall/src/lib.rs` selects `syscall/src/arch/arm.rs` under `#[cfg(target_arch = "arm")]`.
- That backend uses the ARM EABI convention: `SVC #0`, syscall number in `r7`, arguments in `r0-r5`, and result in `r0`. It passes the return value through `Error::demux`, so the userspace and kernel error convention must remain paired.
- `IntRegisters` in the syscall crate describes `r0-r12`, `sp`, `lr`, `pc`, and `cpsr`. The kernel's `src/arch/armv7/interrupt/syscall.rs` dispatches from the saved `r7` and argument registers, then writes the result back into saved `r0`.
- The kernel's `syscall/src/number.rs` defines `SYS_FMAP`, `SYS_WRITE`, `SYS_OPENAT_INTO2` and `SYS_CALL`. Process exit is not a dedicated `SYS_EXIT`: relibc calls `ProcCall::Exit` through `SYS_CALL` using the process-scheme capability and metadata.

**Resolved dependency-source mismatch:** [base#9](https://github.com/danimesq/base/pull/9) is merged. Its active `[patch.crates-io]` override pins `redox_syscall` to paired kernel revision `4bb7370d3183297f787910eea7e780ad14b493b7`, and `bootstrap/Cargo.lock` records that exact Git source. This makes the AArch32 backend selected by the kernel the reproducible source for the bootstrap dependency graph, including transitive userspace consumers. The merged CI validated `cargo metadata --locked`, verified the selected Git revision, and compiled the pinned crate for `armv7a-none-eabi` ([run 49342483214](https://github.com/danimesq/base/actions/runs/49342483214)). This closes the source-identity gap only. `armv7a-none-eabi` is a bare-metal target, not the eventual Redox userspace target, and the result does not supply ARM `crt0`, `redox-rt`, or a complete bootstrap.

The current bootloader test is useful but deliberately narrow:

- QEMU run [49122407406](https://github.com/danimesq/bootloader/actions/runs/49122407406) passed and reported `ARMV7: USERSPACE ENTRY SVC WRITE PASSED`.
- `tests/armv7-userspace-smoke.S` reads the kernel-scheme capability table at `0x7fffc000`, finds the Debug capability, uses `SYS_OPENAT_INTO2` to install stdout, and writes the marker with `SYS_WRITE`.
- It then loops forever. It does not test `SYS_FMAP`, the process scheme, `SYS_CALL`, or `ProcCall::Exit`.

The relibc side is still incomplete independently of the syscall crate:

- `relibc/config.mk` has no ARMv7 Redox target/tool names.
- `src/crt0/src/lib.rs` has startup assembly for AArch64, x86, x86_64 and RISC-V, but no AArch32 `_start`.
- `redox-rt/src/arch/` has AArch64, i686, x86_64 and RISC-V implementations, but no ARM implementation.

**Next implementation sequence:**

1. Extend the standalone ELF smoke to map a stack with `SYS_FMAP`, write through `SYS_WRITE`, and exit through the Proc scheme using `SYS_CALL` / `ProcCall::Exit`.
2. Define the custom AArch32 Redox target contract: ELF32/ARM machine, EABI, endianness, hard/soft-float choice, linker and initial process state. The hard/soft-float decision is still open and must match the kernel, bootloader and relibc.
3. Add the relibc `crt0` and `redox-rt` ARM startup/runtime pieces; only then wire the full `bootstrap` and InitFS path.

The kernel SVC backend and first `SYS_WRITE` are therefore verified milestones. They do not establish an ARMv7 Rust target, a working relibc process startup, the full bootstrap, or H3 persistent storage.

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
## 🌈 2026-12-20: H3 MMC daemon source is implemented, userspace is not

The H3 storage branch now contains a native `sunxi-mmcd` daemon source and a
read-only `DiskScheme` adapter. It validates the runtime H3 FDT resources,
sets up the CCU/reset and PF0..PF5 pin configuration, initializes SD through
bounded PIO transactions, registers `disk.mmc`, subscribes its event queue and
reports readiness only after setup. The daemon's feature build and the 18
host-side `sunxi-mmc` tests pass in
[base workflow 50647915430](https://github.com/danimesq/base/actions/runs/50647915430).

This does not close the AArch32 userspace gap described above. The daemon has
not been packaged into a runnable ARMv7 InitFS, launched by H3 Init, or
exercised against emulated MMC registers from Redox userspace. The existing H3
BootROM/U-Boot workflow still reads the SD card in U-Boot and stages the
RedoxFS image in RAM before kernel entry. It therefore does not prove native
`disk.mmc` reads or a persistent rootfs mount.

The next userspace integration gate remains: establish the ARMv7 Redox target,
relibc startup and bootstrap; package and launch `sunxi-mmcd`; prove live
scheme registration/readiness; then make the H3-specific rootfs service depend
strongly on that readiness edge. Keep this board-specific dependency out of
the generic rootfs service so other architectures retain their own storage
paths.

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

**Host validation:** [base DMA policy run 49251564446](https://github.com/danimesq/base/actions/runs/49251564446) passed on the updated branch. It installed the pinned nightly's `rustfmt`, checked formatting of `drivers/common/src/dma.rs`, and ran the `drivers/common` unit tests: **2 passed, 0 failed**, covering page-length rounding and rejection of empty/overflowing lengths. This is host-side validation only: it does not compile the ARMv7-only assembly path, execute DMA against a device, or validate cache coherency on a board.

**Remaining tracked gates:** [base#3](https://github.com/danimesq/base/issues/3) defines the AArch32 userspace target/syscall/bootstrap contract; [base#4](https://github.com/danimesq/base/issues/4) defines fail-closed Init readiness dependencies; [base#5](https://github.com/danimesq/base/issues/5) tracks H3 CCU/PIO providers and the native PIO-only `sunxi-mmc` daemon.

### 5. InitFS and startup

- `drivers/initfs.toml` describes PCI device-to-driver matching.
- `pcid-spawner` uses that configuration to start PCI drivers.
- `init.initfs.d/40_pcid-spawner-initfs.service` starts the PCI spawner and has a weak dependency on HWD.
- `init.initfs.d/50_rootfs.service` participates in the root filesystem startup path.

**Implication:** ARMv7 needs a coherent startup path for DT discovery and the chosen storage transport. Merely adding a driver binary to InitFS does not ensure that the device is discovered, matched, started and ready before rootfs is mounted. The Init service model now includes strong dependency/readiness states through [base#6](https://github.com/danimesq/base/pull/6). Its host tests and x86_64 Redox compile check validate the scheduler contract, but do not demonstrate a complete Redox boot or a live Scheme-registration handshake. H3 integration still needs a real provider to register its Scheme before reporting readiness, followed by a rootfs service that consumes that readiness dependency.

## 🌈 Recommended implementation order

1. **Complete the minimal userspace contract.** Extend the existing QEMU ELF smoke to prove `SYS_FMAP`, `SYS_WRITE` and clean Proc-scheme exit.
2. **Define the ARMv7 target/toolchain contract.** Settle ELF32/ARM, EABI, endianness, hard/soft-float, linker flags and startup state; do not invent a target triple without a checked target specification.
3. **Port relibc startup/runtime and bootstrap.** Add the ARM `crt0`, `redox-rt` architecture support and then the ARMv7 bootstrap/InitFS path. Do not reuse AArch64 assembly or ABI assumptions.
4. **Keep kernel, bootloader and userspace evidence separate.** The paired kernel and bootloader have a tested first SVC `SYS_WRITE` path on QEMU `virt`; this does not establish a full userspace runtime.
5. **Define ARMv7 memory/DMA support.** The initial non-cacheable, physically-contiguous allocation and ownership barriers are implemented; defer cacheable DMA until privileged cache maintenance is available.
6. **Define H3 providers and native storage.** Implement the typed CCU/PIO dependencies and the PIO-only MMC0 daemon in [base#5](https://github.com/danimesq/base/issues/5); keep QEMU virt/VirtIO-MMIO separate.
7. **Connect Device Tree discovery to driver startup.** Parse the post-fixup runtime FDT, resolve provider phandles/arguments, match compatible strings, and start the appropriate drivers.
8. **Integrate and exercise Init readiness at runtime.** Use the merged strong-dependency state machine, then prove Scheme registration and readiness notification during an actual Redox boot before allowing the H3 rootfs service to start.
9. **Boot-test incrementally.** First prove bootstrap and scheme startup, then block-device enumeration and I/O, then RedoxFS/rootfs, and finally broader userspace services.

## 🌈 Scope and confidence

This report records the paired kernel, bootloader and base source inspections dated 2026-12-14. The syscall-source mismatch is resolved by merged [base#9](https://github.com/danimesq/base/pull/9): the bootstrap graph is pinned to the paired kernel's AArch32-capable crate, and CI validated dependency resolution plus bare-metal AArch32 crate compilation. QEMU `virt` proves one AArch32 userspace SVC `SYS_WRITE`; the separate H3 QEMU path proves BootROM/U-Boot/loader/RAM-backed-RedoxFS/kernel entry. Merged [base#6](https://github.com/danimesq/base/pull/6) validates Init's strong-readiness scheduler contract with host tests and an x86_64 Redox compile check, not a full boot or live Scheme handshake. There is still no complete AArch32 Redox userspace target. This report does not claim `SYS_FMAP` or Proc-scheme exit from ARM userspace, native H3 MMC I/O, mounting rootfs from SD after handoff, full ARMv7 bootstrap, or physical-board validation. The permanent DMA contract is in [danimesq/kernel/docs/ARMV7-DMA-COHERENCY.md](https://github.com/danimesq/kernel/blob/armv7-dma-cache-alias-maintenance/docs/ARMV7-DMA-COHERENCY.md); see also `docs/armv7-h3-storage-bringup.md` and tracked gates [#3](https://github.com/danimesq/base/issues/3), [#4](https://github.com/danimesq/base/issues/4) and [#5](https://github.com/danimesq/base/issues/5).

Before implementation, re-check the current kernel and bootloader branches and inspect the PCI scheme's configuration-space assumptions and any DT PCI-host-bridge support. Those details can affect whether PCI devices are also available on a particular ARM board; they do not remove the need for MMIO support on a QEMU platform that exposes VirtIO-MMIO devices.
