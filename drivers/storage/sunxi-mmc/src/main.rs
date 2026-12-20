//! H3 MMC0 PIO daemon. It validates the runtime FDT before mapping any
//! device registers, initializes the card in polling/PIO mode, then publishes
//! a read-only disk scheme. DMA/IDMA and writes remain intentionally disabled.

use std::collections::BTreeMap;
use std::process;

use common::{MemoryType, PhysBorrowed, Prot};
use driver_block::{DiskScheme, ExecutorTrait, TrivialExecutor};
use event::{EventFlags, RawEventQueue};
use fdt::nodes::Node;
use fdt::parsing::unaligned::UnalignedParser;
use fdt::parsing::Panic;
use fdt::Fdt;
use log::{error, info};
use sunxi_mmc::clock::enable_mmc0;
use sunxi_mmc::disk::SunxiDisk;
use sunxi_mmc::host::MmcHost;
use sunxi_mmc::io::{mmio_mapping_window, MmioRegion};
use sunxi_mmc::pio::{configure_mmc0, Mmc0PinPlan};

type RuntimeParser<'a> = (UnalignedParser<'a>, Panic);
type RuntimeFdt<'a> = Fdt<'a, RuntimeParser<'a>>;
type RuntimeNode<'a> = Node<'a, RuntimeParser<'a>>;

struct MappedMmio {
    // Keep the mapping alive for at least as long as the volatile MMIO wrapper.
    _mapping: PhysBorrowed,
    io: MmioRegion,
}

fn raw_property<'a>(node: &RuntimeNode<'a>, name: &str) -> Option<&'a [u8]> {
    node.raw_property(name).map(|property| property.value)
}

fn required_property<'a>(node: &RuntimeNode<'a>, name: &str) -> &'a [u8] {
    raw_property(node, name)
        .unwrap_or_else(|| panic!("sunxi-mmcd: required FDT property {name:?} is missing"))
}

fn u32_property(node: &RuntimeNode<'_>, name: &str) -> Option<u32> {
    let value = raw_property(node, name)?;
    let bytes: [u8; 4] = value.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn cells_property(node: &RuntimeNode<'_>, name: &str) -> Vec<u32> {
    let bytes = required_property(node, name);
    assert!(
        bytes.len().is_multiple_of(4),
        "sunxi-mmcd: FDT property {name:?} is not a whole number of cells"
    );
    bytes
        .chunks_exact(4)
        .map(|cell| u32::from_be_bytes(cell.try_into().unwrap()))
        .collect()
}

fn has_string(node: &RuntimeNode<'_>, property: &str, expected: &str) -> bool {
    raw_property(node, property).is_some_and(|value| {
        value
            .split(|byte| *byte == 0)
            .any(|entry| entry == expected.as_bytes())
    })
}

fn require_compatible(node: &RuntimeNode<'_>, compatible: &str, what: &str) {
    assert!(
        has_string(node, "compatible", compatible),
        "sunxi-mmcd: {what} does not declare compatible={compatible:?}"
    );
}

fn require_available(node: &RuntimeNode<'_>, what: &str) {
    match raw_property(node, "status") {
        None => {}
        Some(value) if value == b"okay\0" || value == b"ok\0" => {}
        Some(value) => panic!(
            "sunxi-mmcd: {what} is not enabled (status={:?})",
            String::from_utf8_lossy(value)
        ),
    }
}

fn first_reg(node: &RuntimeNode<'_>, what: &str) -> (usize, usize) {
    let entry = node
        .reg()
        .unwrap_or_else(|| panic!("sunxi-mmcd: {what} has no valid reg property"))
        .iter::<usize, usize>()
        .next()
        .unwrap_or_else(|| panic!("sunxi-mmcd: {what} has an empty reg property"))
        .unwrap_or_else(|_| panic!("sunxi-mmcd: {what} has a malformed reg entry"));
    (entry.address, entry.len)
}

fn translate_soc_range(fdt: &RuntimeFdt<'_>, address: usize, length: usize) -> usize {
    let end = address
        .checked_add(length)
        .expect("sunxi-mmcd: MMIO region address overflow");
    let soc = fdt
        .find_node("/soc")
        .expect("sunxi-mmcd: runtime FDT has no /soc bus");
    let ranges = soc
        .ranges()
        .expect("sunxi-mmcd: /soc has no ranges property");
    let mut entries = ranges.iter::<usize, usize, usize>().peekable();

    // An empty ranges property defines identity mapping between the bus and
    // CPU address spaces. A non-empty property must cover the entire region.
    if entries.peek().is_none() {
        return address;
    }

    for entry in entries {
        let entry = entry.expect("sunxi-mmcd: malformed /soc ranges entry");
        let child_end = entry
            .child_bus_address
            .checked_add(entry.len)
            .expect("sunxi-mmcd: /soc child range overflows");
        if address >= entry.child_bus_address && end <= child_end {
            let translated = entry
                .parent_bus_address
                .checked_add(address - entry.child_bus_address)
                .expect("sunxi-mmcd: translated MMIO address overflows");
            translated
                .checked_add(length)
                .expect("sunxi-mmcd: translated MMIO range overflows");
            return translated;
        }
    }

    panic!("sunxi-mmcd: /soc ranges do not cover MMIO region {address:#x}+{length:#x}");
}

fn map_node(
    fdt: &RuntimeFdt<'_>,
    node: &RuntimeNode<'_>,
    what: &str,
    minimum_size: usize,
) -> MappedMmio {
    let (bus_address, length) = first_reg(node, what);
    assert!(
        length >= minimum_size,
        "sunxi-mmcd: {what} register range is too small: {length:#x} < {minimum_size:#x}"
    );
    let physical = translate_soc_range(fdt, bus_address, length);
    let window = mmio_mapping_window(physical, length, syscall::PAGE_SIZE)
        .unwrap_or_else(|| panic!("sunxi-mmcd: {what} MMIO page envelope overflows"));
    let mapping = PhysBorrowed::map(
        window.page_base,
        window.mapped_len,
        Prot::RW,
        MemoryType::DeviceMemory,
    )
    .unwrap_or_else(|error| panic!("sunxi-mmcd: failed to map {what}: {error}"));
    // SAFETY: PhysBorrowed maps the page-aligned physical envelope with Device
    // memory attributes and remains owned by MappedMmio for the wrapper life.
    // The checked offset selects the exact register base described by the FDT.
    let register_base = unsafe {
        mapping
            .as_ptr()
            .cast::<u8>()
            .add(window.offset)
    };
    let io = unsafe {
        MmioRegion::new(register_base, length)
            .unwrap_or_else(|| panic!("sunxi-mmcd: {what} mapping returned a null pointer"))
    };
    MappedMmio {
        _mapping: mapping,
        io,
    }
}

fn validate_mmc0_fdt<'a>(
    fdt: &RuntimeFdt<'a>,
) -> (RuntimeNode<'a>, RuntimeNode<'a>, RuntimeNode<'a>, u32) {
    let root = fdt
        .find_node("/")
        .expect("sunxi-mmcd: runtime FDT has no root node");
    require_compatible(&root, "allwinner,sun8i-h3", "root");

    let mmc = fdt
        .find_node("/soc/mmc@1c0f000")
        .expect("sunxi-mmcd: H3 MMC0 node /soc/mmc@1c0f000 is missing");
    let ccu = fdt
        .find_node("/soc/clock@1c20000")
        .expect("sunxi-mmcd: H3 CCU node /soc/clock@1c20000 is missing");
    let pio = fdt
        .find_node("/soc/pinctrl@1c20800")
        .expect("sunxi-mmcd: H3 PIO node /soc/pinctrl@1c20800 is missing");
    let mmc_pins = fdt
        .find_node("/soc/pinctrl@1c20800/mmc0-pins")
        .expect("sunxi-mmcd: MMC0 pinctrl group is missing");

    require_compatible(&mmc, "allwinner,sun7i-a20-mmc", "MMC0");
    require_compatible(&ccu, "allwinner,sun8i-h3-ccu", "CCU");
    require_compatible(&pio, "allwinner,sun8i-h3-pinctrl", "PIO");
    require_available(&mmc, "MMC0");

    assert_eq!(
        u32_property(&mmc, "bus-width"),
        Some(4),
        "sunxi-mmcd: MMC0 must be wired for a four-bit SD bus"
    );

    let ccu_phandle = u32_property(&ccu, "phandle").expect("sunxi-mmcd: CCU has no phandle");
    let pio_phandle =
        u32_property(&mmc_pins, "phandle").expect("sunxi-mmcd: MMC0 pinctrl group has no phandle");

    let pinctrl = cells_property(&mmc, "pinctrl-0");
    assert_eq!(
        pinctrl.as_slice(),
        &[pio_phandle],
        "sunxi-mmcd: MMC0 pinctrl-0 does not resolve to the expected pin group"
    );

    let pins = required_property(&mmc_pins, "pins");
    for pin in ["PF0", "PF1", "PF2", "PF3", "PF4", "PF5"] {
        assert!(
            pins.split(|byte| *byte == 0)
                .any(|entry| entry == pin.as_bytes()),
            "sunxi-mmcd: MMC0 pinctrl group is missing {pin}"
        );
    }
    assert!(
        has_string(&mmc_pins, "function", "mmc0"),
        "sunxi-mmcd: MMC0 pinctrl group does not select the mmc0 function"
    );
    assert_eq!(
        u32_property(&mmc_pins, "drive-strength"),
        Some(30),
        "sunxi-mmcd: MMC0 pinctrl drive strength differs from the H3 FDT contract"
    );
    assert!(
        raw_property(&mmc_pins, "bias-pull-up").is_some_and(|value| value.is_empty()),
        "sunxi-mmcd: MMC0 pinctrl group must declare bias-pull-up"
    );

    let clock_cells = cells_property(&mmc, "clocks");
    let expected_clock_ids = [0x16, 0x47, 0x49, 0x48];
    assert_eq!(
        clock_cells.len(),
        expected_clock_ids.len() * 2,
        "sunxi-mmcd: MMC0 must declare four CCU clock dependencies"
    );
    for (index, expected_id) in expected_clock_ids.iter().enumerate() {
        assert_eq!(
            clock_cells[index * 2],
            ccu_phandle,
            "sunxi-mmcd: MMC0 clock provider does not resolve to the H3 CCU"
        );
        assert_eq!(
            clock_cells[index * 2 + 1],
            *expected_id,
            "sunxi-mmcd: MMC0 clock ID differs from the H3 FDT contract"
        );
    }

    let resets = cells_property(&mmc, "resets");
    assert_eq!(
        resets.as_slice(),
        &[ccu_phandle, 7],
        "sunxi-mmcd: MMC0 reset dependency differs from the H3 CCU binding"
    );

    let oscillator = fdt
        .find_node("/clocks/osc24M-clk")
        .expect("sunxi-mmcd: 24 MHz oscillator node is missing");
    let oscillator_hz = u32_property(&oscillator, "clock-frequency")
        .expect("sunxi-mmcd: oscillator has no clock-frequency");
    assert_eq!(
        oscillator_hz, 24_000_000,
        "sunxi-mmcd: MMC0 currently supports only the validated 24 MHz oscillator path"
    );

    let _ = pio_phandle; // Retain explicit validation of the selected PIO provider.
    (mmc, ccu, pio, oscillator_hz)
}

#[cfg(target_os = "redox")]
fn read_runtime_dtb() -> Vec<u8> {
    std::fs::read("kernel.dtb:").expect("sunxi-mmcd: failed to read the runtime kernel.dtb scheme")
}

#[cfg(not(target_os = "redox"))]
fn read_runtime_dtb() -> Vec<u8> {
    std::env::args()
        .nth(1)
        .map(|path| std::fs::read(path).expect("sunxi-mmcd: failed to read supplied DTB"))
        .unwrap_or_default()
}

fn main() {
    daemon::Daemon::new(run_daemon);
}

fn run_daemon(daemon: daemon::Daemon) -> ! {
    common::setup_logging(
        "disk",
        "mmc",
        "sunxi-mmcd",
        common::output_level(),
        common::file_level(),
    );
    common::init();

    let dtb_data = read_runtime_dtb();
    assert!(!dtb_data.is_empty(), "sunxi-mmcd: runtime DTB is empty");
    let fdt = Fdt::new_unaligned(&dtb_data).expect("sunxi-mmcd: runtime DTB is malformed");

    let (mmc_node, ccu_node, pio_node, oscillator_hz) = validate_mmc0_fdt(&fdt);
    let (_, mmc_len) = first_reg(&mmc_node, "MMC0");
    let (_, ccu_len) = first_reg(&ccu_node, "CCU");
    let (_, pio_len) = first_reg(&pio_node, "PIO");
    info!(
        "H3 MMC0 FDT validated: MMC0={:#x} CCU={:#x} PIO={:#x} osc={}Hz",
        first_reg(&mmc_node, "MMC0").0,
        first_reg(&ccu_node, "CCU").0,
        first_reg(&pio_node, "PIO").0,
        oscillator_hz
    );

    // Map and retain all providers for the entire lifetime of the daemon.
    let mut ccu = map_node(&fdt, &ccu_node, "H3 CCU", 0x400);
    let mut pio = map_node(&fdt, &pio_node, "H3 PIO", 0x400);
    let mmc = map_node(&fdt, &mmc_node, "H3 MMC0", 0x1000);

    assert!(
        ccu_len >= 0x400,
        "sunxi-mmcd: H3 CCU FDT range is undersized"
    );
    assert!(
        pio_len >= 0x400,
        "sunxi-mmcd: H3 PIO FDT range is undersized"
    );
    assert!(
        mmc_len >= 0x1000,
        "sunxi-mmcd: H3 MMC0 FDT range is undersized"
    );

    let clock = enable_mmc0(&mut ccu.io, oscillator_hz)
        .expect("sunxi-mmcd: failed to enable MMC0 clocks/reset");
    configure_mmc0(&mut pio.io, Mmc0PinPlan::four_bit_sd())
        .expect("sunxi-mmcd: failed to configure MMC0 PF0..PF5");

    let mut host = MmcHost::new(mmc.io);
    let card = host
        .initialise_sd()
        .unwrap_or_else(|error| panic!("sunxi-mmcd: SD card initialization failed: {error:?}"));
    info!(
        "H3 MMC0 card initialized: {} sectors, {} bytes, module clock {}Hz",
        card.sectors,
        card.sectors.saturating_mul(512),
        clock.module_hz
    );

    let mut disks = BTreeMap::new();
    disks.insert(0, SunxiDisk::new(host, card));
    let mut scheme = DiskScheme::new(None, "disk.mmc".to_string(), disks, &TrivialExecutor);

    let event_queue = RawEventQueue::new().expect("sunxi-mmcd: failed to create event queue");
    event_queue
        .subscribe(scheme.event_handle().raw(), 0, EventFlags::READ)
        .expect("sunxi-mmcd: failed to subscribe to disk.mmc requests");

    libredox::call::setrens(0, 0).expect("sunxi-mmcd: failed to enter the restricted namespace");

    // Notify Init only after FDT validation, hardware setup, card enumeration,
    // scheme publication and event subscription have all succeeded.
    daemon.ready();
    info!("disk.mmc is ready (read-only PIO mode)");

    for event in event_queue {
        let event = event.expect("sunxi-mmcd: event queue read failed");
        if event.fd == scheme.event_handle().raw() {
            TrivialExecutor
                .block_on(scheme.tick())
                .expect("sunxi-mmcd: disk.mmc request failed");
        } else {
            error!("sunxi-mmcd: event queue returned unknown fd {}", event.fd);
        }
    }

    process::exit(0);
}
