//! Oscilloscope capture, wired as the factory firmware wires it: an 8-bit
//! ADC on PB0..PB7 clocked from PB8 (TMR4 channel 3). Up to 24 MSa/s one DMA
//! channel takes GPIOB's input byte on each TMR4 update into one ring. At
//! 48 MSa/s TMR4 runs at 48 MHz and four timers gated by it (TMR3, TMR5,
//! TMR1, TMR8) each count four of its updates, a quarter apart, and each
//! drives a DMA channel into its own ring: sample k lands in ring k % 4.
//! Relays PC4, PE4, PE5, PE6 pick the range, PC5 the coupling, and TMR14 on
//! PA7 sets the offset.

use dst_core::scope::{Cal, Scope, Timebase, CAPTURE, SEG};

use crate::hw::{modify, pa, pb, pc, pe, rd, wr};

const CRM: u32 = 0x4002_1000;
const AHBEN: u32 = CRM + 0x14;
const APB2EN: u32 = CRM + 0x18;
const APB1EN: u32 = CRM + 0x1C;
const GPIOB_IDR: u32 = 0x4001_0C08;

const TMR1: u32 = 0x4001_2C00;
const TMR3: u32 = 0x4000_0400;
const TMR4: u32 = 0x4000_0800;
const TMR5: u32 = 0x4000_0C00;
const TMR8: u32 = 0x4001_3400;
const TMR14: u32 = 0x4000_2000;
// Timer registers.
const CTRL1: u32 = 0x00;
const CTRL2: u32 = 0x04;
const SMCR: u32 = 0x08;
const DIER: u32 = 0x0C;
const EGR: u32 = 0x14;
const CCMR1: u32 = 0x18;
const CCMR2: u32 = 0x1C;
const CCER: u32 = 0x20;
const CNT: u32 = 0x24;
const PSC: u32 = 0x28;
const ARR: u32 = 0x2C;
const CCR1: u32 = 0x34;
const CCR3: u32 = 0x3C;
const BDTR: u32 = 0x44;

const DMA1: u32 = 0x4002_0000;
const DMA2: u32 = 0x4002_0400;
/// Channel n's control register; count, peripheral and memory follow.
const fn ch(dma: u32, n: u32) -> u32 {
    dma + 0x08 + 0x14 * (n - 1)
}
/// Peripheral to memory, bytes, memory increment, circular, enabled; with
/// high or very high priority.
const CCR_HIGH: u32 = 2 << 12 | 1 << 7 | 1 << 5 | 1;
const CCR_TOP: u32 = 3 << 12 | 1 << 7 | 1 << 5 | 1;

/// Flexible request numbers.
const TMR1_UP: u32 = 55;
const TMR3_UP: u32 = 71;
const TMR4_UP: u32 = 79;
const TMR5_UP: u32 = 87;
const TMR8_UP: u32 = 111;

/// The rings the DMA fills.
static mut BUF: [u8; CAPTURE] = [0; CAPTURE];

/// The four rings at 48 MSa/s: DMA channel, its timer, the timer's trigger
/// input (TMR4) and its start count, so they take turns.
const FAST: [(u32, u32, u32, u32, u32); 4] = [
    (ch(DMA1, 3), TMR3, TMR3_UP, 3, 2),
    (ch(DMA2, 2), TMR5, TMR5_UP, 2, 1),
    (ch(DMA1, 5), TMR1, TMR1_UP, 3, 0),
    (ch(DMA2, 1), TMR8, TMR8_UP, 2, 3),
];
const SINGLE: u32 = ch(DMA1, 7);

/// Relays per range: PC4, PE4, PE5, PE6, as the factory firmware sets them.
const RELAYS: [[bool; 4]; 10] = [
    [true, false, false, false],
    [true, true, false, false],
    [true, true, true, false],
    [true, false, false, true],
    [true, true, false, true],
    [false, false, false, false],
    [false, true, false, false],
    [false, false, true, false],
    [false, false, false, true],
    [false, true, false, true],
];

/// The factory calibration from its settings page.
pub fn calibration() -> Cal {
    // SAFETY: internal flash, always readable.
    let page = unsafe { core::slice::from_raw_parts(0x0800_6000 as *const u8, 0x100) };
    Cal::parse(page)
}

/// Clocks, pins, the offset PWM; the ADC clock pin is pulsed high first, as
/// the factory firmware does.
pub fn init() {
    modify(AHBEN, 0, 3);
    modify(APB1EN, 0, 1 << 1 | 1 << 2 | 1 << 3 | 1 << 8);
    modify(APB2EN, 0, 1 << 11 | 1 << 13);
    for p in [pc(4), pc(5), pe(4), pe(5), pe(6)] {
        p.output();
    }
    for n in 0..8 {
        pb(n).input();
    }
    pa(0).input();
    pb(8).set(true);
    pb(8).output();
    crate::hw::delay_us(1000);
    pb(8).set(false);
    pb(8).alternate();
    // TMR14 channel 1 on PA7: PWM of 0xFFF steps, the offset.
    wr(TMR14 + ARR, 0xFFE);
    wr(TMR14 + PSC, 0);
    wr(TMR14 + EGR, 1);
    modify(TMR14 + CCMR1, 0x7F, 0x70);
    modify(TMR14 + CCER, 0, 3);
    wr(TMR14 + CCR1, 0x834);
    modify(TMR14 + BDTR, 0, 1 << 15);
    modify(TMR14 + CTRL1, 0, 1);
    pa(7).alternate();
}

/// Range relays, coupling and offset.
pub fn front_end(s: &Scope, cal: &Cal) {
    let r = RELAYS[s.range as usize];
    for (p, on) in [pc(4), pe(4), pe(5), pe(6)].into_iter().zip(r) {
        p.set(on);
    }
    pc(5).set(s.dc);
    wr(TMR14 + CCR1, cal.offset(s) as u32);
}

/// TMR4 as the ADC clock: PWM on channel 3, its update the trigger output.
/// `inverted`: PB8 low while the counter is under `ccr` (the factory's).
fn clock(psc: u16, arr: u16, ccr: u32, inverted: bool, dma: bool) {
    wr(TMR4 + CTRL1, 0);
    wr(TMR4 + DIER, 0);
    wr(TMR4 + PSC, psc as u32);
    wr(TMR4 + ARR, arr as u32);
    modify(TMR4 + CCMR2, 0x7F, 0x60);
    modify(TMR4 + CCER, 0x300, if inverted { 0x300 } else { 0x100 });
    wr(TMR4 + CCR3, ccr);
    modify(TMR4 + BDTR, 0, 1 << 15);
    wr(TMR4 + SMCR, 0x80);
    wr(TMR4 + CTRL2, 2 << 4);
    // Loads the prescaler; nothing listens yet.
    wr(TMR4 + EGR, 1);
    wr(TMR4 + CNT, 0);
    if dma {
        wr(TMR4 + DIER, 1 << 8);
    }
}

fn dma(ccr: u32, len: usize, at: *mut u8, flags: u32) {
    wr(ccr, 0);
    wr(ccr + 4, len as u32);
    wr(ccr + 8, GPIOB_IDR);
    wr(ccr + 12, at as u32);
    wr(ccr, flags);
}

/// Starts capturing into the rings, round and round.
pub fn arm(t: &Timebase) {
    stop();
    // SAFETY: the DMA channels are off (stop above); only they write here.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    wr(DMA1 + 0x04, 0x0FFF_FFFF);
    wr(DMA2 + 0x04, 0x0FFF_FFFF);
    modify(DMA1 + 0xA4, 0, 1 << 24);
    modify(DMA2 + 0xA4, 0, 1 << 24);
    if t.fast {
        clock(0, 4, dst_core::scope::FAST_CCR3, true, false);
        modify(DMA1 + 0xA0, 0xFF << 16, TMR3_UP << 16);
        modify(DMA2 + 0xA0, 0xFF << 8, TMR5_UP << 8);
        modify(DMA1 + 0xA4, 0xFF, TMR1_UP);
        modify(DMA2 + 0xA0, 0xFF, TMR8_UP);
        for (i, &(c, tmr, _, ts, start)) in FAST.iter().enumerate() {
            dma(c, SEG, buf[i * SEG..].as_mut_ptr(), CCR_HIGH);
            wr(tmr + CTRL1, 0);
            wr(tmr + PSC, 0);
            wr(tmr + ARR, 3);
            wr(tmr + EGR, 1);
            wr(tmr + SMCR, ts << 4 | 5);
            wr(tmr + DIER, 1 << 8);
            wr(tmr + CNT, start);
        }
        for &(_, tmr, ..) in &FAST {
            wr(tmr + CTRL1, 1);
        }
    } else {
        clock(t.psc, t.arr, t.arr as u32 / 2, true, true);
        modify(DMA1 + 0xA4, 0xFF << 16, TMR4_UP << 16);
        dma(SINGLE, CAPTURE, buf.as_mut_ptr(), CCR_TOP);
    }
    wr(TMR4 + CTRL1, 1);
}

/// Stops capturing; where each ring would write next.
pub fn stop() -> [usize; 4] {
    modify(TMR4 + CTRL1, 1, 0);
    let left = |c: u32| rd(c + 4) as usize;
    let mut next = [(CAPTURE - left(SINGLE).min(CAPTURE)) % CAPTURE, 0, 0, 0];
    if rd(FAST[0].0) & 1 != 0 {
        for (i, &(c, ..)) in FAST.iter().enumerate() {
            next[i] = (SEG - left(c).min(SEG)) % SEG;
        }
    }
    for &(c, tmr, ..) in &FAST {
        wr(c, 0);
        wr(tmr + CTRL1, 0);
        wr(tmr + DIER, 0);
    }
    wr(SINGLE, 0);
    wr(TMR4 + DIER, 0);
    next
}

/// The chart recorder's columns, beside the frame buffer: off the 64 KB
/// that holds the stack.
#[link_section = ".framebuffer"]
static mut ROLL: core::mem::MaybeUninit<dst_core::scope::Roll> = core::mem::MaybeUninit::uninit();

/// A fresh chart recorder for `s`. The one before it is gone.
pub fn roll(s: &dst_core::scope::Scope) -> &'static mut dst_core::scope::Roll {
    // SAFETY: single core, no interrupts; the caller drops the reference
    // it had before calling again (one recorder at a time).
    unsafe { (*core::ptr::addr_of_mut!(ROLL)).write(dst_core::scope::Roll::new(s)) }
}

/// Where the single DMA writes next, while it runs (chart recorder).
pub fn written() -> usize {
    (CAPTURE - (rd(SINGLE + 4) as usize).min(CAPTURE)) % CAPTURE
}

/// Sample `i` of the buffer while the DMA may be writing it.
pub fn sample(i: usize) -> u8 {
    // SAFETY: in bounds; a volatile read of memory the DMA writes.
    unsafe { core::ptr::read_volatile((core::ptr::addr_of!(BUF) as *const u8).add(i % CAPTURE)) }
}

/// Time to fill the rings at 48 MSa/s, with a margin, µs.
pub const FAST_FILL_US: u32 = (CAPTURE as u32 / 48) + 20;

/// The rings to change, once stopped.
pub fn buf_mut() -> &'static mut [u8] {
    // SAFETY: only while the DMA is stopped, and no other borrow lives.
    unsafe { &mut *core::ptr::addr_of_mut!(BUF) }
}

/// The rings, once stopped.
pub fn buf() -> &'static [u8] {
    // SAFETY: read only while the DMA is stopped.
    unsafe { &*core::ptr::addr_of!(BUF) }
}
