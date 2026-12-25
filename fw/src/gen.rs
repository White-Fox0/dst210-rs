//! Generator output: DAC1 on PA4, stepped by TMR6 through DMA2 channel 3,
//! wired as the factory firmware wires it. A square wave also has DMA2
//! channel 4 reload the timer on each update with the length of the next
//! level, so its duty is exact to one timer tick.

use dst_core::gen::{dac, fill, plan, pwm, rate, sweep_points, Gen, Sweep, Wave, MAX_POINTS};

use crate::hw::{modify, wr};

const CRM: u32 = 0x4002_1000;
const CRM_AHBEN: u32 = CRM + 0x14;
const GPIOA_CFGLR: u32 = 0x4001_0800;
const TMR6: u32 = 0x4000_1000;
const DAC: u32 = 0x4000_7400;
const DAC_DHR12R1: u32 = DAC + 0x08;
const DMA2: u32 = 0x4002_0400;
/// Channel 3 registers: control, count, peripheral and memory address.
const CH3: u32 = DMA2 + 0x30;
/// Channel 4: the timer's reload, for an exact square wave.
const CH4: u32 = DMA2 + 0x44;
/// TMR6 update request in the flexible mapping table.
const TMR6_UP: u32 = 95;
const TMR6_IDEN: u32 = TMR6 + 0x0C;
const TMR6_ARR: u32 = TMR6 + 0x2C;
/// Memory to register, 16-bit memory, 32-bit register, circular, enabled.
const CCR_TO_REG: u32 = 1 << 10 | 2 << 8 | 1 << 7 | 1 << 5 | 1 << 4 | 1;
/// Flexible request mapping: channel 3 takes request 5 (DAC1).
const DMA2_SRC_SEL0: u32 = DMA2 + 0xA0;
const DMA2_SRC_SEL1: u32 = DMA2 + 0xA4;

/// One period of levels; DMA reads it round and round.
static mut TABLE: [u16; MAX_POINTS] = [0; MAX_POINTS];
/// Timer reloads for the high and the low part of an exact square wave.
static mut RELOADS: [u16; 2] = [0; 2];
/// Table points of a running sweep (0: no sweep), and the last timer setting.
static mut SWEEP: (u16, (u16, u16)) = (0, (0, 0));

/// Level DAC2 (PA5) holds, as the factory firmware sets it at start and on
/// entering its generator: a reference for the analog stages, about 3.15 V.
const DAC2_LEVEL: u32 = 0xF46;

/// Clocks, the pins and the DAC: DAC2 at its reference level, output at 0 V.
pub fn init() {
    modify(CRM_AHBEN, 0, 1 << 1);
    modify(crate::hw::CRM_APB1EN, 0, 1 << 4 | 1 << 29);
    // PA4 and PA5 analog.
    modify(GPIOA_CFGLR, 0xFF << 16, 0);
    // DAC2: software trigger, buffer off, enabled; then its level.
    modify(DAC, 0xFFFF << 16, (0x38 | 1 << 2 | 2 | 1) << 16);
    wr(DAC + 0x14, DAC2_LEVEL);
    modify(DAC + 0x04, 0, 2);
    stop();
}

/// Output held at 0 V: timer and DMA stopped, DAC set by software.
pub fn stop() {
    modify(TMR6, 1, 0);
    modify(TMR6_IDEN, 1 << 8, 0);
    modify(CH3, 1, 0);
    modify(CH4, 1, 0);
    modify(DAC_DHR12R1, 0xFFF, 0);
    // DAC1 (the low half of the control register): software trigger, buffer
    // off, enabled. DAC2 in the high half stays as it is.
    modify(DAC, 0xFFFF, 0x38 | 2 | 1);
    modify(DAC + 0x04, 0, 1);
}

/// Measures the output on PA4 (ADC channel 4) for a few periods of `g`, at
/// most about 40 ms.
pub fn measure(g: &Gen) -> dst_core::gen::Measured {
    let mut buf = [0u16; 2000];
    let mhz = g.dhz.max(1) as u64 * 100;
    // About 20 periods over the burst, no faster than the ADC.
    let dt_ns = (20_000_000_000_000 / (mhz * buf.len() as u64)).clamp(2_000, 20_000);
    let dt = (dt_ns * crate::hw::CORE_MHZ as u64 / 1000) as u32;
    let took = crate::hw::adc_burst(4, &mut buf, dt);
    let real_dt_ns = took as u64 * 1000 / crate::hw::CORE_MHZ as u64 / buf.len() as u64;
    crate::hw::watchdog_feed();
    dst_core::gen::measure(&buf, real_dt_ns.max(1))
}

/// One sample of the output, for slow signals.
pub fn sample() -> u16 {
    let mut v = [0u16; 1];
    crate::hw::adc_burst(4, &mut v, 0);
    v[0]
}

/// Puts out `g`, or 0 V when `on` is false; sweeping if `sweep` is on.
pub fn apply(on: bool, g: &Gen, sweep: &Sweep) {
    stop();
    // SAFETY: single-threaded; the DMA channels are off (stop above), so
    // nothing else reads these.
    let (table, reloads, state) = unsafe {
        (&mut *core::ptr::addr_of_mut!(TABLE), &mut *core::ptr::addr_of_mut!(RELOADS), &mut *core::ptr::addr_of_mut!(SWEEP))
    };
    state.0 = 0;
    if !on {
        return;
    }
    let exact = g.wave == Wave::Square && !sweep.on();
    let (points, psc, arr) = if sweep.on() && g.wave != Wave::Dc {
        let n = sweep_points(g.dhz, sweep.to_dhz);
        fill(table, n as usize, g);
        let (psc, arr) = rate(n, g.dhz);
        *state = (n, (psc, arr));
        (n, psc, arr)
    } else if exact {
        let p = pwm(g.dhz, g.duty);
        let (lo, hi) = g.levels();
        (table[0], table[1]) = (dac(hi as f32), dac(lo as f32));
        *reloads = [p.high - 1, p.low - 1];
        (2, p.psc, reloads[1])
    } else {
        let p = plan(g.dhz);
        fill(table, p.points as usize, g);
        (p.points, p.psc, p.arr)
    };
    // Timer first, before anything listens to it: the update event loads
    // the prescaler and the first reload.
    wr(TMR6 + 0x28, psc as u32);
    wr(TMR6_ARR, arr as u32);
    wr(TMR6 + 0x04, 2 << 4);
    wr(TMR6 + 0x14, 1);
    wr(TMR6 + 0x10, 0);
    // The DAC starts on the table's last level, the timer on its length, so
    // each DMA channel then fetches point 0 at the first update, in step.
    modify(DAC_DHR12R1, 0xFFF, table[points as usize - 1] as u32);
    wr(DMA2 + 0x04, 0xFF << 8);
    modify(DMA2_SRC_SEL1, 0, 1 << 24);
    wr(CH3 + 0x04, points as u32);
    wr(CH3 + 0x08, DAC_DHR12R1);
    wr(CH3 + 0x0C, table.as_ptr() as u32);
    modify(DMA2_SRC_SEL0, 0xFF << 16, 5 << 16);
    wr(CH3, CCR_TO_REG);
    if exact {
        wr(CH4 + 0x04, 2);
        wr(CH4 + 0x08, TMR6_ARR);
        wr(CH4 + 0x0C, reloads.as_ptr() as u32);
        modify(DMA2_SRC_SEL0, 0xFF << 24, TMR6_UP << 24);
        wr(CH4, CCR_TO_REG);
        modify(TMR6_IDEN, 0, 1 << 8);
    }
    // DAC1: trigger from TMR6, buffer off, DMA requests.
    modify(DAC, 0xFFFF, 1 << 12 | 1 << 2 | 2 | 1);
    // Count from 0, reloads buffered.
    wr(TMR6 + 0x24, 0);
    wr(TMR6, 1 << 7 | 1);
}

/// Moves a running sweep on to where it is `ms` after its start; returns
/// the frequency, 0.1 Hz.
pub fn sweep_step(g: &Gen, sweep: &Sweep, ms: u32) -> Option<u32> {
    // SAFETY: single-threaded.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(SWEEP) };
    if state.0 == 0 {
        return None;
    }
    let dhz = sweep.dhz_at(g.dhz, ms);
    let r = rate(state.0, dhz);
    if r != state.1 {
        // Both buffered: they take effect together at the next update.
        state.1 = r;
        wr(TMR6 + 0x28, r.0 as u32);
        wr(TMR6_ARR, r.1 as u32);
    }
    Some(dhz)
}
