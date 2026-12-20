# H3 sunxi-mmcd InitFS integration

## Scope

This change adds the InitFS packaging and startup wiring for the native
Allwinner H3 MMC0 PIO daemon introduced by the companion storage-core change.
It deliberately does not claim a complete AArch32 Redox boot or direct
RedoxFS mounting from the SD card.

## Image selection and packaging

The root Makefile selects `sunxi-mmcd` only when both conditions hold:

- `TARGET` matches an AArch32-style `arm%-unknown-redox` target.
- `BOARD` is `orangepi-pc` (QEMU H3) or `orangepi-one` (physical H3).

The build explicitly enables the package's `redox-driver` feature, because
the binary is intentionally absent from the default host/QEMU-probe feature
set. The executable name (`sunxi-mmcd`) differs from its Cargo package name
(`sunxi-mmc`); the Makefile keeps the two distinct when selecting packages
and copying InitFS binaries.

`BOARD` is exported from Make so Init's existing compile-time
`option_env!("BOARD")` board condition sees the same board selector used by
the image build.

Non-ARM and non-H3 images do not build or package this daemon. The unit file
is present in the common InitFS configuration, but its architecture and board
conditions prevent it from starting on unrelated systems.

## Init readiness contract

`40_sunxi-mmcd.service` uses `type = "notify"`. This is intentional:
the daemon uses `daemon::Daemon`, not `SchemeDaemon`. Its existing startup
path validates the runtime FDT, maps the H3 providers, enables MMC0, configures
PF0..PF5, initializes the SD card, registers `disk.mmc`, subscribes its event
queue, enters the restricted namespace, and only then calls `daemon.ready()`.

The board-scoped `40_sunxi-mmc.target` has a strong `requires` dependency on
that service. The generic `40_drivers.target` includes the H3 target as a
weak dependency, so a skipped H3 target does not block other boards. On an H3
image, the H3 target cannot become Ready until Init has received the daemon's
notification. A future H3 rootfs unit can depend strongly on this target.

## Explicitly unresolved gates

The paired AArch32 bring-up notes still record that a complete Redox userspace
target is not available: the target ABI/toolchain decision, ARM `crt0`,
`redox-rt` support, and full bootstrap/InitFS runtime remain separate work.
This Makefile gate is therefore future-ready integration, not evidence that
an AArch32 image can already be built or booted.

The common `50_rootfs.service` is intentionally unchanged. It still consumes
the existing `REDOXFS_BLOCK` path and does not require the H3 target. Direct
mounting of RedoxFS from a partition exposed through `disk.mmc` needs a
separate H3-specific rootfs service, verified partition/device path and UUID
selection, and a strong dependency on `40_sunxi-mmc.target`. The current
bootloader flow still stages RedoxFS in RAM.

The existing QEMU probe validates the production MMC host core against the
emulated H3 controller. It does not validate this service launching inside a
complete Redox AArch32 userspace. Orange Pi physical-board bring-up, SD-card
writes, and persistence after a real power cycle remain unverified. The PIO
adapter remains read-only; DMA/IDMA and writes are out of scope.
