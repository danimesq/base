//! Allwinner H3 MMC0 register-level PIO core.
//!
//! This crate intentionally starts below the daemon / DiskScheme boundary.
//! The first milestone validates register layout, H3 CCU ownership, PF0..PF5
//! pin plans, bounded command polling and one-sector PIO transfers on a host.
//! Runtime-FDT discovery and daemon publication are separate gates.

pub mod clock;
pub mod host;
pub mod io;
pub mod pio;
pub mod registers;

pub use host::{HostError, MmcHost};
pub use io::{MmioRegion, RegisterIo};
