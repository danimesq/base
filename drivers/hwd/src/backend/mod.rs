use std::error::Error;

mod acpi;
mod devicetree;
mod h3;
mod legacy;
pub mod runtime_fdt;

pub use self::acpi::{AcpiBackend, AcpiSchemeUnavailable};
pub use self::devicetree::DeviceTreeBackend;
pub use self::legacy::LegacyBackend;

pub trait Backend {
    fn new() -> Result<Self, Box<dyn Error>>
    where
        Self: Sized;
    fn probe(&mut self) -> Result<(), Box<dyn Error>>;
}
