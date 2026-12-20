//! Allwinner sunxi SD/MMC host register offsets and bit definitions.
//!
//! The FIFO is at 0x200 on the H3 controller. Do not confuse this with
//! SDHCI register layouts used by other SoCs.

pub const REGISTER_WINDOW_SIZE: u32 = 0x1000;

pub const GCTRL: u32 = 0x000;
pub const CLKCR: u32 = 0x004;
pub const TMOUT: u32 = 0x008;
pub const WIDTH: u32 = 0x00c;
pub const BLKSZ: u32 = 0x010;
pub const BYTCNT: u32 = 0x014;
pub const CMDR: u32 = 0x018;
pub const CARG: u32 = 0x01c;
pub const RESP0: u32 = 0x020;
pub const RESP1: u32 = 0x024;
pub const RESP2: u32 = 0x028;
pub const RESP3: u32 = 0x02c;
pub const IMASK: u32 = 0x030;
pub const MISTA: u32 = 0x034;
pub const RINTR: u32 = 0x038;
pub const STAS: u32 = 0x03c;
pub const FTRGL: u32 = 0x040;
pub const FUNS: u32 = 0x044;
pub const FIFO: u32 = 0x200;

pub const GCTRL_SOFT_RESET: u32 = 1 << 0;
pub const GCTRL_FIFO_RESET: u32 = 1 << 1;
pub const GCTRL_DMA_RESET: u32 = 1 << 2;
pub const GCTRL_INTERRUPT_ENABLE: u32 = 1 << 4;
pub const GCTRL_DMA_ENABLE: u32 = 1 << 5;
/// Select CPU/AHB access to the FIFO instead of IDMA.
pub const GCTRL_AHB_ACCESS: u32 = 1 << 31;
pub const GCTRL_RESET_MASK: u32 = GCTRL_SOFT_RESET | GCTRL_FIFO_RESET | GCTRL_DMA_RESET;

pub const CLKCR_CARD_CLOCK_ENABLE: u32 = 1 << 16;
pub const CLKCR_LOW_POWER: u32 = 1 << 17;
pub const CLKCR_DIVIDER_MASK: u32 = 0xff;
pub const CMDR_LOAD: u32 = 1 << 31;
pub const CMDR_CLOCK_UPDATE: u32 = 1 << 21;
pub const CMDR_RESPONSE: u32 = 1 << 6;
pub const CMDR_LONG_RESPONSE: u32 = 1 << 7;
pub const CMDR_CHECK_RESPONSE_CRC: u32 = 1 << 8;
pub const CMDR_DATA_EXPIRE: u32 = 1 << 9;
pub const CMDR_WRITE: u32 = 1 << 10;
pub const CMDR_AUTO_STOP: u32 = 1 << 12;
pub const CMDR_WAIT_PRE_OVER: u32 = 1 << 13;
pub const CMDR_SEND_INIT_SEQUENCE: u32 = 1 << 15;
pub const CMDR_OPCODE_MASK: u32 = 0x3f;

pub const IRQ_RESPONSE_ERROR: u32 = 1 << 1;
pub const IRQ_COMMAND_DONE: u32 = 1 << 2;
pub const IRQ_DATA_OVER: u32 = 1 << 3;
pub const IRQ_TX_DATA_REQUEST: u32 = 1 << 4;
pub const IRQ_RX_DATA_REQUEST: u32 = 1 << 5;
pub const IRQ_RESPONSE_CRC_ERROR: u32 = 1 << 6;
pub const IRQ_DATA_CRC_ERROR: u32 = 1 << 7;
pub const IRQ_RESPONSE_TIMEOUT: u32 = 1 << 8;
pub const IRQ_DATA_TIMEOUT: u32 = 1 << 9;
pub const IRQ_FIFO_RUN_ERROR: u32 = 1 << 11;
pub const IRQ_HARDWARE_LOCKED: u32 = 1 << 12;
pub const IRQ_START_BIT_ERROR: u32 = 1 << 13;
pub const IRQ_END_BIT_ERROR: u32 = 1 << 15;
pub const IRQ_ERROR_MASK: u32 = IRQ_RESPONSE_ERROR
    | IRQ_RESPONSE_CRC_ERROR
    | IRQ_DATA_CRC_ERROR
    | IRQ_RESPONSE_TIMEOUT
    | IRQ_DATA_TIMEOUT
    | IRQ_FIFO_RUN_ERROR
    | IRQ_HARDWARE_LOCKED
    | IRQ_START_BIT_ERROR
    | IRQ_END_BIT_ERROR;

pub const STATUS_FIFO_EMPTY: u32 = 1 << 2;
pub const STATUS_CARD_PRESENT: u32 = 1 << 8;
/// QEMU's Allwinner SD host model reports data available with this level bit.
pub const STATUS_FIFO_LEVEL_ONE: u32 = 1 << 17;

pub const FIFO_THRESHOLD_DEFAULT: u32 = 0x2007_0008;
pub const DEFAULT_TIMEOUT: u32 = u32::MAX;
pub const SECTOR_SIZE: usize = 512;
pub const WORDS_PER_SECTOR: usize = SECTOR_SIZE / 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    None,
    ShortCrc,
    ShortNoCrc,
    LongCrc,
}

impl Response {
    pub const fn command_bits(self) -> u32 {
        match self {
            Self::None => 0,
            Self::ShortCrc => CMDR_RESPONSE | CMDR_CHECK_RESPONSE_CRC,
            Self::ShortNoCrc => CMDR_RESPONSE,
            Self::LongCrc => CMDR_RESPONSE | CMDR_LONG_RESPONSE | CMDR_CHECK_RESPONSE_CRC,
        }
    }
}

pub const CMD_GO_IDLE: u8 = 0;
pub const CMD_SEND_OP_COND: u8 = 1;
pub const ACMD_SEND_OP_COND: u8 = 41;
pub const CMD_ALL_SEND_CID: u8 = 2;
pub const CMD_SEND_RELATIVE_ADDR: u8 = 3;
pub const CMD_SEND_IF_COND: u8 = 8;
pub const CMD_SEND_CSD: u8 = 9;
pub const CMD_SELECT_CARD: u8 = 7;
pub const CMD_SET_BLOCKLEN: u8 = 16;
pub const CMD_READ_SINGLE_BLOCK: u8 = 17;
pub const CMD_APP_CMD: u8 = 55;
pub const ACMD_SET_BUS_WIDTH: u8 = 6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h3_offsets_match_the_sunxi_host_layout() {
        assert_eq!(CMDR, 0x18);
        assert_eq!(RINTR, 0x38);
        assert_eq!(FIFO, 0x200);
        assert_eq!(REGISTER_WINDOW_SIZE, 0x1000);
    }

    #[test]
    fn pio_mode_never_enables_idma() {
        assert_ne!(GCTRL_AHB_ACCESS & GCTRL_DMA_ENABLE, GCTRL_DMA_ENABLE);
        assert_eq!(GCTRL_RESET_MASK, 0b111);
    }

    #[test]
    fn response_flags_are_encoded_without_changing_the_opcode() {
        let command = u32::from(CMD_READ_SINGLE_BLOCK)
            | Response::ShortCrc.command_bits()
            | CMDR_LOAD
            | CMDR_DATA_EXPIRE
            | CMDR_WAIT_PRE_OVER;
        assert_eq!(command & CMDR_OPCODE_MASK, 17);
        assert_ne!(command & CMDR_RESPONSE, 0);
        assert_ne!(command & CMDR_CHECK_RESPONSE_CRC, 0);
        assert_ne!(command & CMDR_DATA_EXPIRE, 0);
    }
}
