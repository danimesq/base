//! Checked MMIO access shared by the H3 CCU, PIO and MMC host blocks.

use core::ptr::NonNull;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoError {
    MisalignedOffset(u32),
    OutOfRange { offset: u32, length: usize },
}

/// Register I/O abstraction. Test doubles implement the same interface as
/// the real volatile mapping, so host tests exercise production algorithms.
pub trait RegisterIo {
    fn read32(&mut self, offset: u32) -> Result<u32, IoError>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), IoError>;
}

/// A single mapped MMIO window.
///
/// # Safety
/// The caller must map the physical resource with Device memory attributes,
/// keep it mapped while this object exists, and guarantee exclusive ownership
/// of the registers accessed through this wrapper.
pub struct MmioRegion {
    base: NonNull<u8>,
    length: usize,
}

impl MmioRegion {
    /// Wrap an already mapped MMIO region.
    ///
    /// # Safety
    /// The pointer and length must describe a valid device mapping, and no
    /// conflicting alias may access the same registers with other attributes.
    pub unsafe fn new(base: *mut u8, length: usize) -> Option<Self> {
        Some(Self {
            base: NonNull::new(base)?,
            length,
        })
    }

    fn address(&self, offset: u32) -> Result<*mut u32, IoError> {
        if offset & 3 != 0 {
            return Err(IoError::MisalignedOffset(offset));
        }
        let end = (offset as usize)
            .checked_add(core::mem::size_of::<u32>())
            .ok_or(IoError::OutOfRange {
                offset,
                length: self.length,
            })?;
        if end > self.length {
            return Err(IoError::OutOfRange {
                offset,
                length: self.length,
            });
        }
        // The range was checked above and the base originates from a valid map.
        Ok(unsafe { self.base.as_ptr().add(offset as usize).cast::<u32>() })
    }
}

impl RegisterIo for MmioRegion {
    fn read32(&mut self, offset: u32) -> Result<u32, IoError> {
        let address = self.address(offset)?;
        // Volatile is required: these are device registers, not ordinary RAM.
        Ok(unsafe { core::ptr::read_volatile(address) })
    }

    fn write32(&mut self, offset: u32, value: u32) -> Result<(), IoError> {
        let address = self.address(offset)?;
        unsafe { core::ptr::write_volatile(address, value) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{IoError, MmioRegion, RegisterIo};

    #[test]
    fn rejects_misaligned_register_offsets() {
        let mut bytes = [0u32; 4];
        let mut io = unsafe { MmioRegion::new(bytes.as_mut_ptr().cast(), 16).unwrap() };
        assert_eq!(io.read32(2), Err(IoError::MisalignedOffset(2)));
    }

    #[test]
    fn rejects_access_past_the_mapped_window() {
        let mut bytes = [0u32; 4];
        let mut io = unsafe { MmioRegion::new(bytes.as_mut_ptr().cast(), 16).unwrap() };
        assert!(matches!(
            io.write32(16, 1),
            Err(IoError::OutOfRange {
                offset: 16,
                length: 16
            })
        ));
    }

    #[test]
    fn performs_volatile_word_access_within_the_window() {
        let mut words = [0u32; 4];
        let mut io = unsafe { MmioRegion::new(words.as_mut_ptr().cast(), 16).unwrap() };
        io.write32(8, 0x1234_5678).unwrap();
        assert_eq!(io.read32(8).unwrap(), 0x1234_5678);
        assert_eq!(words[2], 0x1234_5678);
    }
}
