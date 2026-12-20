//! H3 PIO configuration primitives for MMC0 PF0..PF5.

use crate::io::{IoError, RegisterIo};

const PIO_PF_CFG0: u32 = 0x0b4;
const PIO_PF_DRV0: u32 = 0x0c8;
const PIO_PF_PULL0: u32 = 0x0d0;
const PIO_PIN_COUNT: u8 = 6;
const MMC0_FUNCTION: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinError {
    Io(IoError),
    InvalidDriveStrength(u8),
    InvalidPullMask(u8),
}

impl From<IoError> for PinError {
    fn from(value: IoError) -> Self {
        Self::Io(value)
    }
}

/// Explicit electrical plan for PF0..PF5.
///
/// Pins are ordered PF0..PF5 = D1, D0, CLK, CMD, D3, D2. Pull-ups are
/// normally wanted on data and command lines, not on the clock line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mmc0PinPlan {
    /// H3 drive-strength encoding, 0..=3.
    pub drive_strength: u8,
    /// Bit N requests a pull-up on PFN. Only bits 0..5 are accepted.
    pub pull_up_mask: u8,
}

impl Mmc0PinPlan {
    /// Conservative 4-bit SD wiring plan. This is a plan, not an automatic
    /// hardware override: callers must first validate the active runtime FDT.
    pub const fn four_bit_sd() -> Self {
        Self {
            drive_strength: 2,
            pull_up_mask: 0b11_1111,
        }
    }
}

/// Apply the selected PF0..PF5 mux, drive and pull configuration.
///
/// The function deliberately preserves PF6/PF7 and all other PIO banks.
pub fn configure_mmc0(io: &mut impl RegisterIo, plan: Mmc0PinPlan) -> Result<(), PinError> {
    if plan.drive_strength > 3 {
        return Err(PinError::InvalidDriveStrength(plan.drive_strength));
    }
    if plan.pull_up_mask & !0x3f != 0 {
        return Err(PinError::InvalidPullMask(plan.pull_up_mask));
    }

    let mut mux = io.read32(PIO_PF_CFG0)?;
    for pin in 0..PIO_PIN_COUNT {
        let shift = u32::from(pin) * 4;
        mux = (mux & !(0x0f << shift)) | (u32::from(MMC0_FUNCTION) << shift);
    }
    io.write32(PIO_PF_CFG0, mux)?;

    let mut drive = io.read32(PIO_PF_DRV0)?;
    let mut pull = io.read32(PIO_PF_PULL0)?;
    for pin in 0..PIO_PIN_COUNT {
        let pin = u32::from(pin);
        let drive_shift = pin * 2;
        let pull_shift = pin * 2;
        drive = (drive & !(0x03 << drive_shift)) | (u32::from(plan.drive_strength) << drive_shift);
        let pull_value = if (plan.pull_up_mask & (1 << pin)) != 0 {
            1
        } else {
            0
        };
        pull = (pull & !(0x03 << pull_shift)) | (pull_value << pull_shift);
    }
    io.write32(PIO_PF_DRV0, drive)?;
    io.write32(PIO_PF_PULL0, pull)?;
    Ok(())
}

/// Check that PF0..PF5 are already configured for MMC0, without modifying them.
pub fn mmc0_pinmux_is_active(io: &mut impl RegisterIo) -> Result<bool, IoError> {
    let mux = io.read32(PIO_PF_CFG0)?;
    for pin in 0..PIO_PIN_COUNT {
        let shift = u32::from(pin) * 4;
        if ((mux >> shift) & 0x0f) != u32::from(MMC0_FUNCTION) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct FakePio(BTreeMap<u32, u32>);

    impl RegisterIo for FakePio {
        fn read32(&mut self, offset: u32) -> Result<u32, IoError> {
            Ok(*self.0.get(&offset).unwrap_or(&0))
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), IoError> {
            self.0.insert(offset, value);
            Ok(())
        }
    }

    #[test]
    fn configures_only_pf0_to_pf5_and_preserves_pf6_pf7() {
        let mut io = FakePio::default();
        io.0.insert(PIO_PF_CFG0, 0xaa00_0000);
        configure_mmc0(&mut io, Mmc0PinPlan::four_bit_sd()).unwrap();
        let cfg = io.0[&PIO_PF_CFG0];
        for pin in 0..6 {
            assert_eq!((cfg >> (pin * 4)) & 0xf, 2);
        }
        assert_eq!(cfg & 0xff00_0000, 0xaa00_0000);
    }

    #[test]
    fn configures_drive_and_pull_fields_without_touching_other_pins() {
        let mut io = FakePio::default();
        io.0.insert(PIO_PF_DRV0, 0xffff_0000);
        io.0.insert(PIO_PF_PULL0, 0xffff_0000);
        configure_mmc0(&mut io, Mmc0PinPlan::four_bit_sd()).unwrap();

        let drive = io.0[&PIO_PF_DRV0];
        let pull = io.0[&PIO_PF_PULL0];
        assert_eq!(drive & 0xffff_0000, 0xffff_0000);
        assert_eq!(pull & 0xffff_0000, 0xffff_0000);
        assert_eq!(drive & 0x0fff, 0x0aaa);
        // The Orange Pi H3 FDT declares bias-pull-up for PF0..PF5.
        assert_eq!(pull & 0x0fff, 0x555);
    }

    #[test]
    fn rejects_invalid_electrical_plans() {
        let mut io = FakePio::default();
        assert_eq!(
            configure_mmc0(
                &mut io,
                Mmc0PinPlan {
                    drive_strength: 4,
                    pull_up_mask: 0
                }
            ),
            Err(PinError::InvalidDriveStrength(4))
        );
        assert_eq!(
            configure_mmc0(
                &mut io,
                Mmc0PinPlan {
                    drive_strength: 1,
                    pull_up_mask: 0x80
                }
            ),
            Err(PinError::InvalidPullMask(0x80))
        );
    }
}
