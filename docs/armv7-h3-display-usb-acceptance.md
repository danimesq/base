# 🌈 Orange Pi One: display and USB acceptance gaps

**Status:** roadmap/documentation only. This file records hardware paths that
are not covered by the existing ARMv7 QEMU and H3 bring-up tests. It does not
claim that H3 HDMI or the physical Orange Pi One USB host path is implemented.

## 🌈 What current validation does not prove

The current generic ARMv7 graphical CLI test boots QEMU `virt` with a
PCI VirtIO-GPU and a QEMU XHCI controller plus `usb-kbd`. It validates that
specific virtual-device path. It does **not** validate the Orange Pi One's
Allwinner H3 display pipeline or its physical USB EHCI/OHCI host-controller
path.

Likewise, the H3 `orangepi-pc` QEMU boot path is a CPU/loader/kernel/storage
bring-up path. QEMU's current Orange Pi PC model does not provide a complete
DE2/TCON/HDMI/PHY scanout model. A successful H3 kernel entry must not be
reported as HDMI or desktop acceptance.

## 🌈 H3 display pipeline: DE2, TCON, HDMI and PHY

The physical Orange Pi One display path still needs an end-to-end provider and
driver integration for the following independent blocks:

1. **DE2 display engine/mixer:** framebuffer and layer fetch, format and
   stride, blending, z-order, scaling, output routing, DMA bounds and vblank.
2. **TCON0:** timing generator, pixel clock, sync polarity, mode programming,
   clock/reset dependencies and interrupt acknowledgement.
3. **HDMI controller:** H3 DesignWare HDMI TX integration, controller state,
   DDC/I²C transactions, EDID parsing, hot-plug detect (HPD), link setup and
   interrupt state.
4. **H3 HDMI PHY:** the SoC-specific PHY register sequence, PLL/clock
   dependencies, lock/ready state, power transitions and failure handling.
   A generic DesignWare controller model is not evidence that the H3 PHY works.
5. **CCU/reset and memory integration:** resolve the post-firmware runtime FDT,
   enable the correct bus/module clocks in dependency order, release resets,
   validate DMA-visible framebuffer memory and maintain the kernel's cache
   coherency contract.
6. **Connector-facing behaviour:** report connected/disconnected state,
   advertise only EDID-supported modes, recover from unplug/replug and avoid
   forcing a mode that the monitor does not support.

The generic VirtIO-GPU smoke is useful for the common DRM/KMS consumer and
Orbital. It is not a substitute for these H3 blocks. The separate Redox design
notes in `docs/armv7-display-validation.md` already describe a candidate
DE2/TCON/HDMI/PHY resource map and a possible register-accurate QEMU model;
that is a design reference, not evidence of a working H3 display driver.

### Acceptance sequence

- Capture the **post-fixup runtime FDT** passed to Redox on the exact Orange Pi
  One board revision. Record compatible strings, register ranges, interrupts,
  clocks, resets, PHY references, graph endpoints and pin/electrical data.
- Resolve and validate the DE2 mixer, TCON0, HDMI controller and H3 PHY
  providers independently. Fail closed on missing clocks, resets or graph
  endpoints instead of relying on U-Boot's transient setup.
- Add a QEMU model only if its register/clock/IRQ/DMA behaviour is sufficiently
  faithful. Keep QTest coverage for reset/clock ordering, register side effects,
  framebuffer bounds, supported pixel formats, composition, vblank and IRQ
  acknowledgement.
- On physical hardware, record board revision, monitor, captured EDID,
  selected pixel clock/mode, HPD transitions, boot logs and scanout captures.
  Use 720x576@50 only when advertised; test 1280x720@60 only when the sink's
  EDID supports it. Validate cold boot, warm reboot, repeated modeset and
  hot-plug recovery.

A QEMU register model can validate software-visible behaviour but cannot prove
TMDS electrical quality, analogue PHY margins, board wiring or real monitor
interoperability. Those remain physical-board acceptance gates.

## 🌈 USB host path: EHCI/OHCI is not XHCI

The QEMU CLI keyboard test currently attaches `qemu-xhci` and `usb-kbd`.
That proves the emulated XHCI path used by that test only. It does not prove
that the physical Orange Pi One's USB host controllers, PHYs, port power or
board wiring work.

The physical-board path must identify the controller instances from the
runtime FDT and validate, as separate components:

- the board's EHCI and OHCI controller nodes, register windows, IRQs and
  address/size translations;
- USB PHY providers, clocks, resets, VBUS regulators/switches and any
  over-current or port-power controls;
- controller initialization, host scheduling, root-hub status/change handling,
  port reset and device enumeration;
- the actual hub/port topology and any board-specific differences between
  Orange Pi One revisions;
- the hand-off from the host-controller drivers to `usbhubd`, `usbhidd` and
  `inputd`, including repeatable keyboard input through the real console.

Do not mark USB input accepted merely because XHCI works in QEMU. The physical
acceptance should enumerate a known-good low-speed/full-speed keyboard through
each supported host-controller path, report its descriptor and port topology,
then type a deterministic command into a live getty/Ion session and verify a
guest-side marker. Also test disconnect/reconnect and controller/PHY startup
failure paths.

No EHCI/OHCI implementation or board bring-up is introduced by this document;
it defines the missing work and the evidence required before claiming support.

## 🌈 MMC status is documented separately

The existing `docs/armv7-h3-storage-bringup.md` and
`docs/armv7-h3-sunxi-mmcd-initfs.md` already document the current storage
boundary. The native H3 driver is PIO-only and read-only; writes return
`EOPNOTSUPP`, DMA/IDMA are not part of this milestone, and the common rootfs
service does not yet have a strong dependency on the H3 MMC readiness target.
The current loader test stages the RedoxFS image in RAM and therefore does not
prove a persistent SD-backed rootfs. This document intentionally does not
duplicate that storage implementation plan.

## 🌈 Explicit non-claims

Until the corresponding acceptance evidence exists, do not describe the
Orange Pi One as having:

- working Redox HDMI output through DE2/TCON/HDMI/PHY;
- physical EHCI/OHCI keyboard or hub support;
- a complete H3 desktop/input path;
- native persistent SD rootfs operation.

Keep the generic QEMU `virt` VirtIO-GPU/XHCI results, H3 QEMU CPU/loader
results, and physical Orange Pi One results as separate evidence categories.
