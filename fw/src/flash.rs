//! External SPI NOR flash: SPI3 on PC10 (SCK), PC11 (MISO), PC12 (MOSI),
//! chip select PD2, as the factory firmware wires it.
//!
//! Reading is free; writing is limited to disk 2 without its boot sector
//! (`WRITABLE`). There is no chip erase and no status-register write.

use crate::hw::{modify, pc, pd, rd, wr, Pin, CRM_APB1EN};

const SPI3: u32 = 0x4000_3C00;
const CS: Pin = pd(2);
/// Polls per byte before giving up (no chip, no clock).
const PATIENCE: u32 = 10_000;

pub fn init() {
    modify(CRM_APB1EN, 0, 1 << 15);
    // SPI3 on PC10..PC12, the factory setting.
    modify(0x4001_0028, 0xF << 24, 3 << 24);
    CS.set(true);
    CS.output();
    pc(10).alternate();
    pc(12).alternate();
    pc(11).input_pullup();
    // Master, clock / 8, mode 3, MSB first, 8 bits, software chip select.
    wr(SPI3, 1 << 9 | 1 << 8 | 2 << 3 | 1 << 2 | 1 << 1 | 1);
    modify(SPI3, 0, 1 << 6);
}

fn wait(bit: u32) -> bool {
    (0..PATIENCE).any(|_| rd(SPI3 + 0x08) & bit != 0)
}

fn xfer(b: u8) -> u8 {
    if !wait(2) {
        return 0xFF;
    }
    wr(SPI3 + 0x0C, b as u32);
    if !wait(1) {
        return 0xFF;
    }
    rd(SPI3 + 0x0C) as u8
}

/// Ends a command. The chip needs chip select high for 50 ns after write
/// enable, erase or program (W25Q64 tSHSL2), or it takes the next command as
/// part of this one and ignores both; at 240 MHz the next one starts sooner.
fn deselect() {
    let _ = (0..PATIENCE).any(|_| rd(SPI3 + 0x08) & 1 << 7 == 0);
    CS.set(true);
    crate::hw::delay_us(1);
}

fn command(cmd: u8, addr: Option<u32>, out: &mut [u8]) {
    CS.set(false);
    xfer(cmd);
    if let Some(a) = addr {
        for shift in [16, 8, 0] {
            xfer((a >> shift) as u8);
        }
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = xfer(0xFF);
        if i % 1024 == 1023 {
            crate::hw::watchdog_feed();
        }
    }
    deselect();
}

/// Manufacturer, memory type, capacity (2^n bytes).
pub fn jedec_id() -> [u8; 3] {
    let mut id = [0; 3];
    command(0x9F, None, &mut id);
    id
}

pub fn read(addr: u32, buf: &mut [u8]) {
    command(0x03, Some(addr), buf);
}

// ---- writing ----------------------------------------------------------------

pub use dst_core::app::{Stage, WriteDiag};
//
// Only the factory user disk may change, and never its boot sector: every
// erase and program checks its address against `WRITABLE` first.

/// Disk 2 without its boot sector.
pub const WRITABLE: core::ops::Range<u32> = 0x1000..0x50_0000;
const SECTOR: u32 = 4096;
const PAGE: u32 = 256;

fn status() -> u8 {
    let mut s = [0u8];
    command(0x05, None, &mut s);
    s[0]
}

/// Waits until the chip is not busy, up to `ms`; the time it took, in ms.
fn ready(ms: u32) -> Option<u32> {
    let start = crate::hw::cycles();
    loop {
        let spent = crate::hw::cycles().wrapping_sub(start) / (1000 * crate::hw::CORE_MHZ);
        if status() & 1 == 0 {
            return Some(spent);
        }
        crate::hw::watchdog_feed();
        if spent > ms {
            return None;
        }
    }
}

/// Write enable; false when the chip does not report it (status bit 1).
fn write_enable(diag: &mut WriteDiag) -> bool {
    command(0x06, None, &mut []);
    diag.status = status();
    diag.status & 2 != 0
}

fn program_page(addr: u32, data: &[u8]) {
    CS.set(false);
    xfer(0x02);
    for shift in [16, 8, 0] {
        xfer((addr >> shift) as u8);
    }
    for &b in data {
        xfer(b);
    }
    deselect();
}

/// Erases and writes one 4 KB sector of `WRITABLE`, then reads it back.
/// Each step is checked; `diag` says where it stopped.
pub fn write_sector(addr: u32, data: &[u8; 4096], diag: &mut WriteDiag) -> bool {
    diag.writes += 1;
    let fail = |diag: &mut WriteDiag, stage: Stage| {
        diag.failed += 1;
        diag.stage = stage;
        diag.addr = addr;
        false
    };
    if addr % SECTOR != 0 || !WRITABLE.contains(&addr) {
        return fail(diag, Stage::Address);
    }
    if !write_enable(diag) {
        // Nothing has changed on the chip yet.
        return fail(diag, Stage::EraseEnable);
    }
    command(0x20, Some(addr), &mut []);
    let Some(ms) = ready(1000) else { return fail(diag, Stage::EraseTimeout) };
    diag.erase_ms = ms as u16;
    let mut back = [0u8; PAGE as usize];
    for i in 0..SECTOR / PAGE {
        read(addr + i * PAGE, &mut back);
        if back.iter().any(|&b| b != 0xFF) {
            return fail(diag, Stage::NotErased);
        }
    }
    for (i, page) in data.chunks_exact(PAGE as usize).enumerate() {
        if page.iter().all(|&b| b == 0xFF) {
            continue;
        }
        if !write_enable(diag) {
            diag.page = i as u8;
            return fail(diag, Stage::ProgramEnable);
        }
        program_page(addr + i as u32 * PAGE, page);
        if ready(20).is_none() {
            diag.page = i as u8;
            return fail(diag, Stage::ProgramTimeout);
        }
    }
    for (i, page) in data.chunks_exact(PAGE as usize).enumerate() {
        read(addr + i as u32 * PAGE, &mut back);
        if let Some(k) = (0..back.len()).find(|&k| back[k] != page[k]) {
            diag.page = i as u8;
            (diag.got, diag.want) = (back[k], page[k]);
            return fail(diag, Stage::Verify);
        }
    }
    true
}
