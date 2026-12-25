//! Register-level access to the AT32F403A as wired in the DST-210.

use core::ptr::{read_volatile, write_volatile};

pub fn rd(addr: u32) -> u32 {
    // SAFETY: callers pass device register addresses only.
    unsafe { read_volatile(addr as *const u32) }
}

pub fn wr(addr: u32, v: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(addr as *mut u32, v) }
}

pub fn modify(addr: u32, clear: u32, set: u32) {
    wr(addr, rd(addr) & !clear | set);
}

const CRM: u32 = 0x4002_1000;
const CRM_CTRL: u32 = CRM;
const CRM_CFG: u32 = CRM + 0x04;
const CRM_AHBEN: u32 = CRM + 0x14;
const CRM_APB2EN: u32 = CRM + 0x18;
pub const CRM_APB1EN: u32 = CRM + 0x1C;
const CRM_BPDC: u32 = CRM + 0x20;
const CRM_MISC1: u32 = CRM + 0x30;
const CRM_MISC3: u32 = CRM + 0x54;

pub const CORE_MHZ: u32 = 240;

fn wait(addr: u32, mask: u32, want: u32) -> bool {
    (0..200_000).any(|_| rd(addr) & mask == want)
}

/// Runs the core at 240 MHz from the 8 MHz crystal. Starts from the internal
/// oscillator, because the boot loader may leave any clock setup behind.
pub fn clock_init() -> bool {
    modify(CRM_CTRL, 0, 1);
    wait(CRM_CTRL, 2, 2);
    modify(CRM_CFG, 3, 0);
    wait(CRM_CFG, 0xC, 0);
    modify(CRM_CTRL, 0x010D_0000, 0);
    wr(CRM_CFG, 0);
    wr(CRM_MISC1, 0);
    wr(CRM + 0x08, 0x009F_0000);

    modify(CRM_CTRL, 0, 1 << 16);
    if !wait(CRM_CTRL, 1 << 17, 1 << 17) {
        return false;
    }
    // PLL: crystal / 2 * 60, high output range.
    modify(CRM_CFG, 0x603F_0000, 0xE02F_0000);
    modify(CRM_MISC3, 0x3000, 0);
    modify(CRM_CTRL, 0, 1 << 24);
    if !wait(CRM_CTRL, 1 << 25, 1 << 25) {
        return false;
    }
    // AHB / 1, both APB / 2.
    modify(CRM_CFG, 0x3FF0, 0x2400);
    // Automatic step-by-step frequency switch.
    modify(CRM_MISC3, 0, 0x30);
    modify(CRM_CFG, 3, 2);
    let ok = wait(CRM_CFG, 0xC, 8);
    modify(CRM_MISC3, 0x30, 0);
    ok
}

#[derive(Clone, Copy)]
pub struct Pin(u32, u32);

pub const fn pa(n: u32) -> Pin {
    Pin(0x4001_0800, n)
}
pub const fn pb(n: u32) -> Pin {
    Pin(0x4001_0C00, n)
}
pub const fn pc(n: u32) -> Pin {
    Pin(0x4001_1000, n)
}
pub const fn pd(n: u32) -> Pin {
    Pin(0x4001_1400, n)
}
pub const fn pe(n: u32) -> Pin {
    Pin(0x4001_1800, n)
}

impl Pin {
    fn config(self, nibble: u32) {
        let shift = (self.1 % 8) * 4;
        modify(self.0 + self.1 / 8 * 4, 0xF << shift, nibble << shift);
    }
    pub fn analog(self) {
        self.config(0);
    }
    pub fn output(self) {
        self.config(1);
    }
    pub fn alternate(self) {
        self.config(9);
    }
    pub fn input(self) {
        self.config(4);
    }
    pub fn input_pullup(self) {
        self.set(true);
        self.config(8);
    }
    pub fn set(self, high: bool) {
        wr(self.0 + if high { 0x10 } else { 0x14 }, 1 << self.1);
    }
    pub fn high(self) -> bool {
        rd(self.0 + 0x08) >> self.1 & 1 != 0
    }
}

/// Keeps the device powered; low switches it off.
pub const POWER_HOLD: Pin = pa(3);
/// Low while pressed.
pub const POWER_KEY: Pin = pa(6);
/// Low while a charger is connected.
const CHARGER: Pin = pe(2);
const DMM_POWER: Pin = pb(12);

pub fn charger_present() -> bool {
    !CHARGER.high()
}

const DWT_CYCCNT: u32 = 0xE000_1004;

pub fn cycles() -> u32 {
    rd(DWT_CYCCNT)
}

pub fn delay_us(us: u32) {
    let start = cycles();
    while cycles().wrapping_sub(start) < us * CORE_MHZ {}
}

pub fn delay_ms(ms: u32) {
    for _ in 0..ms {
        delay_us(1000);
        watchdog_feed();
    }
}

/// Millisecond clock. Must be polled at least every 17 seconds.
pub struct Clock {
    last: u32,
    rest: u32,
    ms: u32,
}

impl Clock {
    pub fn new() -> Self {
        Clock { last: cycles(), rest: 0, ms: 0 }
    }
    pub fn now(&mut self) -> u32 {
        let c = cycles();
        self.rest += c.wrapping_sub(self.last);
        self.last = c;
        self.ms = self.ms.wrapping_add(self.rest / (CORE_MHZ * 1000));
        self.rest %= CORE_MHZ * 1000;
        self.ms
    }
}

const WDT: u32 = 0x4000_3000;

/// Resets the chip if the main loop stalls for about two seconds.
pub fn watchdog_start() {
    wr(WDT, 0x5555);
    wr(WDT + 4, 4);
    wr(WDT + 8, 0x4E1);
    wr(WDT, 0xAAAA);
    wr(WDT, 0xCCCC);
}

pub fn watchdog_feed() {
    wr(WDT, 0xAAAA);
}

pub fn power_off() -> ! {
    backlight(0);
    buzzer(false);
    DMM_POWER.set(false);
    POWER_HOLD.set(false);
    // With a charger attached the supply stays up: reset into the charging
    // screen once the key is released.
    while !POWER_KEY.high() {
        watchdog_feed();
    }
    delay_ms(300);
    cortex_m::peripheral::SCB::sys_reset()
}

/// Pins and clocks needed to stay alive; safe to call first.
pub fn early_init() {
    // DWT cycle counter.
    modify(0xE000_EDFC, 0, 1 << 24);
    modify(0xE000_1000, 0, 1);
    // IOMUX, GPIOA..E, ADC1, USART1, TMR9, TMR11.
    modify(CRM_APB2EN, 0, 0x0028_427D);
    // DMA1, EXMC.
    modify(CRM_AHBEN, 0, 0x101);
    // Battery-powered domain and power interface, to free PC13..PC15.
    modify(CRM_APB1EN, 0, 0x1800_0000);
    POWER_KEY.input_pullup();
    CHARGER.input_pullup();
}

const CHARGE_DONE: Pin = pe(3);

/// The factory firmware mirrors both charger signals to PC0 and PC2 and keeps
/// PC1 high; most likely these are the charge indicators.
pub fn charge_signals() {
    pc(0).set(CHARGER.high());
    pc(1).set(true);
    pc(2).set(CHARGE_DONE.high());
}

pub fn board_init() {
    // Write access to the battery-powered domain: 32 kHz oscillator off.
    modify(0x4000_7000, 0, 0x100);
    modify(0x4000_6C30, 1, 0);
    modify(CRM_BPDC, 5, 0);
    modify(0x4000_7000, 0x100, 0);
    // JTAG off, SWD stays; EXMC without NADV.
    modify(0x4001_0030, 0x0007_0000, 0x0802_0000);

    for p in KEYS {
        p.input_pullup();
    }
    pa(15).input_pullup();
    CHARGE_DONE.input_pullup();
    charge_signals();
    (0..3).for_each(|n| pc(n).output());
    // Oscilloscope front end: factory default range, relays released.
    for p in [pc(4), pc(5), pe(4), pe(5), pe(6)] {
        p.set(false);
        p.output();
    }
    // The boot loader may leave USB running: reset it to detach from the PC.
    modify(CRM + 0x10, 0, 1 << 23);
    modify(CRM + 0x10, 1 << 23, 0);
    beep_input_init();
    adc_init();
    pwm_init();
    uart_init();
    DMM_POWER.set(true);
    DMM_POWER.output();
}

// ---- USB ------------------------------------------------------------------

/// Clocks the USB peripheral as the factory firmware does: from the 48 MHz
/// internal oscillator, trimmed by the ACC unit to the host's frame clock.
pub fn usb_enable() {
    const ACC: u32 = 0x4001_5800;
    modify(CRM_MISC1, 0, 1 << 25);
    modify(CRM_MISC3, 0, 0x300);
    modify(CRM_APB2EN, 0, 1 << 22);
    wr(ACC + 0x0C, 0x1F2C);
    wr(ACC + 0x10, 8000);
    wr(ACC + 0x14, 0x1F54);
    modify(ACC + 0x04, 0, 2);
    modify(ACC + 0x04, 0, 1);
    modify(CRM_APB1EN, 0, 1 << 23);
    modify(CRM + 0x10, 0, 1 << 23);
    modify(CRM + 0x10, 1 << 23, 0);
}

/// Start-of-frame events on, as the factory firmware: the ACC unit trims the
/// 48 MHz oscillator by them.
pub fn usb_sof_on() {
    modify(0x4000_5C40, 0, 1 << 9);
}

/// USB and ACC registers for the diagnostics line.
pub fn usb_regs() -> [u32; 6] {
    [0x4000_5C4C, 0x4000_5C48, 0x4000_5C40, 0x4000_5C44, 0x4000_5C00, 0x4001_5800].map(|a| rd(a) & 0xFFFF)
}

pub fn acc_trim() -> u32 {
    rd(0x4001_5808) & 0xFFFF
}

/// The internal D+ pull-up: the host sees the device only while it is on.
pub fn usb_connect(on: bool) {
    modify(0x4000_5C60, 2, if on { 0 } else { 2 });
}

// ---- continuity signal ----------------------------------------------------

const EXINT: u32 = 0x4001_0400;

/// PA8 pulses while the multimeter chip wants to beep. The factory firmware
/// sounds the buzzer on its rising edges (EXINT line 8). Here the pending flag
/// is polled; the interrupt itself stays disabled in the NVIC.
fn beep_input_init() {
    pa(8).input_pullup();
    modify(0x4001_0010, 0xF, 0); // EXINT line 8 <- port A
    modify(EXINT + 0x0C, 1 << 8, 0); // no falling edge
    modify(EXINT + 0x08, 0, 1 << 8); // rising edge
    modify(EXINT, 0, 1 << 8);
    wr(EXINT + 0x14, 1 << 8);
}

/// True once per rising edge on PA8 since the last call.
pub fn chip_beep_edge() -> bool {
    let hit = rd(EXINT + 0x14) & (1 << 8) != 0;
    if hit {
        wr(EXINT + 0x14, 1 << 8);
    }
    hit
}

// ---- keys and knob ------------------------------------------------------

/// Order matches `Keys` in main.
pub const KEYS: [Pin; 9] =
    [pb(14), pb(15), pd(12), pd(13), pc(6), pc(7), pc(8), pc(9), POWER_KEY];

/// Knob position 1..=10, or 0 while it is between positions.
pub fn knob() -> u8 {
    let rows = [pa(1), pb(13), pd(3)];
    let cols = [pc(13), pc(14), pc(15)];
    cols.iter().for_each(|p| p.input_pullup());
    for p in rows {
        p.set(false);
        p.output();
    }
    delay_us(5);
    let first = !pa(15).high();
    let col = cols.iter().position(|p| !p.high());
    rows.iter().for_each(|p| p.input_pullup());
    for p in cols {
        p.set(false);
        p.output();
    }
    delay_us(5);
    let row = rows.iter().position(|p| !p.high());
    cols.iter().for_each(|p| p.input_pullup());
    if first {
        return 1;
    }
    match (row, col) {
        (Some(r), Some(c)) => [[7, 8, 4], [10, 5, 2], [9, 6, 3]][r][c],
        _ => 0,
    }
}

// ---- battery ------------------------------------------------------------

const ADC: u32 = 0x4001_2400;

fn adc_init() {
    // PC3, clock APB2 / 6 = 20 MHz.
    pc(3).analog();
    modify(CRM_CFG, 0x1000_C000, 0x8000);
    modify(ADC + 0x04, 0x000F_0000, 0x100);
    modify(ADC + 0x08, 0x0200_0800, 0x001E_0002);
    modify(ADC + 0x2C, 0x00F0_0000, 0);
    modify(ADC + 0x0C, 0, 0xE00);
    modify(ADC + 0x34, 0x1F, 13);
    modify(ADC + 0x08, 0, 1);
    delay_us(10);
    modify(ADC + 0x08, 0, 8);
    wait(ADC + 0x08, 8, 0);
    modify(ADC + 0x08, 0, 4);
    wait(ADC + 0x08, 4, 0);
}

/// Samples ADC channel `ch` into `buf`, one every `dt` clock cycles (at least
/// one conversion, about 2 us); returns the time it took, cycles. The battery
/// channel is put back afterwards.
pub fn adc_burst(ch: u32, buf: &mut [u16], dt: u32) -> u32 {
    // Channels 0..9 in SMPR2: 28.5 cycles, enough for the DAC output.
    modify(ADC + 0x10, 7 << (3 * ch), 3 << (3 * ch));
    adc_channel(ch);
    let start = cycles();
    for (i, v) in buf.iter_mut().enumerate() {
        while cycles().wrapping_sub(start) < i as u32 * dt {}
        modify(ADC + 0x08, 0, 1 << 22);
        wait(ADC, 2, 2);
        *v = (rd(ADC + 0x4C) & 0xFFF) as u16;
    }
    let took = cycles().wrapping_sub(start);
    adc_channel(13);
    took
}

/// Switches the converter to channel `ch`. It converts without pause, so the
/// result ready now and the one under way may still be the old channel's:
/// both are dropped.
fn adc_channel(ch: u32) {
    modify(ADC + 0x34, 0x1F, ch);
    for _ in 0..2 {
        let _ = rd(ADC + 0x4C);
        modify(ADC + 0x08, 0, 1 << 22);
        wait(ADC, 2, 2);
    }
    let _ = rd(ADC + 0x4C);
}

pub fn battery_mv() -> u32 {
    let mut sum = 0;
    for _ in 0..16 {
        modify(ADC + 0x08, 0, 1 << 22);
        wait(ADC, 2, 2);
        sum += rd(ADC + 0x4C) & 0xFFF;
    }
    // The divider halves the battery voltage.
    sum * 6600 / 4096 / 16
}

// ---- backlight and buzzer ----------------------------------------------

const TMR9: u32 = 0x4001_4C00;
const TMR11: u32 = 0x4001_5400;

fn pwm_init() {
    for (t, prescaler) in [(TMR9, 2399), (TMR11, 1089)] {
        wr(t + 0x2C, 99);
        wr(t + 0x28, prescaler);
        wr(t + 0x34, 0);
        wr(t + 0x14, 1);
        // PWM mode B with inverted output, as the factory firmware: the pin
        // is high for `CCR` counts out of 100.
        modify(t + 0x04, 0, 0x100);
        modify(t + 0x18, 0, 0x70);
        modify(t + 0x20, 0, 3);
        modify(t + 0x44, 0, 0x8000);
        modify(t, 0, 1);
    }
    pa(2).alternate();
    pb(9).alternate();
}

pub fn backlight(percent: u32) {
    wr(TMR9 + 0x34, percent);
}

pub fn buzzer(on: bool) {
    buzzer_duty(if on { 20 } else { 0 });
}

/// Buzzer PWM duty, percent; 0 is silent, 50 is loudest.
pub fn buzzer_duty(duty: u32) {
    wr(TMR11 + 0x34, duty.min(50));
}

// ---- multimeter UART ----------------------------------------------------

const USART1: u32 = 0x4001_3800;
const DMA1_CH4: u32 = 0x4002_0044;
/// Receive channel: 5 is the scope's at 48 MSa/s, so 6 by flexible mapping.
const DMA1_RX: u32 = 0x4002_006C;
/// Flexible request numbers of USART1.
const USART1_RX: u32 = 25;
const USART1_TX: u32 = 26;
/// Room for ~1 s of multimeter data, longer than any flash write pause.
const RX_LEN: usize = 1024;

static mut RX: [u8; RX_LEN] = [0; RX_LEN];
static mut TX: [u8; 10] = [0; 10];

fn uart_init() {
    pa(9).alternate();
    pa(10).input_pullup();
    wr(USART1 + 0x08, 120_000_000 / 9600);
    wr(USART1 + 0x10, 0);
    wr(USART1 + 0x14, 0xC0);
    // Flexible DMA mapping (both controllers alike, as the chip wants):
    // transmit on channel 4, receive on 6.
    modify(0x4002_00A0, 0xFF << 24, USART1_TX << 24);
    modify(0x4002_00A4, 0xFF << 8, 1 << 24 | USART1_RX << 8);
    modify(0x4002_04A4, 0, 1 << 24);
    // Received bytes go to a ring by DMA, so drawing never loses any.
    wr(DMA1_RX, 0);
    wr(DMA1_RX + 4, RX_LEN as u32);
    wr(DMA1_RX + 8, USART1 + 4);
    wr(DMA1_RX + 12, (&raw const RX) as u32);
    wr(DMA1_RX, 0xA1);
    wr(USART1 + 0x0C, 0x200C);
}

pub struct Uart {
    tail: usize,
}

impl Uart {
    pub fn new() -> Self {
        Uart { tail: 0 }
    }

    pub fn read(&mut self) -> Option<u8> {
        let head = (RX_LEN - (rd(DMA1_RX + 4) as usize).min(RX_LEN)) % RX_LEN;
        if head == self.tail {
            return None;
        }
        // SAFETY: index is in range; only the DMA writes to the ring.
        let b = unsafe { read_volatile((&raw const RX).cast::<u8>().add(self.tail)) };
        self.tail = (self.tail + 1) % RX_LEN;
        Some(b)
    }

    /// Sends without gaps and without waiting. Commands are repeated until
    /// confirmed, so one cut short by the next is not lost.
    pub fn send(&mut self, cmd: [u8; 10]) {
        wr(DMA1_CH4, 0);
        // SAFETY: the channel that reads the buffer has just been stopped.
        unsafe { write_volatile(&raw mut TX, cmd) };
        wr(DMA1_CH4 + 4, cmd.len() as u32);
        wr(DMA1_CH4 + 8, USART1 + 4);
        wr(DMA1_CH4 + 12, (&raw const TX) as u32);
        cortex_m::asm::dmb();
        wr(DMA1_CH4, 0x91);
    }
}
