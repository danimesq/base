//! Bare-metal H3 QEMU probe for the production sunxi-mmc PIO core.
//!
//! This deliberately bypasses Redox userspace: it proves the real H3 MMIO,
//! SD-card command path and FIFO reads in QEMU before daemon startup exists.

#![no_std]
#![no_main]

use core::arch::global_asm;
use core::panic::PanicInfo;

global_asm!(include_str!("entry.S"));

use sunxi_mmc::clock::enable_mmc0;
use sunxi_mmc::host::MmcHost;
use sunxi_mmc::io::MmioRegion;
use sunxi_mmc::pio::{configure_mmc0, Mmc0PinPlan};

extern "C" {
    fn qemu_probe_write0(message: *const u8);
}

const PAYLOAD: &[u8] = b"SUNXI-H3-QEMU-PIO-CMD17-PAYLOAD-v1";

fn log(message: &'static [u8]) {
    // QEMU semihosting is used here so the probe does not depend on UART
    // clock/pinmux state before it tests the MMC clock and pin providers.
    unsafe { qemu_probe_write0(message.as_ptr()) };
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn run_probe() -> Result<(), (&'static [u8], u32)> {
    log(b"SUNXI_MMC_QEMU_PROBE_START\n\0");

    // QEMU's Orange Pi PC model uses the H3 physical register map.
    let mut ccu = unsafe { MmioRegion::new(0x01c2_0000 as *mut u8, 0x400) }
        .ok_or((&b"SUNXI_MMC_QEMU_FAIL_CCU_MAPPING\n\0"[..], 1u32))?;
    let mut pio = unsafe { MmioRegion::new(0x01c2_0800 as *mut u8, 0x400) }
        .ok_or((&b"SUNXI_MMC_QEMU_FAIL_PIO_MAPPING\n\0"[..], 2u32))?;
    let mmc = unsafe { MmioRegion::new(0x01c0_f000 as *mut u8, 0x1000) }
        .ok_or((&b"SUNXI_MMC_QEMU_FAIL_MMC_MAPPING\n\0"[..], 3u32))?;

    enable_mmc0(&mut ccu, 24_000_000)
        .map_err(|_| (&b"SUNXI_MMC_QEMU_FAIL_MMC0_CLOCK\n\0"[..], 4u32))?;
    configure_mmc0(&mut pio, Mmc0PinPlan::four_bit_sd())
        .map_err(|_| (&b"SUNXI_MMC_QEMU_FAIL_MMC0_PINMUX\n\0"[..], 5u32))?;

    let mut host = MmcHost::new(mmc);
    let card = host
        .initialise_sd()
        .map_err(|_| (&b"SUNXI_MMC_QEMU_FAIL_SD_INITIALIZATION\n\0"[..], 6u32))?;
    if card.sectors <= 2048 {
        return Err((b"SUNXI_MMC_QEMU_FAIL_CARD_CAPACITY\n\0", 7));
    }
    log(b"SUNXI_MMC_QEMU_CARD_INITIALIZED\n\0");

    let mut mbr = [0u8; 512];
    host.read_sector(card, 0, &mut mbr)
        .map_err(|_| (&b"SUNXI_MMC_QEMU_FAIL_CMD17_LBA0\n\0"[..], 8u32))?;
    if mbr[510] != 0x55 || mbr[511] != 0xaa {
        return Err((b"SUNXI_MMC_QEMU_FAIL_MBR_SIGNATURE\n\0", 9));
    }
    if mbr[450] != 0xda || read_u32_le(&mbr, 454) != 2048 {
        return Err((b"SUNXI_MMC_QEMU_FAIL_MBR_PARTITION\n\0", 10));
    }
    log(b"SUNXI_MMC_QEMU_CMD17_MBR_PASS\n\0");

    let mut sector = [0u8; 512];
    host.read_sector(card, 2048, &mut sector)
        .map_err(|_| (&b"SUNXI_MMC_QEMU_FAIL_CMD17_PAYLOAD\n\0"[..], 11u32))?;
    if sector.get(..PAYLOAD.len()) != Some(PAYLOAD) || sector[511] != 0xa5 {
        return Err((b"SUNXI_MMC_QEMU_FAIL_PAYLOAD_CHECK\n\0", 12));
    }

    log(b"SUNXI_MMC_QEMU_CMD17_PAYLOAD_PASS\n\0");
    Ok(())
}

#[no_mangle]
pub extern "C" fn qemu_probe_main() -> u32 {
    match run_probe() {
        Ok(()) => {
            log(b"SUNXI_MMC_QEMU_PIO_PASS\n\0");
            0
        }
        Err((message, code)) => {
            log(message);
            code
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    log(b"SUNXI_MMC_QEMU_PANIC\n\0");
    loop {
        // The assembly entry converts normal probe failures into semihosted
        // process exit; a panic is a hard failure and intentionally halts.
        unsafe { core::arch::asm!("wfi", options(nomem, nostack, preserves_flags)) };
    }
}
