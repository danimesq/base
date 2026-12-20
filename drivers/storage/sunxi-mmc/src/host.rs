//! Bounded PIO command and single-sector read path for the H3 SD host.

use crate::io::{IoError, RegisterIo};
use crate::registers::*;

const DEFAULT_POLL_LIMIT: usize = 100_000;
const RESPONSE_WORDS: [u32; 4] = [RESP0, RESP1, RESP2, RESP3];
const STATUS_RX_WATERMARK: u32 = 1 << 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostError {
    Io(IoError),
    Timeout(&'static str),
    Controller(u32),
    InvalidDivider(u16),
    InvalidBufferLength(usize),
    CardProtocol,
    UnsupportedCard,
    AddressOverflow,
    CapacityOutOfRange,
}

impl From<IoError> for HostError {
    fn from(value: IoError) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addressing {
    Byte,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdCardInfo {
    pub relative_address: u16,
    pub addressing: Addressing,
    pub sectors: u64,
}

pub struct MmcHost<I: RegisterIo> {
    io: I,
    poll_limit: usize,
}

impl<I: RegisterIo> MmcHost<I> {
    pub fn new(io: I) -> Self {
        Self {
            io,
            poll_limit: DEFAULT_POLL_LIMIT,
        }
    }

    /// Set a finite poll budget. Intended for deterministic tests and
    /// hardware-specific timeout tuning, never for disabling timeouts.
    pub fn with_poll_limit(mut self, poll_limit: usize) -> Self {
        self.poll_limit = poll_limit.max(1);
        self
    }

    pub fn into_inner(self) -> I {
        self.io
    }

    pub fn io_mut(&mut self) -> &mut I {
        &mut self.io
    }

    /// Reset controller/FIFO/IDMA and select CPU PIO access. IDMA remains off.
    pub fn reset_and_configure(&mut self) -> Result<(), HostError> {
        self.io.write32(GCTRL, GCTRL_RESET_MASK)?;
        self.wait_register_clear(GCTRL, GCTRL_RESET_MASK, "MMC controller reset")?;

        self.io.write32(TMOUT, DEFAULT_TIMEOUT)?;
        self.io.write32(FTRGL, FIFO_THRESHOLD_DEFAULT)?;
        self.io.write32(RINTR, u32::MAX)?;

        // AHB/FIFO access is selected; DMA/IDMA is explicitly disabled.
        self.io
            .write32(GCTRL, GCTRL_AHB_ACCESS | GCTRL_INTERRUPT_ENABLE)?;
        Ok(())
    }

    fn wait_register_clear(
        &mut self,
        offset: u32,
        mask: u32,
        operation: &'static str,
    ) -> Result<(), HostError> {
        for _ in 0..self.poll_limit {
            if self.io.read32(offset)? & mask == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(HostError::Timeout(operation))
    }

    fn wait_interrupt(
        &mut self,
        wanted: u32,
        operation: &'static str,
    ) -> Result<u32, HostError> {
        for _ in 0..self.poll_limit {
            let status = self.io.read32(RINTR)?;
            let errors = status & IRQ_ERROR_MASK;
            if errors != 0 {
                self.io.write32(RINTR, status)?;
                return Err(HostError::Controller(errors));
            }
            if status & wanted == wanted {
                return Ok(status);
            }
            core::hint::spin_loop();
        }
        Err(HostError::Timeout(operation))
    }

    fn clear_interrupts(&mut self, mask: u32) -> Result<(), HostError> {
        // RINTR is write-one-to-clear.
        self.io.write32(RINTR, mask)?;
        Ok(())
    }

    /// Program the controller's 8-bit divider and latch it with the
    /// clock-update command. The card clock is gated while the divider changes.
    pub fn set_card_clock(&mut self, divider: u16, enable: bool) -> Result<(), HostError> {
        if divider > u16::from(CLKCR_DIVIDER_MASK as u8) {
            return Err(HostError::InvalidDivider(divider));
        }

        self.io.write32(CLKCR, u32::from(divider))?;
        self.clear_interrupts(u32::MAX)?;
        self.io
            .write32(CMDR, CMDR_LOAD | CMDR_CLOCK_UPDATE)?;
        self.wait_interrupt(IRQ_COMMAND_DONE, "MMC clock update")?;
        self.clear_interrupts(IRQ_COMMAND_DONE)?;

        let mut value = u32::from(divider);
        if enable {
            value |= CLKCR_CARD_CLOCK_ENABLE;
        }
        self.io.write32(CLKCR, value)?;
        Ok(())
    }

    fn command(
        &mut self,
        opcode: u8,
        argument: u32,
        response: Response,
        extra_bits: u32,
    ) -> Result<[u32; 4], HostError> {
        self.clear_interrupts(u32::MAX)?;
        self.io.write32(CARG, argument)?;
        let command = CMDR_LOAD
            | (u32::from(opcode) & CMDR_OPCODE_MASK)
            | response.command_bits()
            | extra_bits;
        self.io.write32(CMDR, command)?;
        self.wait_interrupt(IRQ_COMMAND_DONE, "MMC command completion")?;

        let mut response_words = [0u32; 4];
        for (word, offset) in response_words.iter_mut().zip(RESPONSE_WORDS) {
            *word = self.io.read32(offset)?;
        }
        self.clear_interrupts(IRQ_COMMAND_DONE)?;
        Ok(response_words)
    }

    /// Initialise a standard-capacity or high-capacity SD memory card.
    ///
    /// The host must have its MMC0 module clock and PF pins configured first.
    pub fn initialise_sd(&mut self) -> Result<SdCardInfo, HostError> {
        self.reset_and_configure()?;
        self.set_card_clock(59, true)?; // 24 MHz / 60 = 400 kHz identification clock.

        self.command(CMD_GO_IDLE, 0, Response::None, CMDR_SEND_INIT_SEQUENCE)?;
        let if_cond = self.command(
            CMD_SEND_IF_COND,
            0x0000_01aa,
            Response::ShortCrc,
            0,
        )?;
        if if_cond[0] & 0xfff != 0x1aa {
            return Err(HostError::UnsupportedCard);
        }

        let mut ocr = 0;
        let mut ready = false;
        for _ in 0..self.poll_limit.min(100) {
            self.command(CMD_APP_CMD, 0, Response::ShortCrc, 0)?;
            ocr = self.command(
                CMD_SEND_OP_COND,
                0x40ff_8000,
                Response::ShortNoCrc,
                0,
            )?[0];
            if ocr & (1 << 31) != 0 {
                ready = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !ready {
            return Err(HostError::Timeout("SD ACMD41 initialisation"));
        }

        let addressing = if ocr & (1 << 30) != 0 {
            Addressing::Block
        } else {
            Addressing::Byte
        };

        self.command(CMD_ALL_SEND_CID, 0, Response::LongCrc, 0)?;
        let relative_address = (self.command(
            CMD_SEND_RELATIVE_ADDR,
            0,
            Response::ShortCrc,
            0,
        )?[0] >> 16) as u16;
        if relative_address == 0 {
            return Err(HostError::CardProtocol);
        }

        let csd = self.command(
            CMD_SEND_CSD,
            u32::from(relative_address) << 16,
            Response::LongCrc,
            0,
        )?;
        let sectors = decode_csd_sector_count(csd)?;

        self.command(
            CMD_SELECT_CARD,
            u32::from(relative_address) << 16,
            Response::ShortCrc,
            0,
        )?;

        if addressing == Addressing::Byte {
            self.command(CMD_SET_BLOCKLEN, SECTOR_SIZE as u32, Response::ShortCrc, 0)?;
        }

        // Request the standard 4-bit bus, then set the controller width.
        self.command(
            CMD_APP_CMD,
            u32::from(relative_address) << 16,
            Response::ShortCrc,
            0,
        )?;
        self.command(ACMD_SET_BUS_WIDTH, 2, Response::ShortCrc, 0)?;
        self.io.write32(WIDTH, 1)?;

        // Keep the first data clock conservative: 12 MHz from the 24 MHz
        // oscillator. Faster timings can be enabled after clock/PIO validation.
        self.set_card_clock(1, true)?;

        Ok(SdCardInfo {
            relative_address,
            addressing,
            sectors,
        })
    }

    /// Read exactly one 512-byte sector with PIO. The caller supplies the
    /// address mode discovered during card initialisation.
    pub fn read_sector(
        &mut self,
        card: SdCardInfo,
        lba: u64,
        buffer: &mut [u8],
    ) -> Result<(), HostError> {
        if buffer.len() != SECTOR_SIZE {
            return Err(HostError::InvalidBufferLength(buffer.len()));
        }
        if lba >= card.sectors {
            return Err(HostError::CapacityOutOfRange);
        }
        let argument = match card.addressing {
            Addressing::Block => u32::try_from(lba).map_err(|_| HostError::AddressOverflow)?,
            Addressing::Byte => {
                let byte_offset = lba
                    .checked_mul(SECTOR_SIZE as u64)
                    .ok_or(HostError::AddressOverflow)?;
                u32::try_from(byte_offset).map_err(|_| HostError::AddressOverflow)?
            }
        };

        self.io.write32(BLKSZ, SECTOR_SIZE as u32)?;
        self.io.write32(BYTCNT, SECTOR_SIZE as u32)?;
        let extra = CMDR_DATA_EXPIRE | CMDR_WAIT_PRE_OVER | CMDR_AUTO_STOP;
        self.command(CMD_READ_SINGLE_BLOCK, argument, Response::ShortCrc, extra)?;

        for word_index in 0..WORDS_PER_SECTOR {
            self.wait_fifo_word()?;
            let value = self.io.read32(FIFO)?;
            let offset = word_index * 4;
            buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        self.wait_interrupt(IRQ_DATA_OVER, "MMC PIO data completion")?;
        self.clear_interrupts(IRQ_DATA_OVER)?;
        Ok(())
    }

    fn wait_fifo_word(&mut self) -> Result<(), HostError> {
        let available_mask = STATUS_FIFO_LEVEL_ONE | STATUS_RX_WATERMARK;
        for _ in 0..self.poll_limit {
            if self.io.read32(STAS)? & available_mask != 0 {
                return Ok(());
            }
            let status = self.io.read32(RINTR)?;
            let errors = status & IRQ_ERROR_MASK;
            if errors != 0 {
                self.clear_interrupts(status)?;
                return Err(HostError::Controller(errors));
            }
            core::hint::spin_loop();
        }
        Err(HostError::Timeout("MMC PIO FIFO word"))
    }
}

/// Decode the sector count from the 128-bit CSD response.
///
/// The array is ordered as the H3 RESP0 (least-significant word) through
/// RESP3 (most-significant word), matching the controller's response registers.
pub fn decode_csd_sector_count(csd: [u32; 4]) -> Result<u64, HostError> {
    let read_bits = |start: u32, width: u32| -> Option<u64> {
        if width == 0 || width > 32 || start + width > 128 {
            return None;
        }
        let word_index = (start / 32) as usize;
        let bit_index = start % 32;
        let low = u64::from(*csd.get(word_index)? >> bit_index);
        let value = if bit_index + width <= 32 {
            low
        } else {
            let high = u64::from(*csd.get(word_index + 1)?);
            low | (high << (32 - bit_index))
        };
        Some(value & ((1u64 << width) - 1))
    };

    let structure = read_bits(126, 2).ok_or(HostError::CardProtocol)?;
    if structure == 1 {
        let size = read_bits(48, 22).ok_or(HostError::CardProtocol)?;
        return size
            .checked_add(1)
            .and_then(|count| count.checked_mul(1024))
            .ok_or(HostError::CapacityOutOfRange);
    }
    if structure != 0 {
        return Err(HostError::UnsupportedCard);
    }

    let size = read_bits(62, 12).ok_or(HostError::CardProtocol)?;
    let multiplier = read_bits(47, 3).ok_or(HostError::CardProtocol)?;
    let read_block_len = read_bits(80, 4).ok_or(HostError::CardProtocol)?;
    let block_bytes = 1u64
        .checked_shl(read_block_len as u32)
        .ok_or(HostError::CapacityOutOfRange)?;
    let block_count = (size + 1)
        .checked_mul(1u64 << (multiplier + 2))
        .ok_or(HostError::CapacityOutOfRange)?;
    block_count
        .checked_mul(block_bytes)
        .and_then(|bytes| Some(bytes / SECTOR_SIZE as u64))
        .ok_or(HostError::CapacityOutOfRange)
}

/// Translate one sector number into the command argument required by SDHC/SDXC
/// (block addressed) or SDSC (byte addressed) cards.
pub fn lba_argument(addressing: Addressing, lba: u64) -> Result<u32, HostError> {
    match addressing {
        Addressing::Block => u32::try_from(lba).map_err(|_| HostError::AddressOverflow),
        Addressing::Byte => lba
            .checked_mul(SECTOR_SIZE as u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(HostError::AddressOverflow),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    #[derive(Default)]
    struct FakeHost {
        regs: [u32; 0x204 / 4],
        fifo: VecDeque<u32>,
        fifo_mode: bool,
        reset_stuck: bool,
    }

    impl RegisterIo for FakeHost {
        fn read32(&mut self, offset: u32) -> Result<u32, IoError> {
            if offset == FIFO {
                let value = self.fifo.pop_front().unwrap_or(0);
                if self.fifo_mode && self.fifo.is_empty() {
                    self.regs[(RINTR / 4) as usize] |= IRQ_DATA_OVER;
                }
                return Ok(value);
            }
            if offset == STAS && self.fifo_mode && !self.fifo.is_empty() {
                return Ok(STATUS_FIFO_LEVEL_ONE);
            }
            Ok(self.regs[(offset / 4) as usize])
        }

        fn write32(&mut self, offset: u32, value: u32) -> Result<(), IoError> {
            let index = (offset / 4) as usize;
            match offset {
                RINTR => self.regs[index] &= !value,
                GCTRL if !self.reset_stuck => self.regs[index] = value & !GCTRL_RESET_MASK,
                CMDR => {
                    self.regs[index] = value & !CMDR_LOAD;
                    self.regs[(RINTR / 4) as usize] |= IRQ_COMMAND_DONE;
                    if value & CMDR_OPCODE_MASK == u32::from(CMD_READ_SINGLE_BLOCK) {
                        self.fifo_mode = true;
                    }
                }
                _ => self.regs[index] = value,
            }
            if self.fifo_mode && self.fifo.is_empty() {
                self.regs[(RINTR / 4) as usize] |= IRQ_DATA_OVER;
            }
            Ok(())
        }
    }

    #[test]
    fn reset_selects_pio_and_never_enables_dma() {
        let mut host = MmcHost::new(FakeHost::default()).with_poll_limit(8);
        host.reset_and_configure().unwrap();
        let io = host.into_inner();
        assert_ne!(io.regs[(GCTRL / 4) as usize] & GCTRL_AHB_ACCESS, 0);
        assert_eq!(io.regs[(GCTRL / 4) as usize] & GCTRL_DMA_ENABLE, 0);
    }

    #[test]
    fn reset_timeout_is_bounded() {
        let mut fake = FakeHost::default();
        fake.reset_stuck = true;
        let mut host = MmcHost::new(fake).with_poll_limit(4);
        assert_eq!(
            host.reset_and_configure(),
            Err(HostError::Timeout("MMC controller reset"))
        );
    }

    #[test]
    fn pio_read_copies_exactly_one_sector_and_completes() {
        let mut fake = FakeHost::default();
        for word in 0..WORDS_PER_SECTOR {
            fake.fifo.push_back((word as u32) | 0x5500_0000);
        }
        let mut host = MmcHost::new(fake).with_poll_limit(256);
        let card = SdCardInfo {
            relative_address: 1,
            addressing: Addressing::Block,
            sectors: 512 * 1024,
        };
        let mut buffer = [0u8; SECTOR_SIZE];
        host.read_sector(card, 7, &mut buffer).unwrap();
        assert_eq!(&buffer[..4], &0x5500_0000u32.to_le_bytes());
        assert_eq!(&buffer[508..], &(127u32 | 0x5500_0000).to_le_bytes());
        let io = host.into_inner();
        assert_eq!(io.regs[(CARG / 4) as usize], 7);
        assert_eq!(io.regs[(BLKSZ / 4) as usize], 512);
        assert_eq!(io.regs[(BYTCNT / 4) as usize], 512);
    }

    #[test]
    fn read_rejects_invalid_buffer_and_partition_overrun() {
        let mut host = MmcHost::new(FakeHost::default()).with_poll_limit(8);
        let card = SdCardInfo {
            relative_address: 1,
            addressing: Addressing::Block,
            sectors: 8,
        };
        assert_eq!(
            host.read_sector(card, 0, &mut [0u8; 8]),
            Err(HostError::InvalidBufferLength(8))
        );
        assert_eq!(
            host.read_sector(card, 8, &mut [0u8; SECTOR_SIZE]),
            Err(HostError::CapacityOutOfRange)
        );
    }

    #[test]
    fn lba_translation_checks_byte_address_overflow() {
        assert_eq!(lba_argument(Addressing::Block, 9).unwrap(), 9);
        assert_eq!(lba_argument(Addressing::Byte, 9).unwrap(), 9 * 512);
        assert_eq!(
            lba_argument(Addressing::Byte, u64::from(u32::MAX)),
            Err(HostError::AddressOverflow)
        );
    }

    #[test]
    fn decodes_a_v2_csd_sector_capacity() {
        // CSD v2 with C_SIZE=0x12345.
        let c_size = 0x12345u32;
        let mut csd = [0u32; 4];
        csd[3] |= 1 << (126 - 96); // structure = 1, bit 126.
        csd[1] |= (c_size & 0xffff) << (48 - 32);
        csd[2] |= (c_size >> 16) & 0x3f;
        assert_eq!(
            decode_csd_sector_count(csd).unwrap(),
            (u64::from(c_size) + 1) * 1024
        );
    }
}
