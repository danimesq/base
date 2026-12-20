//! Allwinner H3 MMC0 register-level PIO core.
//!
//! This crate deliberately separates the host engine from the daemon and
//! DiskScheme boundary. The core is no_std-capable so it can be reused by
//! host tests, an H3 early-boot probe and the eventual Redox userspace daemon.
//!
//! The first milestone is bounded, read-only PIO transfers. DMA/IDMA, write
//! operations and persistent-root integration are later, separate gates.

#![cfg_attr(not(test), no_std)]

#[cfg(feature = "redox-driver")]
pub mod disk;

pub mod clock;
pub mod host;
pub mod io;
pub mod pio;
pub mod registers;

pub use host::{HostError, MmcHost};
pub use io::{MmioRegion, RegisterIo};
