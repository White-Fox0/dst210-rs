//! Settings kept in the last 2 KB page of the first flash bank.
//!
//! Records are appended one after another; the page is erased only when it is
//! full. Nothing outside `PAGE..PAGE + PAGE_LEN` can be erased or written: the
//! addresses are constants checked before every operation.

use dst_core::app::{Settings, SETTINGS_RECORD};

use crate::hw::{rd, wr};

pub const PAGE: u32 = 0x0807_F800;
pub const PAGE_LEN: u32 = 2048;
const FLASH: u32 = 0x4002_2000;
const KEYR: u32 = FLASH + 0x04;
const STS: u32 = FLASH + 0x0C;
const CTRL: u32 = FLASH + 0x10;
const ADDR: u32 = FLASH + 0x14;
/// Flash size in KB, from the factory.
const FLASH_SIZE: u32 = 0x1FFF_F7E0;

const STS_BUSY: u32 = 1;
const STS_ERRORS: u32 = 1 << 2 | 1 << 4;
const STS_DONE: u32 = 1 << 5;
const CTRL_PG: u32 = 1;
const CTRL_SECERS: u32 = 1 << 1;
const CTRL_ERSTR: u32 = 1 << 6;
const CTRL_LOCK: u32 = 1 << 7;

/// True when the chip has the page: at least 512 KB of flash.
pub fn available() -> bool {
    rd(FLASH_SIZE) & 0xFFFF >= 512
}

fn page() -> &'static [u8] {
    // SAFETY: flash is always readable; the page lies inside the chip (checked by `available`).
    unsafe { core::slice::from_raw_parts(PAGE as *const u8, PAGE_LEN as usize) }
}

pub fn load() -> Option<Settings> {
    if !available() {
        return None;
    }
    Settings::latest(page()).0
}

fn wait() -> bool {
    for _ in 0..2_000_000 {
        if rd(STS) & STS_BUSY == 0 {
            let ok = rd(STS) & STS_ERRORS == 0;
            wr(STS, STS_ERRORS | STS_DONE);
            return ok;
        }
        crate::hw::watchdog_feed();
    }
    false
}

fn inside(addr: u32, len: u32) -> bool {
    addr >= PAGE && addr.checked_add(len).is_some_and(|end| end <= PAGE + PAGE_LEN)
}

fn erase_page() -> bool {
    wr(CTRL, CTRL_SECERS);
    wr(ADDR, PAGE);
    wr(CTRL, CTRL_SECERS | CTRL_ERSTR);
    let ok = wait();
    wr(CTRL, 0);
    ok
}

fn program(addr: u32, data: &[u8]) -> bool {
    if !inside(addr, data.len() as u32) || addr % 2 != 0 {
        return false;
    }
    let mut ok = true;
    for (i, pair) in data.chunks_exact(2).enumerate() {
        let at = addr + i as u32 * 2;
        wr(CTRL, CTRL_PG);
        // SAFETY: `at` is inside the settings page (checked above).
        unsafe { core::ptr::write_volatile(at as *mut u16, u16::from_le_bytes([pair[0], pair[1]])) };
        ok &= wait();
        wr(CTRL, 0);
    }
    ok
}

/// Appends the settings; true when they read back intact.
pub fn save(s: &Settings) -> bool {
    if !available() {
        return false;
    }
    let (_, mut next) = Settings::latest(page());
    let record = s.encode();
    wr(KEYR, 0x4567_0123);
    wr(KEYR, 0xCDEF_89AB);
    let mut ok = true;
    if next + SETTINGS_RECORD > PAGE_LEN as usize {
        ok = erase_page();
        next = 0;
    }
    ok = ok && program(PAGE + next as u32, &record);
    wr(CTRL, CTRL_LOCK);
    ok && Settings::latest(page()).0 == Some(*s)
}
