//! Adapter from the H3 PIO host core to Redox's shared block Disk trait.
//!
//! This adapter is read-only in the first milestone. It performs one bounded
//! CMD17 transaction per 512-byte sector and returns syscall errors rather than
//! panicking on controller or card failures.

use driver_block::Disk;
use syscall::{Error, EINVAL, EIO, EOPNOTSUPP, EOVERFLOW};

use crate::host::{HostError, MmcHost, SdCardInfo};
use crate::io::RegisterIo;

pub struct SunxiDisk<I: RegisterIo> {
    host: MmcHost<I>,
    card: SdCardInfo,
}

impl<I: RegisterIo> SunxiDisk<I> {
    pub const fn new(host: MmcHost<I>, card: SdCardInfo) -> Self {
        Self { host, card }
    }

    pub fn card_info(&self) -> SdCardInfo {
        self.card
    }

    pub fn into_host(self) -> MmcHost<I> {
        self.host
    }

    fn map_error(error: HostError) -> Error {
        match error {
            HostError::InvalidBufferLength(_) | HostError::InvalidDivider(_) => Error::new(EINVAL),
            HostError::CapacityOutOfRange | HostError::AddressOverflow => Error::new(EOVERFLOW),
            HostError::UnsupportedCard => Error::new(EOPNOTSUPP),
            HostError::Io(_)
            | HostError::Timeout(_)
            | HostError::Controller(_)
            | HostError::CardProtocol => Error::new(EIO),
        }
    }
}

impl<I: RegisterIo> Disk for SunxiDisk<I> {
    fn block_size(&self) -> u32 {
        512
    }

    fn size(&self) -> u64 {
        self.card.sectors.saturating_mul(512)
    }

    async fn read(&mut self, block: u64, buffer: &mut [u8]) -> syscall::Result<usize> {
        if !buffer.len().is_multiple_of(512) {
            return Err(Error::new(EINVAL));
        }
        if buffer.is_empty() {
            return Ok(0);
        }

        let sector_count = u64::try_from(buffer.len() / 512).map_err(|_| Error::new(EOVERFLOW))?;
        let end = block
            .checked_add(sector_count)
            .ok_or_else(|| Error::new(EOVERFLOW))?;
        if end > self.card.sectors {
            return Err(Error::new(EOVERFLOW));
        }

        for (index, sector) in buffer.chunks_exact_mut(512).enumerate() {
            let lba = block
                .checked_add(index as u64)
                .ok_or_else(|| Error::new(EOVERFLOW))?;
            self.host
                .read_sector(self.card, lba, sector)
                .map_err(Self::map_error)?;
        }

        Ok(buffer.len())
    }

    async fn write(&mut self, _block: u64, _buffer: &[u8]) -> syscall::Result<usize> {
        // Do not expose writable media until read integrity, error recovery,
        // and disposable-area write/read-back tests have passed.
        Err(Error::new(EOPNOTSUPP))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::IoError;

    struct NoopIo;

    impl RegisterIo for NoopIo {
        fn read32(&mut self, _offset: u32) -> Result<u32, IoError> {
            Ok(0)
        }

        fn write32(&mut self, _offset: u32, _value: u32) -> Result<(), IoError> {
            Ok(())
        }
    }

    #[test]
    fn disk_reports_capacity_in_bytes() {
        let card = SdCardInfo {
            relative_address: 0x1234,
            addressing: crate::host::Addressing::Block,
            sectors: 4096,
        };
        let disk = SunxiDisk::new(MmcHost::new(NoopIo), card);

        assert_eq!(disk.block_size(), 512);
        assert_eq!(disk.size(), 4096 * 512);
        assert_eq!(disk.card_info(), card);
    }

    #[test]
    fn disk_capacity_saturates_instead_of_wrapping() {
        let card = SdCardInfo {
            relative_address: 0x1234,
            addressing: crate::host::Addressing::Block,
            sectors: u64::MAX,
        };
        let disk = SunxiDisk::new(MmcHost::new(NoopIo), card);

        assert_eq!(disk.size(), u64::MAX);
    }

    #[test]
    fn error_mapping_keeps_unsupported_writes_distinct() {
        assert_eq!(
            SunxiDisk::<crate::io::MmioRegion>::map_error(HostError::AddressOverflow).errno,
            EOVERFLOW
        );
        assert_eq!(
            SunxiDisk::<crate::io::MmioRegion>::map_error(HostError::UnsupportedCard).errno,
            EOPNOTSUPP
        );
    }
}
