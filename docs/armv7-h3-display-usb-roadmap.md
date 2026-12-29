# 🌈 Allwinner H3 display and USB host bring-up roadmap

## 🌈 Status and boundary

**Status: planned work, not implemented or physically accepted.**

The generic ARMv7 QEMU graphics/CLI lane proves a VirtIO-GPU 2D path on
QEMU `virt`. It uses the emulated XHCI controller for USB keyboard input.
Neither path validates the Orange Pi One's physical Allwinner H3 display
subsystem or its USB 2.0 host controllers.

QEMU `orangepi-pc` is useful for H3-family CPU, interrupt and peripheral
bring-up, but it does not provide the H3 DE2/TCON/HDMI scanout pipeline needed
to prove HDMI output. Treat the physical Orange Pi One acceptance as a
separate milestone. Do not infer H3 support from generic VirtIO-GPU or XHCI
results.

This is an incremental planning document. It does not add a driver, claim
register implementation, or change the existing MMC/InitFS PRs.

## 🌈 H3 display path: DE2, TCON, HDMI and PHY

The first physical H3 display milestone should be a deterministic 2D scanout
path, not a Mali-400 3D driver. The required pipeline is composed of distinct
hardware blocks:

1. **DE2 display engine / mixer**: framebuffer layer fetch, supported pixel
   formats, layer coordinates and sizes, alpha, z-order, scaling and output
   routing.
2. **TCON0**: horizontal/vertical timing generation, pixel clock and output
   sequencing between the mixer and HDMI transmitter.
3. **DesignWare HDMI 1.4 transmitter**: controller register state, mode
   configuration, link status and required interrupts.
4. **Allwinner H3 HDMI PHY**: H3-specific PHY registers, enable sequence,
   calibration/lock state and its own reset/clock requirements. Do not treat
   the PHY as interchangeable with the generic DesignWare transmitter.
5. **CCU and reset controls**: PLL_VIDEO and module clocks, bus gates,
   display/TCON/HDMI clocks, reset deassertion and dependency ordering.
6. **DDC/TWI, EDID and HPD**: sink detection, DDC transactions, EDID parsing,
   hot-plug state and connection-change handling.
7. **Memory and interrupt integration**: DE2 DMA bounds, framebuffer format
   and stride, memory ownership/coherency, vblank delivery and interrupt
   acknowledgement through the H3 interrupt controller.

The H3 hardware inventory used by this plan should preserve the board/device
tree's actual resources. The currently tracked reference map identifies the
DE2 clock/reset block around `0x01000000`, mixer0 around `0x01100000`,
TCON0 at `0x01c0c000` (GIC SPI 86), HDMI controller at `0x01ee0000`
(GIC SPI 88), and H3 HDMI PHY at `0x01ef0000`. Confirm all ranges,
interrupts, clocks, resets, routing and compatible strings against the exact
runtime FDT and board revision before coding against them.

### 🌈 Suggested implementation sequence

**Display D0: source-of-truth inventory**

- Record the exact Orange Pi One board revision and H3 SoC revision.
- Capture the runtime FDT handed to Redox, not only a build-time control DTB.
- Map every resource, interrupt, clock, reset, pinctrl and graph endpoint.
- Record which resources are enabled, disabled or reserved by firmware.
- Cross-check the inventory against the H3 datasheet and Linux sun4i display
  drivers, treating Linux as a behavioral reference rather than an ABI.

**Display D1: safe register and clock foundation**

- Add checked MMIO access with bounds, alignment and overflow validation.
- Implement explicit CCU clock/reset sequencing with readable failure
  diagnostics.
- Keep unsupported formats, modes and register combinations rejected.
- Add host-testable helpers for register fields, timing calculations and
  state transitions.

**Display D2: first DE2 plane and TCON0 mode**

- Support one primary framebuffer plane and one conservative mode.
- Validate format, pitch, framebuffer address range, dimensions and alignment.
- Add bounded vblank/enable polling and failure recovery.
- Verify the mixer-to-TCON0 connection from the runtime FDT.

**Display D3: HDMI transmitter and H3 PHY**

- Implement controller and PHY as separate components with explicit
  dependencies.
- Validate power, reset, bus clock, pixel clock and PHY lock before enabling
  the output.
- Add bounded status polling and deterministic failure reporting.
- Do not report a successful modeset solely because writes to registers
  completed.

**Display D4: DDC/EDID/HPD and hotplug**

- Read and validate the connected sink's EDID.
- Select only a timing the sink advertises and the hardware can generate.
- Handle disconnect, reconnect and mode changes.
- Preserve the EDID, chosen mode, pixel clock and driver log as evidence.

**Display D5: deterministic scanout and physical acceptance**

- Use a known framebuffer pattern with fixed color bars and borders.
- Verify the output through a physical monitor/capture path.
- Repeat cold boot, warm reboot, modeset and hot-plug cycles.
- Record board revision, monitor, EDID hash, timing and all driver commits.

### 🌈 Mode policy

Never force a display mode that the connected sink does not advertise.

Use 720x576@50 (576p) as the conservative first target only when it appears
in the EDID and the clock generator validates its timing. Keep 1280x720@60
as an optional higher-mode test, also gated by EDID. If neither is available,
select a lower advertised mode supported by the controller. Do not default
to 1080p.

### 🌈 Mali-400 is not a display-controller dependency

The H3's Mali-400 MP2 is a separate 3D GPU. It is not DE2, TCON0, the HDMI
transmitter or the HDMI PHY. Initial Orbital output can be software-composed
and submitted through the DE2 2D path. A Lima/Mali driver and Mesa integration
are a later optional acceleration milestone, not a prerequisite for first
display output.

## 🌈 Orange Pi One USB host path: EHCI/OHCI

The QEMU `virt` CLI test exercises a path built around `qemu-xhci`,
`xhcid`, USB HID and `inputd`. That test is valuable, but it does not prove
the physical Orange Pi One keyboard path.

The H3 board exposes USB 2.0 host-controller hardware using EHCI/OHCI rather
than the XHCI controller used by the generic QEMU `virt` test. The currently
audited Base tree contains an XHCI driver path, USB hub support and USB HID
handling; this is not evidence of an H3 EHCI/OHCI host-controller driver.
A separate physical-H3 implementation and acceptance lane is required.

### 🌈 Suggested implementation sequence

**USB H0: hardware inventory**

- Resolve the H3 USB controller nodes and all `reg`, interrupt, clock,
  reset, PHY, regulator, pinctrl and port properties from the runtime FDT.
- Identify which physical connectors route to EHCI and OHCI instances.
- Record board-specific power switching, VBUS and over-current wiring.
- Separate controller capabilities from the shared USB device, hub and HID
  layers.

**USB H1: host-controller foundation**

- Implement the EHCI and OHCI controller-specific register and schedule
  handling needed by the board.
- Validate DMA addressability, alignment, cache/coherency and ownership
  transitions against the ARMv7 DMA policy.
- Add bounded controller reset, port reset, transfer completion and
  interrupt handling.
- Reject malformed descriptors, invalid transfer lengths and out-of-range
  DMA buffers before touching hardware.

**USB H2: shared USB and HID integration**

- Reuse existing USB device/hub and HID layers where their interfaces are
  genuinely controller-independent.
- Verify enumeration through root hub and external hubs.
- Verify low-, full- and high-speed device handling according to the selected
  controller and hub topology.
- Confirm keyboard reports reach `usbhidd`, `inputd` and the active VT.

**USB H3: physical Orange Pi One acceptance**

- Enumerate a known USB keyboard on each supported host-controller path.
- Verify key press, release, modifiers, repeat and disconnect/reconnect.
- Complete a real login and shell command in the framebuffer CLI.
- Retain serial logs, controller/port status, descriptors and test board
  details.
- Keep this separate from the XHCI QEMU keyboard test.

## 🌈 Existing MMC limitation: already tracked separately

The native H3 storage work is not part of the display/USB milestone, and its
current limitation is already documented in the companion storage work:

- The `sunxi-mmcd` implementation is PIO-only and read-only.
- Writes return `EOPNOTSUPP`; DMA/IDMA is not implemented by that adapter.
- The generic `40_drivers.target` includes `40_sunxi-mmc.target` weakly.
- The board-scoped `40_sunxi-mmc.target` requires `40_sunxi-mmcd.service`,
  but the common `50_rootfs.service` still only weakly requires the generic
  drivers target. It does not yet strongly wait for native MMC readiness.
- Direct SD-backed RedoxFS mounting needs an H3-specific rootfs unit,
  verified partition/UUID selection and a strong readiness dependency.

This is a functionality and validation gap for the persistent-rootfs phase,
not a reason to expect the current userspace package-compilation step to fail.
See [the H3 storage bring-up document](armv7-h3-storage-bringup.md) and the
companion [MMC PIO core PR #13](https://github.com/danimesq/base/pull/13) and
[InitFS wiring PR #14](https://github.com/danimesq/base/pull/14).

## 🌈 CI and evidence matrix

| Lane | What it can establish | What it cannot establish |
|---|---|---|
| QEMU `virt` + VirtIO-GPU 2D | Generic PCI/KMS, fixed 2D scanout and graphics-scheme path | H3 DE2/TCON/HDMI/PHY or physical TMDS |
| QEMU `virt` + XHCI keyboard | XHCI, USB HID, inputd and CLI interaction in that guest | Orange Pi One EHCI/OHCI |
| QEMU `orangepi-pc` | Only the H3-family devices actually modelled by that QEMU board | Missing H3 display hardware, physical connectors, PHY behavior or Orange Pi One electrical details |
| Physical Orange Pi One | Board-specific display, USB and electrical behavior when each driver is implemented | Features not exercised by the test or unsupported by the driver |

No milestone should be marked complete from compilation alone. Record the
exact tested QEMU version/machine or physical board revision, runtime FDT,
kernel/Base commits, selected mode or USB topology, logs and test results.

## 🌈 Related work

- [Base H3 MMC PIO core, PR #13](https://github.com/danimesq/base/pull/13)
- [Base H3 InitFS MMC wiring, PR #14](https://github.com/danimesq/base/pull/14)
- [Base deterministic VirtIO-GPU smoke, PR #15](https://github.com/danimesq/base/pull/15)
- [Redox ARMv7 userspace preparation, PR #4](https://github.com/danimesq/redox/pull/4)
- [Redox CLI and Orange Pi One profile, PR #7](https://github.com/danimesq/redox/pull/7)
- [Kernel H3 hardware inventory](https://github.com/danimesq/kernel/blob/main/docs/ARMV7-H3-ORANGEPI-PC-HARDWARE-INVENTORY.md)

This roadmap is intentionally documentation-only. Driver implementation,
InitFS integration, QEMU device modelling and physical acceptance require
their own reviewable changes and evidence.
