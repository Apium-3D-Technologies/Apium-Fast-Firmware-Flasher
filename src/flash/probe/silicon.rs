//! Identity reads use factory registers before granting access to a selected flash layout.
use super::*;

pub(crate) fn family_controller(board: &Board) -> bool {
    matches!(
        board.mcu.as_str(),
        "samd11d14a" | "samd21g18a" | "samd51j19a" | "nrf52832" | "nrf52833" | "nrf52840"
    )
}

pub(super) struct Identity {
    pub id: u32,
    pub capacity: u32,
    uid_addresses: Vec<u32>,
}

impl Identity {
    pub fn uid(&self, core: &mut impl MemoryInterface) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        for address in &self.uid_addresses {
            bytes.extend(core.read_word_32(u64::from(*address))?.to_le_bytes());
        }
        ensure!(
            !bytes.iter().all(|&b| b == 0) && !bytes.iter().all(|&b| b == 0xff),
            "Invalid factory UID"
        );
        Ok(bytes)
    }
}

pub(super) fn identify(core: &mut impl MemoryInterface, board: &Board) -> Result<Identity> {
    let c = board.controller();
    let (id, capacity, addresses) = if board.mcu.starts_with("samd") {
        let did = core.read_word_32(0x41002018)?;
        let part = did & 0xffff00ff;
        let known = match board.mcu.as_str() {
            "samd11d14a" => matches!(part, 0x10030000 | 0x10030003),
            "samd21g18a" => part == 0x10010005,
            "samd51j19a" => part == 0x60060005,
            _ => false,
        };
        ensure!(
            known,
            "DSU device ID 0x{did:08x} differs from {}",
            board.mcu
        );
        let param = core.read_word_32(0x41004008)?;
        let capacity = (8 << ((param >> 16) & 7)) * (param & 0xffff);
        let uid = if board.mcu == "samd51j19a" {
            vec![0x008061fc, 0x00806010, 0x00806014, 0x00806018]
        } else {
            vec![0x0080a00c, 0x0080a040, 0x0080a044, 0x0080a048]
        };
        (did, capacity, uid)
    } else if let Some(part) = board.mcu.strip_prefix("nrf") {
        let id = core.read_word_32(0x10000100)?;
        ensure!(
            id == u32::from_str_radix(part, 16)?,
            "Nordic factory part code differs from {}",
            board.mcu
        );
        let page = core.read_word_32(0x10000010)?;
        ensure!(
            Some(page) == c.erase_size,
            "Unexpected Nordic erase page size"
        );
        let capacity = page
            .checked_mul(core.read_word_32(0x10000014)?)
            .context("Invalid Nordic flash geometry")?;
        (id, capacity, vec![0x10000060, 0x10000064])
    } else {
        let (id, capacity) = read_identity(core, Some(board))?;
        let (_, uid) =
            mcu_info::stm32_factory_addresses(id).context("Unknown STM32 UID address")?;
        (u32::from(id), capacity, vec![uid, uid + 4, uid + 8])
    };
    ensure!(
        capacity == c.flash_size,
        "Measured capacity {capacity} differs from {}",
        c.flash_size
    );
    Ok(Identity {
        id,
        capacity,
        uid_addresses: addresses,
    })
}
