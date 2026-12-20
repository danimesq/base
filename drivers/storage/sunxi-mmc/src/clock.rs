//! H3 CCU ownership for MMC0.
//!
//! The initial safe clock source is the 24 MHz oscillator. The host then
//! divides it for the SD identification clock. PLL-derived high-speed modes
//! are deliberately deferred until clock-tree measurements are available.

use crate::io::{IoError, RegisterIo};

pub const CCU_BUS_CLOCK_GATING0: u32 = 0x060;
pub const CCU_MMC0_MODULE_CLOCK: u32 = 0x088;
pub const CCU_BUS_SOFT_RESET4: u32 = 0x2c0;

pub const MMC0_BUS_GATE: u32 = 1 << 8;
pub const MMC0_BUS_RESET: u32 = 1 << 8;
const MMC0_M_DIV_MASK: u32 = 0x0f;
const MMC0_P_DIV_MASK: u32 = 0x03 << 16;
const MMC0_SOURCE_MASK: u32 = 0x03 << 24;
const MMC0_CLOCK_GATE: u32 = 1 << 31;
const MMC0_OUTPUT_PHASE_MASK: u32 = 0x07 << 8;
const MMC0_SAMPLE_PHASE_MASK: u32 = 0x07 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockError {
    Io(IoError),
    InvalidParentRate,
    UnsupportedRate,
}

impl From<IoError> for ClockError {
    fn from(value: IoError) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mmc0ClockConfig {
    pub parent_hz: u32,
    pub module_hz: u32,
    pub m_div: u8,
    pub p_div: u8,
    pub source: u8,
}

impl Mmc0ClockConfig {
    /// Select the 24 MHz oscillator without touching unrelated CCU fields.
    pub fn oscillator_24mhz(parent_hz: u32) -> Result<Self, ClockError> {
        if parent_hz == 0 {
            return Err(ClockError::InvalidParentRate);
        }
        // M=0, P=0 gives an undivided 24 MHz module clock.
        let m_div = 0;
        let p_div = 0;
        Ok(Self {
            parent_hz,
            module_hz: parent_hz / ((u32::from(m_div) + 1) << p_div),
            m_div,
            p_div,
            source: 0, // OSC24M on the H3 MMC module mux.
        })
    }

    /// Convert a requested card-clock rate into the SD host's 8-bit divider.
    /// The controller divider uses rate = module_hz / (divider + 1).
    pub fn host_divider(&self, target_card_hz: u32) -> Result<u8, ClockError> {
        if target_card_hz == 0 || self.module_hz == 0 {
            return Err(ClockError::InvalidParentRate);
        }
        let divisor = self.module_hz.div_ceil(target_card_hz);
        let encoded = divisor.saturating_sub(1);
        u8::try_from(encoded).map_err(|_| ClockError::UnsupportedRate)
    }
}

/// Enable the H3 MMC0 bus clock, deassert its reset and select the 24 MHz
/// oscillator for the module clock. The device tree must already have
/// identified this CCU window as Allwinner H3 CCU.
pub fn enable_mmc0(
    io: &mut impl RegisterIo,
    parent_hz: u32,
) -> Result<Mmc0ClockConfig, ClockError> {
    let config = Mmc0ClockConfig::oscillator_24mhz(parent_hz)?;

    let bus = io.read32(CCU_BUS_CLOCK_GATING0)?;
    io.write32(CCU_BUS_CLOCK_GATING0, bus | MMC0_BUS_GATE)?;

    // Reset is active-low in the H3 CCU: a set bit releases MMC0.
    let reset = io.read32(CCU_BUS_SOFT_RESET4)?;
    io.write32(CCU_BUS_SOFT_RESET4, reset | MMC0_BUS_RESET)?;

    let mut module = io.read32(CCU_MMC0_MODULE_CLOCK)?;
    module &= !(MMC0_M_DIV_MASK
        | MMC0_P_DIV_MASK
        | MMC0_SOURCE_MASK
        | MMC0_OUTPUT_PHASE_MASK
        | MMC0_SAMPLE_PHASE_MASK);
    module |= u32::from(config.m_div)
        | (u32::from(config.p_div) << 16)
        | (u32::from(config.source) << 24)
        | MMC0_CLOCK_GATE;
    io.write32(CCU_MMC0_MODULE_CLOCK, module)?;

    Ok(config)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct FakeCcu(BTreeMap<u32, u32>);

    impl RegisterIo for FakeCcu {
        fn read32(&mut self, offset: u32) -> Result<u32, IoError> {
            Ok(*self.0.get(&offset).unwrap_or(&0))
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), IoError> {
            self.0.insert(offset, value);
            Ok(())
        }
    }

    #[test]
    fn selects_oscillator_and_releases_mmc0_without_clobbering_neighbors() {
        let mut io = FakeCcu::default();
        io.0.insert(CCU_BUS_CLOCK_GATING0, 1 << 5);
        io.0.insert(CCU_BUS_SOFT_RESET4, 1 << 2);
        io.0.insert(CCU_MMC0_MODULE_CLOCK, 0x0400_0000 | (3 << 8) | (4 << 20));

        let config = enable_mmc0(&mut io, 24_000_000).unwrap();

        assert_eq!(config.module_hz, 24_000_000);
        assert_eq!(io.0[&CCU_BUS_CLOCK_GATING0], (1 << 5) | MMC0_BUS_GATE);
        assert_eq!(io.0[&CCU_BUS_SOFT_RESET4], (1 << 2) | MMC0_BUS_RESET);
        let module = io.0[&CCU_MMC0_MODULE_CLOCK];
        assert_ne!(module & MMC0_CLOCK_GATE, 0);
        assert_eq!(module & MMC0_SOURCE_MASK, 0);
        assert_eq!(module & MMC0_M_DIV_MASK, 0);
        assert_eq!(module & MMC0_P_DIV_MASK, 0);
        assert_eq!(module & MMC0_OUTPUT_PHASE_MASK, 0);
        assert_eq!(module & MMC0_SAMPLE_PHASE_MASK, 0);
        assert_eq!(module & 0x0400_0000, 0x0400_0000);
    }

    #[test]
    fn identification_clock_can_be_400khz_from_24mhz() {
        let config = Mmc0ClockConfig::oscillator_24mhz(24_000_000).unwrap();
        assert_eq!(config.host_divider(400_000).unwrap(), 59);
    }

    #[test]
    fn unsupported_slow_clock_is_rejected_instead_of_wrapping() {
        let config = Mmc0ClockConfig::oscillator_24mhz(24_000_000).unwrap();
        assert_eq!(config.host_divider(1), Err(ClockError::UnsupportedRate));
    }
}
