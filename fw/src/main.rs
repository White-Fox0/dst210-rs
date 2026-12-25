//! Open firmware for the FNIRSI DST-210.
//!
//! The factory boot loader stays in place and starts first, so the firmware
//! can always be replaced over USB. Nothing here writes to flash memory.
#![no_std]
#![no_main]

mod files;
mod flash;
mod gen;
mod hw;
mod lcd;
mod scope;
mod store;
mod usb;

use core::panic::PanicInfo;
use dst_core::app::{App, Key, Screen};
use dst_core::{storage, ui};
use embedded_graphics::{pixelcolor::Rgb565, prelude::*};

const KEYS: [Key; 9] = [
    Key::Mode,
    Key::Hold,
    Key::Live,
    Key::Enter,
    Key::Up,
    Key::Left,
    Key::Right,
    Key::Down,
    Key::Power,
];

// The boot loader may leave interrupts pending; none are used here.
core::arch::global_asm!(
    ".global __pre_init",
    ".type __pre_init,%function",
    ".thumb_func",
    "__pre_init:",
    "cpsid i",
    "bx lr",
);

/// A stopped main loop is ended by the watchdog.
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        cortex_m::asm::nop();
    }
}

fn percent(mv: u32) -> u8 {
    const STEPS: [(u32, u8); 10] = [
        (4060, 100),
        (3980, 90),
        (3920, 80),
        (3870, 70),
        (3820, 60),
        (3790, 50),
        (3770, 40),
        (3740, 30),
        (3680, 15),
        (3450, 0),
    ];
    let mut above = STEPS[0];
    if mv >= above.0 {
        return 100;
    }
    for s in STEPS {
        if mv >= s.0 {
            return s.1 + ((mv - s.0) * (above.1 - s.1) as u32 / (above.0 - s.0)) as u8;
        }
        above = s;
    }
    0
}

/// Switches off, closing a running log and keeping changed settings first.
fn shutdown(app: &mut App, saved: dst_core::app::Settings) -> ! {
    if app.log.is_some() {
        let job = dst_core::app::Job::StopLog;
        let mut diag = app.write_diag;
        let result = files::run(job, app, &mut diag);
        app.job_done(job, result, 0);
    }
    app.before_off();
    if app.settings != saved {
        store::save(&app.settings);
    }
    hw::power_off()
}

/// Restarts with the keys still held, so the boot loader opens its update screen.
fn restart_into_loader() -> ! {
    hw::backlight(0);
    hw::buzzer(false);
    cortex_m::peripheral::SCB::sys_reset()
}

/// The logo for about three seconds. A key other than MODE and power skips it
/// (that press does nothing else: the keyboard ignores keys already down);
/// MODE skips it when let go, and MODE + power held opens the boot loader.
fn logo(frame: &mut lcd::Frame, brightness: u8) {
    let _ = ui::draw_logo(frame);
    frame.flush();
    hw::backlight(brightness as u32);
    let down = |i: usize| !hw::KEYS[i].high();
    let (mut ms, mut both, mut mode) = (0u32, 0u32, false);
    loop {
        hw::delay_ms(10);
        hw::watchdog_feed();
        ms += 10;
        both = if down(0) && down(8) { both + 10 } else { 0 };
        if both >= 500 {
            restart_into_loader();
        }
        if (1..8).any(down) || (mode && !down(0)) || (ms >= 3000 && !down(0)) {
            return;
        }
        mode |= down(0);
    }
}

/// Off, but running from the charger. Returns when the power key is pressed.
fn charging(frame: &mut lcd::Frame) {
    let mut shown = None;
    let mut both = 0;
    while hw::POWER_KEY.high() || !hw::KEYS[0].high() {
        both = if !hw::POWER_KEY.high() { both + 1 } else { 0 };
        if both >= 20 {
            restart_into_loader();
        }
        if !hw::charger_present() {
            hw::power_off();
        }
        hw::charge_signals();
        let level = percent(hw::battery_mv());
        if shown != Some(level) {
            shown = Some(level);
            let _ = ui::draw_charging(frame, level);
            frame.flush();
            hw::backlight(40);
        }
        hw::delay_ms(50);
    }
}

/// Debounced keys with long-press detection, polled about every 10 ms.
/// Times count in milliseconds, not polls: a busy main loop (the scope
/// drawing, a spectrum) polls less often and must not stretch them.
struct Keyboard {
    /// How long each key has been down, ms (saturating).
    held: [u16; 9],
    /// How long since each was let go, ms (saturating).
    up: [u16; 9],
}

impl Keyboard {
    /// At start every key counts as long held: one down then fires nothing.
    const IDLE: u16 = u16::MAX;
    const LONG: u16 = 700;
    /// Arrows that repeat start sooner, then every 50 ms.
    const LONG_ARROW: u16 = 300;
    const REPEAT: u16 = 50;
    /// Contacts bounce for a few ms when let go: down again sooner than
    /// this is still the same press ending. A press seen at all counts (a
    /// busy loop may see a short one only once).
    const BOUNCE: u16 = 30;

    /// MODE and power held together: the boot loader's update key combination.
    fn update_requested(&self) -> bool {
        self.held[0] >= 500 && self.held[8] >= 500 && self.held[8] < Self::LONG
    }

    /// `dt`: ms since the last poll. `updown`: UP and DOWN repeat as well
    /// (screens where holding them moves something; elsewhere a long UP
    /// means once).
    fn poll(&mut self, dt: u32, updown: bool, mut event: impl FnMut(Key, bool)) {
        let dt = dt.min(u16::MAX as u32) as u16;
        for (((pin, key), held), up) in hw::KEYS.iter().zip(KEYS).zip(&mut self.held).zip(&mut self.up) {
            let repeats = matches!(key, Key::Left | Key::Right) || (updown && matches!(key, Key::Up | Key::Down));
            let long = if repeats { Self::LONG_ARROW } else { Self::LONG };
            if pin.high() {
                if (1..long).contains(held) {
                    event(key, false);
                    *up = 0;
                } else if *held != 0 {
                    *up = 0;
                } else {
                    *up = up.saturating_add(dt);
                }
                *held = 0;
            } else if *held == 0 && *up < Self::BOUNCE {
                // A bounce after letting go.
                *up = up.saturating_add(dt);
            } else if *held != Self::IDLE {
                // The first poll that sees it down counts one poll's worth.
                let before = *held;
                *held = held.saturating_add(if before == 0 { 10 } else { dt }).min(Self::IDLE - 1);
                let ticks = |h: u16| (h - long) / Self::REPEAT;
                if before < long && *held >= long {
                    event(key, true);
                } else if repeats && before >= long && ticks(*held) != ticks(before) {
                    event(key, true);
                }
            }
        }
    }
}

/// How long the buzzer keeps sounding after the chip's last beep edge.
const BEEP_HOLD_MS: u32 = 60;
/// Key click length.
const CLICK_MS: u32 = 15;

#[cortex_m_rt::entry]
fn main() -> ! {
    hw::early_init();
    let powered_on = !hw::POWER_KEY.high();
    if powered_on {
        hw::POWER_HOLD.set(true);
        hw::POWER_HOLD.output();
    }
    hw::watchdog_start();
    let clock_ok = hw::clock_init();
    hw::board_init();
    flash::init();
    gen::init();
    scope::init();
    let cal = scope::calibration();
    lcd::init();
    // SAFETY: called once.
    let frame = unsafe { lcd::Frame::take() };
    let (true, Some(mut frame)) = (clock_ok, frame) else {
        // Red screen: unexpected hardware. Only the power key works.
        lcd::fill(Rgb565::RED);
        hw::backlight(100);
        while !hw::POWER_KEY.high() {
            hw::watchdog_feed();
        }
        while hw::POWER_KEY.high() {
            hw::watchdog_feed();
        }
        hw::power_off();
    };
    if !powered_on {
        charging(&mut frame);
        hw::POWER_HOLD.set(true);
        hw::POWER_HOLD.output();
    }

    let mut app = App::new();
    app.can_save = store::available();
    if let Some(s) = store::load() {
        app.settings = s;
    }
    app.after_load();
    logo(&mut frame, app.settings.brightness);
    let mut saved = app.settings;
    let usb_bus = usb::Bus::new(usb::Usb);
    let mut msc = usb::MscClass::new(&usb_bus);
    let mut usb_dev = usb::device(&usb_bus);
    let (mut usb_on, mut usb_shown, mut next_usb_status) = (false, (false, 0, 0), 0u32);
    let mut disk = usb::FlashDisk;
    hw::usb_sof_on();
    let (mut loop_start, mut loop_max) = (hw::cycles(), 0u32);
    let mut next_gen_diag = 0u32;
    // Generator: sweep start, when its frequency was last shown, the slow
    // signal tracker, and a microsecond clock for it.
    let (mut sweep_start, mut next_sweep_show) = (0u32, 0u32);
    let mut tracker = dst_core::gen::Tracker::new(0, 0);
    // Scope: capturing (since when), and whether its hardware is in use.
    let (mut scope_on, mut armed_at) = (false, None::<u32>);
    // At 48 MSa/s, the ring that takes the first sample: TMR8, as its count
    // starts one short of the end; checked against the signal.
    let mut scope_first = 3u8;
    // The settings the hardware was set up with, and a stopped capture kept
    // in the buffer.
    let mut scope_set = dst_core::scope::Scope::DEFAULT;
    let mut held = None::<dst_core::scope::Held>;
    // The chart recorder: its columns, the next sample to read, when shown.
    let mut roll = None::<&mut dst_core::scope::Roll>;
    let (mut roll_read, mut roll_shown) = (0usize, 0u32);
    // Until the tracker's first result, its levels so far once a second.
    let (mut tracked, mut next_partial) = (false, 0u32);
    let (mut us_last, mut us) = (hw::cycles(), 0u32);
    let mut uart = hw::Uart::new();
    let mut clock = hw::Clock::new();
    // The key that switched the device on must not count as a press.
    let mut keys = Keyboard { held: [Keyboard::IDLE; 9], up: [0; 9] };
    let mut last_scan = 0u32;
    let mut knob = (0u8, 0u8);
    let (mut next_scan, mut next_battery) = (0, 0);
    let mut lit = false;
    // The chip's own continuity signal; until it is seen, readings decide.
    let (mut chip_beeps, mut beep_until) = (false, 0u32);
    let (mut click_until, mut brightness) = (0u32, 0u8);

    loop {
        let t = hw::cycles();
        loop_max = loop_max.max(t.wrapping_sub(loop_start) / hw::CORE_MHZ);
        loop_start = t;
        hw::watchdog_feed();
        let now = clock.now();
        while let Some(b) = uart.read() {
            app.on_uart(b, now);
        }
        if let Some(cmd) = app.tick(now) {
            uart.send(cmd);
        }
        if hw::chip_beep_edge() {
            chip_beeps = true;
            beep_until = now + BEEP_HOLD_MS;
        }
        let chip_beep = chip_beeps && (beep_until.wrapping_sub(now) as i32) > 0;
        let continuity = if chip_beeps { chip_beep && app.screen == Screen::Dmm } else { app.buzzer() };
        let click = (click_until.wrapping_sub(now) as i32) > 0;
        hw::buzzer_duty(if continuity || click { app.settings.buzzer_duty() } else { 0 });
        let usb_wanted = app.screen == Screen::Usb;
        if usb_wanted != usb_on {
            usb_on = usb_wanted;
            hw::usb_sof_on();
            hw::usb_connect(usb_on);
            msc.msc.reset();
        }
        // One bus event per poll: several per pass keep up with the host.
        for _ in 0..4 {
            usb_dev.poll(&mut [&mut msc]);
            msc.pump(&mut disk);
        }
        if usb_on && now.wrapping_sub(next_usb_status) as i32 >= 0 {
            next_usb_status = now + 500;
            let status = (
                usb_dev.state() == usb_device::device::UsbDeviceState::Configured,
                msc.msc.blocks_read,
                msc.msc.writes_refused,
            );
            let r = hw::usb_regs();
            let diag = [usb_dev.state() as u32, r[0], r[1], r[2], r[3], r[4], r[5], hw::acc_trim(), loop_max];
            loop_max = 0;
            if status != usb_shown || diag != app.usb_diag {
                usb_shown = status;
                app.usb = status;
                app.usb_diag = diag;
                app.dirty = true;
            }
        }
        let since = t.wrapping_sub(us_last);
        us = us.wrapping_add(since / hw::CORE_MHZ);
        us_last = t.wrapping_sub(since % hw::CORE_MHZ);
        let g = app.settings.gen;
        if let Some(f) = gen::sweep_step(&g, &app.gen_sweep, now.wrapping_sub(sweep_start)) {
            if now.wrapping_sub(next_sweep_show) as i32 >= 0 {
                next_sweep_show = now + 250;
                app.gen_sweep_now = Some(f);
                app.dirty |= app.screen == Screen::Generator;
            }
        }
        let measuring = app.screen == Screen::Generator && app.gen_on && !app.gen_sweep.on();
        if measuring && g.dhz < 1000 && g.wave != dst_core::gen::Wave::Dc {
            // Under 100 Hz: one sample per pass, timed.
            if let Some(m) = tracker.feed(gen::sample(), us) {
                tracked = true;
                app.gen_measured = Some(m);
                app.dirty = true;
            } else if !tracked && now.wrapping_sub(next_partial) as i32 >= 0 {
                next_partial = now + 1000;
                app.gen_measured = Some(tracker.partial());
                app.dirty = true;
            }
        } else if measuring && now.wrapping_sub(next_gen_diag) as i32 >= 0 {
            next_gen_diag = now + 1000;
            app.gen_measured = Some(gen::measure(&g));
            app.dirty = true;
        }
        if app.screen == Screen::Scope {
            use dst_core::scope::{analyze, Held};
            if !scope_on || app.scope_changed {
                let entering = !scope_on;
                scope_on = true;
                app.scope_changed = false;
                app.scope_cal = cal.stored;
                let s = app.scope;
                let same_input = |h: &Held| (h.cap.range, h.cap.dc, h.cap.x10) == (s.range, s.dc, s.x10);
                if !entering && !app.scope_run && armed_at.is_some() && s == scope_set {
                    // Stopped while capturing: that capture finishes and is
                    // kept, so what shows is what the buffer holds.
                } else if let (false, false, Some(h)) = (entering, app.scope_run, held.filter(same_input)) {
                    // A kept capture looked at again: shifted, zoomed or
                    // triggered anew; the same trigger point unless the
                    // trigger changed.
                    scope::front_end(&s, &cal);
                    let anchor = ((s.level, s.edge) == (scope_set.level, scope_set.edge)).then_some(h.at);
                    let c = h.capture(scope::buf());
                    let r = analyze(&c, &h.cap, &s, &cal, anchor);
                    if let (Ok(t), Some(h)) = (&r, &mut held) {
                        h.at = t.at;
                    }
                    app.scope_captured(r);
                    if app.scope_fft {
                        app.scope_spectrum_done(dst_core::scope::spectrum(&c, &h.cap, &cal, files::fft_work()));
                    }
                    // The trigger now in use, for the next look.
                    scope_set.level = s.level;
                    scope_set.edge = s.edge;
                } else {
                    scope::stop();
                    held = None;
                    scope::front_end(&s, &cal);
                    scope_set = s;
                    roll = s.timebase().roll.then(|| scope::roll(&s));
                    roll_read = 0;
                    armed_at = app.scope_run.then(|| {
                        scope::arm(s.timebase());
                        now
                    });
                }
                app.dirty = true;
            } else if let (Some(_), true) = (armed_at, scope_set.timebase().roll) {
                // Chart recorder: what the DMA wrote since, onto the columns.
                if let Some(r) = roll.as_deref_mut() {
                    let w = scope::written();
                    while roll_read != w {
                        r.feed(scope::sample(roll_read));
                        roll_read = (roll_read + 1) % dst_core::scope::CAPTURE;
                    }
                    if now.wrapping_sub(roll_shown) >= 50 {
                        roll_shown = now;
                        app.scope_rolled(r.trace(&scope_set, &cal));
                    }
                }
                if !app.scope_run {
                    scope::stop();
                    armed_at = None;
                }
            } else if let Some(at) = armed_at {
                let tb = *scope_set.timebase();
                if now.wrapping_sub(at) >= tb.fill_ms() {
                    if tb.fast {
                        // A fresh fill with the processor off the bus: a read
                        // delayed by it may tear the converter's output.
                        scope::arm(&tb);
                        hw::delay_us(scope::FAST_FILL_US);
                    }
                    let next = scope::stop();
                    if tb.fast {
                        scope_first = dst_core::scope::Capture::best_first(scope::buf(), next, scope_first);
                        dst_core::scope::Capture::mend(scope::buf_mut(), next, scope_first);
                    }
                    let c = dst_core::scope::Capture::new(scope::buf(), tb.fast, next, scope_first);
                    let r = analyze(&c, &scope_set, &app.scope, &cal, None);
                    let at = r.as_ref().map_or(0.0, |t| t.at);
                    app.scope_captured(r);
                    // Before the next capture writes over this one.
                    if app.scope_fft {
                        app.scope_spectrum_done(dst_core::scope::spectrum(&c, &scope_set, &cal, files::fft_work()));
                    }
                    armed_at = app.scope_run.then(|| {
                        scope::arm(&tb);
                        clock.now()
                    });
                    if !app.scope_run {
                        held = Some(Held { next, first: scope_first, cap: scope_set, at });
                    }
                }
            }
            // Held HOLD: save the kept capture, or say there is none.
            if app.scope_save && app.job.is_none() {
                if let Some(h) = held {
                    app.scope_save = false;
                    app.job = Some(dst_core::app::Job::SaveWave(h));
                } else if armed_at.is_none() {
                    app.scope_save = false;
                    app.notice = Some((dst_core::record::Line::from("NO CAPTURE TO SAVE"), None));
                }
            }
        } else if scope_on {
            scope_on = false;
            armed_at = None;
            held = None;
            scope::stop();
        }
        if let Some(job) = app.job {
            let mut diag = app.write_diag;
            let result = files::run(job, &mut app, &mut diag);
            app.write_diag = diag;
            app.job_done(job, result, clock.now());
        }
        if app.gen_changed {
            app.gen_changed = false;
            gen::apply(app.gen_on, &app.settings.gen, &app.gen_sweep);
            sweep_start = now;
            app.gen_sweep_now = None;
            app.gen_measured = None;
            (tracked, next_partial) = (false, now + 1000);
            let (lo, hi) = app.settings.gen.levels();
            tracker = dst_core::gen::Tracker::new(dst_core::gen::dac(lo as f32), dst_core::gen::dac(hi as f32));
        }
        // Settings are kept once their screen is left, not on every change.
        if !matches!(app.screen, Screen::Settings | Screen::Generator) && app.settings != saved {
            store::save(&app.settings);
            saved = app.settings;
        }
        if app.power_off_due {
            shutdown(&mut app, saved);
        }

        if now.wrapping_sub(next_scan) as i32 >= 0 {
            next_scan = now + 10;
            let dt = now.wrapping_sub(last_scan);
            last_scan = now;
            hw::charge_signals();
            if keys.update_requested() {
                restart_into_loader();
            }
            let (mut pressed, mut off) = (false, false);
            let updown = matches!(app.screen, Screen::Scope | Screen::Viewer);
            keys.poll(dt, updown, |key, long| {
                pressed = true;
                match (key, long) {
                    (Key::Power, true) => off = true,
                    _ => app.on_key(key, long),
                }
            });
            if off {
                shutdown(&mut app, saved);
            }
            if pressed {
                // The output is measured only when no one is pressing keys.
                next_gen_diag = now + 1500;
            }
            if pressed && app.settings.key_click {
                click_until = now + CLICK_MS;
            }
            let pos = hw::knob();
            knob = if pos == knob.0 { (pos, knob.1.saturating_add(1)) } else { (pos, 0) };
            if knob.1 >= 5 {
                app.on_knob(pos);
            }
        }
        if app.files_request {
            app.files_request = false;
            app.files_loaded(files::list());
        }
        if app.storage_request {
            app.storage_request = false;
            let mut buf = [0u8; storage::BLOCK];
            app.storage = Some(storage::probe(flash::jedec_id(), &mut flash::read, &mut buf));
            app.disk2 = files::health().ok();
            app.dirty = true;
        }
        if now.wrapping_sub(next_battery) as i32 >= 0 {
            next_battery = now + 2000;
            app.on_power(percent(hw::battery_mv()), hw::charger_present());
        }
        if app.dirty {
            app.dirty = false;
            let _ = ui::draw(&mut frame, &app);
            if app.settings.light {
                ui::light_frame(frame.pixels_mut());
            }
            // A screenshot opened: straight from the file over the screen.
            if let (Screen::Viewer, Some(v)) = (app.screen, &app.opened) {
                if let (dst_core::view::Kind::Picture, Some(top_down)) = (v.kind, v.picture) {
                    files::picture(&v.name, top_down, frame.bytes());
                }
            }
            frame.flush();
            if !lit || brightness != app.settings.brightness {
                lit = true;
                brightness = app.settings.brightness;
                hw::backlight(brightness as u32);
            }
        }
    }
}
