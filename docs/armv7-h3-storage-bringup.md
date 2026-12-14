# 🌈 Allwinner H3 persistent SD storage bring-up

**Status:** implementation plan plus the first ARMv7 DMA-policy change, 2026-12-14.  
**Scope:** Orange Pi PC / Allwinner H3 first; do not infer Orange Pi One board support from QEMU.

## 🌈 What the current boot test proves

The bootloader workflow at [run 49189438262](https://github.com/danimesq/bootloader/actions/runs/49189438262) reaches the real ARMv7 kernel `KMAIN` after the H3 production loader attaches a read-only RedoxFS 0.8 image from RAM.

The current storage flow is:

1. The SD image contains the Allwinner SPL bundle before the partition table, a FAT32 boot-staging partition, and a raw RedoxFS partition.
2. The Allwinner BootROM loads U-Boot SPL.
3. U-Boot reads the loader from FAT32 and stages the complete raw RedoxFS partition in RAM.
4. The H3 loader reads RedoxFS through a read-only RAM-backed `redoxfs::Disk`, constructs the kernel handoff, and enters the real kernel.

**The kernel does not perform MMC I/O in this test.** U-Boot owns SD/MMC access, and the root filesystem is not yet mounted from the card after kernel entry. The older run [49128287185](https://github.com/danimesq/bootloader/actions/runs/49128287185) remains the transport-only historical result; it is not the latest end-to-end evidence.

The image builder currently creates a 256 MiB image with:
- U-Boot SPL at byte offset 8192 (sector 16);
- FAT32 partition 1 beginning at LBA 8192;
- raw RedoxFS partition 2 beginning at LBA 139264.

Keep this layout stable while the native block driver is brought up.

## 🌈 ARMv7 DMA policy implemented in base

The initial ARMv7 DMA policy is deliberately conservative:

- allocate with `zeroed@uc?phys_contiguous`;
- use the kernel's physically-contiguous allocation path;
- translate every page and verify the resulting physical addresses are consecutive in release builds too;
- expose explicit `Dma::sync_for_device()` and `Dma::sync_for_cpu()` ordering points;
- issue `DMB SY` around ownership transitions on AArch32.

This choice is grounded in the paired kernel's actual page-table contract:
- `rmm/src/arch/armv7.rs` maps `ENTRY_FLAG_UNCACHEABLE` to AttrIdx 2 and `ENTRY_FLAG_DEVICE_MEMORY` to AttrIdx 1;
- `src/arch/armv7/paging.rs` programs MAIR AttrIdx 2 as Normal non-cacheable memory and AttrIdx 1 as Device-nGnRE.

Thus DMA RAM uses **Normal non-cacheable**, not Device memory. The allocation is physically contiguous, and barriers order CPU writes before device ownership and CPU reads after observed completion.

There is one critical aliasing detail: the kernel also maps ordinary RAM through a cacheable linear-map alias, and the page allocator zeroes freshly allocated frames through that alias. The paired kernel follow-up therefore performs privileged `DCCIMVAC` clean+invalidate operations on every allocated frame's linear-map alias before it is exposed through the Normal non-cacheable userspace mapping. The userspace `Dma::sync_for_device()` / `sync_for_cpu()` methods provide ordering (`DMB SY`), not cache maintenance.

That kernel maintenance is local to the current single-core ARMv7 bring-up. Before enabling SMP, cache maintenance must rendezvous across all online CPUs. Drivers must use only the non-cacheable mapping while they own the DMA buffer. A future cacheable DMA mode needs a privileged, direction-aware cache-maintenance contract, cache-line alignment from the ARM cache-type register, and explicit alias handling. Do not enable it by changing `DMA_MEMTY` alone.

The kernel-side alias fix is tracked in [danimesq/kernel#8](https://github.com/danimesq/kernel/pull/8), with its full cache/ownership/SMP contract recorded in [docs/ARMV7-DMA-COHERENCY.md](https://github.com/danimesq/kernel/blob/armv7-dma-cache-alias-maintenance/docs/ARMV7-DMA-COHERENCY.md).

The companion `base` workflow [49251321257](https://github.com/danimesq/base/actions/runs/49251321257) passed the DMA source formatting check and the two page-size/alignment unit tests. This does not compile the ARM-only barriers or prove actual DMA coherency.

The H3 SD/MMC path starts with PIO and does not consume the DMA API. The DMA change is a platform foundation for later controllers, not evidence that H3 IDMA works.

## 🌈 H3 MMC0 hardware contract

The Orange Pi PC H3 Device Tree describes MMC0 using the Allwinner A20-compatible host block:

| Property | H3 contract |
| --- | --- |
| Compatible | `allwinner,sun7i-a20-mmc` |
| Register window | `0x01c0f000..0x01c0ffff` |
| IRQ | GIC SPI 60 |
| Clocks | bus MMC0, module MMC0, output clock, sample clock |
| Reset | bus MMC0 reset |
| Pins | PF0..PF5 for the SD bus; board DT owns the actual pinctrl state |

The host register block begins with GCTRL (0x00), CLKCR (0x04), timeout (0x08), bus width (0x0C), block size (0x10), byte count (0x14), command (0x18), argument (0x1C), responses (0x20..0x2C), interrupt mask/status (0x30..0x38), status (0x3C), FIFO threshold (0x40), and data FIFO at 0x100.

References for the register layout and device-tree binding:
- [Linux sunxi-mmc host driver](https://github.com/torvalds/linux/blob/master/drivers/mmc/host/sunxi-mmc.c)
- [Linux H3 Device Tree](https://github.com/torvalds/linux/blob/master/arch/arm/boot/dts/allwinner/sun8i-h3.dtsi)

Do not reuse `bcm2835-sdhcid`: the Allwinner block has a different register layout, command engine, clocking model and FIFO. It may reuse the generic `driver-block::Disk` / `DiskScheme` boundary only.

## 🌈 Native driver architecture

The native daemon belongs in `drivers/storage/sunxi-mmc/` in this active `base` workspace. It must implement `driver_block::Disk` and publish its device through `DiskScheme` (for example, the `disk.mmc` scheme).

The first pass is **PIO only**:

1. Read `/scheme/kernel.dtb`, find the enabled MMC0 node, validate its compatible string and decode its `reg` range using the parent bus `ranges`.
2. Map the controller window as `MemoryType::DeviceMemory`. This is MMIO, not DMA RAM.
3. Resolve the MMC bus/module/output/sample clocks and reset provider. Enable the required clocks and deassert the reset through the H3 CCU contract.
4. Apply the MMC0 pinctrl state (PF0..PF5) through the H3 PIO provider, or fail clearly when the provider/state is absent. Do not silently assume U-Boot left the controller configured.
5. Reset and configure the host, establish a conservative identification clock, and initialize an SD card using bounded command/response timeouts.
6. Implement bounded PIO transfers through the controller FIFO, initially one 512-byte block per operation. Start with read-only operations; add CMD24/CMD25 writes only after read integrity is proven.
7. Expose the device through `DiskScheme`. The existing block abstraction already provides disk and partition handles, so do not create a second storage scheme.

Every polling loop needs a deadline or finite retry count. Clear write-one-to-clear interrupt bits deliberately, check command/data error status, stop multi-block transfers on all exits, and return a syscall error instead of panicking on card/controller failures.

## 🌈 HWD and provider integration

Current HWD behavior is inventory, not hardware initialization. It records raw Device Tree values for `reg`, interrupts, clocks, resets and pinctrl without decoding provider-specific phandle arguments. It does not yet:
- resolve the H3 CCU clock IDs and parent rates;
- enable MMC0's bus/module/output/sample clocks;
- deassert MMC0's bus reset;
- apply the PF0..PF5 pinmux and electrical configuration;
- match the MMC0 compatible string and start the daemon automatically.

Do not hide these responsibilities inside generic HWD string parsing. Introduce typed H3 CCU/PIO provider code with explicit bindings, then let HWD or the board startup path resolve dependencies and launch `sunxi-mmc`.

The initial driver can be developed against firmware-prepared state for isolated register tests, but that is a diagnostic mode only. Production initialization must own or verify every clock, reset and pinmux dependency.

## 🌈 Rootfs readiness and service ordering

The existing rootfs service has only a weak dependency on `40_drivers.target`. That is not a sufficient guarantee that a particular MMC scheme exists before `redoxfs` opens its block path.

Strong readiness semantics are not implemented yet; [base#4](https://github.com/danimesq/base/issues/4) tracks the scheduler/service changes required before this dependency can be trusted. The driver and provider work is tracked in [base#5](https://github.com/danimesq/base/issues/5), and the missing AArch32 userspace target/bootstrap gate is [base#3](https://github.com/danimesq/base/issues/3).

The final H3 service graph must:
- package the `sunxi-mmc` daemon into the ARMv7/H3 initfs;
- start it after DTB/HWD and the H3 CCU/PIO providers are ready;
- register the `disk.mmc` scheme and only then call `daemon.ready()`;
- make the H3 rootfs service depend strongly on the MMC service/readiness target;
- point `REDOXFS_BLOCK` at `/scheme/disk.mmc/0p1`: `DiskScheme` exposes disk 0 as `0` and partitions as zero-based `0p0`, `0p1`, etc., so `0p1` is the second MBR partition, not the whole raw device.

Do not add an unconditional MMC dependency to the common rootfs service: x86, AArch64 and other targets must retain their own storage paths. The dependency needs board/architecture-specific selection.

## 🌈 Acceptance gates

1. **DTB/resources:** consume the post-fixup runtime FDT and verify MMC0 is enabled; log the decoded register window, IRQ, clocks, reset and pinctrl references.
2. **Provider bring-up:** verify CCU gates, module clock, reset state and PF0..PF5 pin configuration before touching the card.
3. **Controller/card discovery:** complete bounded host reset and SD initialization; report capacity and card type.
4. **PIO read-only:** read the MBR, confirm partition 2 begins at LBA 139264, read the RedoxFS superblock, and compare expected metadata with the image built by CI.
5. **Block scheme:** expose a stable `disk.mmc` block device and read the RedoxFS partition through the scheme, not through U-Boot or a RAM-disk adapter.
6. **Write/recovery:** write to a disposable test region, flush/complete, read it back, and exercise command timeout, data timeout and card-removal/error paths.
7. **Rootfs:** start the RedoxFS mount only after the MMC scheme reports ready; verify the filesystem is backed by the SD card after the loader's RAM staging buffer is no longer used.
8. **Physical board:** validate power-cycle persistence, card removal/reinsert behavior, and board-specific pin/regulator/clock wiring on the exact Orange Pi model.

QEMU success must remain labelled as emulation evidence. It does not prove physical Orange Pi One support or substitute for a power-cycle persistence test.
