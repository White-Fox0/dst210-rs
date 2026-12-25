//! Multimeter screen, 320x240.

use core::fmt::Write;

use embedded_graphics::{
    mono_font::{ascii, MonoFont, MonoTextStyle},
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Line, PrimitiveStyle, Rectangle},
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};

use crate::app::{App, Screen, View, AUTO_OFF_MIN, LOG_INTERVAL_NAMES, MENU, RESET_ROW, SETTING_ROWS, START_NAMES, STORAGE_ROW};
use crate::dmm::{Coupling, Mode, Reading, Unit, Value};
use crate::stats::HISTORY;

pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 240;

const fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}

const BG: Rgb565 = rgb(10, 14, 20);
const PANEL: Rgb565 = rgb(24, 32, 44);
const GRID: Rgb565 = rgb(44, 56, 74);
const TEXT: Rgb565 = rgb(236, 240, 245);
const DIM: Rgb565 = rgb(140, 154, 172);
const ACCENT: Rgb565 = rgb(64, 200, 255);
const GOOD: Rgb565 = rgb(80, 220, 130);
const WARN: Rgb565 = rgb(255, 176, 48);
const BAD: Rgb565 = rgb(255, 84, 84);
/// Scope colours, here for the light theme.
const CURSORS: [Rgb565; 2] = [rgb(80, 220, 255), rgb(255, 110, 200)];
const TRACE: Rgb565 = rgb(255, 214, 64);

/// The light theme, colour for colour: the screens draw in the dark ones
/// and the frame is turned over after (see `light_frame`).
const LIGHT: [(Rgb565, Rgb565); 12] = [
    (BG, rgb(250, 250, 246)),
    (PANEL, rgb(226, 230, 236)),
    (GRID, rgb(176, 186, 200)),
    (TEXT, rgb(16, 20, 28)),
    (DIM, rgb(88, 98, 114)),
    (ACCENT, rgb(0, 104, 184)),
    (GOOD, rgb(0, 132, 56)),
    (WARN, rgb(196, 104, 0)),
    (BAD, rgb(204, 24, 24)),
    (CURSORS[0], rgb(0, 128, 196)),
    (CURSORS[1], rgb(196, 32, 136)),
    (TRACE, rgb(176, 112, 0)),
];

/// A dark-theme colour in the light theme (others stay).
pub fn light(c: Rgb565) -> Rgb565 {
    LIGHT.iter().find(|(d, _)| *d == c).map_or(c, |&(_, l)| l)
}

/// Turns a drawn frame (raw 5-6-5 pixels) to the light theme.
pub fn light_frame(px: &mut [u16]) {
    let raw = |c: Rgb565| c.into_storage();
    let (bg, light_bg) = (raw(LIGHT[0].0), raw(LIGHT[0].1));
    let mut map = [(0u16, 0u16); 12];
    for (m, &(d, l)) in map.iter_mut().zip(&LIGHT) {
        *m = (raw(d), raw(l));
    }
    for p in px.iter_mut() {
        // Mostly background: that first.
        if *p == bg {
            *p = light_bg;
        } else if let Some(&(_, l)) = map[1..].iter().find(|(d, _)| *d == *p) {
            *p = l;
        }
    }
}

/// Text formatted on the stack; anything that does not fit is dropped.
struct Buf {
    data: [u8; 64],
    len: usize,
}

impl Buf {
    fn new(args: core::fmt::Arguments) -> Self {
        let mut b = Buf { data: [0; 64], len: 0 };
        let _ = b.write_fmt(args);
        b
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.data[..self.len]).unwrap_or("")
    }
}

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if self.len < self.data.len() {
                self.data[self.len] = b;
                self.len += 1;
            }
        }
        Ok(())
    }
}

macro_rules! text {
    ($($a:tt)*) => { Buf::new(format_args!($($a)*)).as_str() };
}

fn fill<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, x: i32, y: i32, w: u32, h: u32, c: Rgb565,
) -> Result<(), D::Error> {
    d.fill_solid(&Rectangle::new(Point::new(x, y), Size::new(w, h)), c)
}

fn label<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, s: &str, x: i32, y: i32, font: &MonoFont, c: Rgb565, align: Alignment,
) -> Result<(), D::Error> {
    let style = TextStyleBuilder::new().alignment(align).baseline(Baseline::Top).build();
    Text::with_text_style(s, Point::new(x, y), MonoTextStyle::new(font, c), style).draw(d)?;
    Ok(())
}

const DIGIT_W: i32 = 36;
const DIGIT_H: i32 = 76;
const THICK: i32 = 8;

/// Seven-segment digit; `mask` bits 0..=6 are segments a..g.
fn digit<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, x: i32, y: i32, mask: u8, c: Rgb565,
) -> Result<(), D::Error> {
    let (w, h, t) = (DIGIT_W, DIGIT_H, THICK);
    let half = h / 2;
    let seg = [
        (t / 2, 0, w - t, t),
        (w - t, t / 2, t, half - t / 2),
        (w - t, half, t, half - t / 2),
        (t / 2, h - t, w - t, t),
        (0, half, t, half - t / 2),
        (0, t / 2, t, half - t / 2),
        (t / 2, half - t / 2, w - t, t),
    ];
    for (i, (sx, sy, sw, sh)) in seg.into_iter().enumerate() {
        if mask >> i & 1 != 0 {
            fill(d, x + sx, y + sy, sw as u32, sh as u32, c)?;
        }
    }
    Ok(())
}

const DIGITS: [u8; 10] = [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F];

fn big_number<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, right: i32, y: i32, counts: i32, decimals: u8, c: Rgb565,
) -> Result<(), D::Error> {
    let mut n = counts.unsigned_abs();
    let mut x = right;
    let mut i = 0;
    while i <= decimals || n > 0 {
        if i == decimals && i > 0 {
            x -= THICK + 4;
            fill(d, x, y + DIGIT_H - THICK, THICK as u32, THICK as u32, c)?;
            x -= 4;
        } else if i > 0 {
            x -= 8;
        }
        x -= DIGIT_W;
        digit(d, x, y, DIGITS[(n % 10) as usize], c)?;
        n /= 10;
        i += 1;
    }
    if counts < 0 {
        fill(d, x - 22, y + DIGIT_H / 2 - THICK / 2, 16, THICK as u32, c)?;
    }
    Ok(())
}

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Auto => "AUTO",
        Mode::Voltage => "VOLTAGE",
        Mode::Resistance => "RESISTANCE",
        Mode::Continuity => "CONTINUITY",
        Mode::Diode => "DIODE",
        Mode::Capacitance => "CAPACITANCE",
        Mode::Temperature => "TEMPERATURE",
        Mode::Frequency => "FREQUENCY",
        Mode::MilliAmp => "CURRENT mA",
        Mode::Amp => "CURRENT 10A",
        Mode::Live => "LIVE WIRE",
    }
}

/// Unit in which a base-unit value reads best.
fn best_unit(like: Unit, v: f32) -> Unit {
    use Unit::*;
    let family: &[Unit] = match like {
        MilliVolt | Volt => &[MilliVolt, Volt],
        Ohm | KiloOhm | MegaOhm => &[Ohm, KiloOhm, MegaOhm],
        NanoFarad | MicroFarad | MilliFarad | Farad => &[NanoFarad, MicroFarad, MilliFarad],
        MicroAmp | MilliAmp | Amp => &[MicroAmp, MilliAmp, Amp],
        Hertz | KiloHertz | MegaHertz => &[Hertz, KiloHertz, MegaHertz],
        _ => return like,
    };
    let a = if v < 0.0 { -v } else { v };
    *family.iter().rev().find(|u| a >= u.scale()).unwrap_or(&family[0])
}

fn cell<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, x: i32, name: &str, v: Option<f32>, unit: Unit,
) -> Result<(), D::Error> {
    fill(d, x, 140, 100, 32, PANEL)?;
    label(d, name, x + 6, 142, &ascii::FONT_6X10, DIM, Alignment::Left)?;
    let Some(v) = v else {
        return label(d, "--", x + 94, 154, &ascii::FONT_9X15, DIM, Alignment::Right);
    };
    label(d, value_text(unit, v).as_str(), x + 94, 154, &ascii::FONT_9X15, TEXT, Alignment::Right)
}

fn value_text(unit: Unit, v: f32) -> Buf {
    if v == 0.0 {
        return Buf::new(format_args!("0"));
    }
    let u = best_unit(unit, v);
    let s = v / u.scale();
    let a = if s < 0.0 { -s } else { s };
    let prec = if a < 10.0 { 3 } else if a < 100.0 { 2 } else { 1 };
    Buf::new(format_args!("{s:.prec$}{}", u.label()))
}

/// History graph. The small one scales to the data; the full one always
/// includes zero and marks max, max/2, 0, min/2 and min.
fn graph<D: DrawTarget<Color = Rgb565>>(
    d: &mut D, app: &App, y0: i32, h: i32, full: bool,
) -> Result<(), D::Error> {
    let x0 = 10i32;
    fill(d, x0, y0, HISTORY as u32, h as u32, PANEL)?;
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for v in app.stats.history() {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    if lo > hi {
        return fill(d, x0, y0 + h / 2, HISTORY as u32, 1, GRID);
    }
    if full {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    let span = if hi - lo > 0.0 { hi - lo } else { 1.0 };
    // A flat line goes through the middle.
    let mid = if hi - lo > 0.0 { (hi + lo) / 2.0 } else { hi };
    let place = |v: f32| y0 + h / 2 - ((v - mid) / span * (h - 8) as f32) as i32;
    let unit = app.shown().map_or(Unit::None, |r| r.unit);
    if full {
        let mut used: [Option<i32>; 5] = [None; 5];
        for (k, v) in [0.0, hi, lo, hi / 2.0, lo / 2.0].into_iter().enumerate() {
            let y = place(v);
            if (k > 0 && v == 0.0) || used.iter().flatten().any(|u| (u - y).abs() < 12) {
                continue;
            }
            used[k] = Some(y);
            fill(d, x0, y, HISTORY as u32, 1, if k == 0 { DIM } else { GRID })?;
            let ty = if y - y0 < 12 { y + 2 } else { y - 11 };
            label(d, value_text(unit, v).as_str(), x0 + 3, ty, &ascii::FONT_6X10, DIM, Alignment::Left)?;
        }
    } else {
        fill(d, x0, y0 + h / 2, HISTORY as u32, 1, GRID)?;
    }
    let n = (app.stats.count as usize).min(HISTORY) as i32;
    let first = HISTORY as i32 - n;
    let mut prev: Option<Point> = None;
    for (i, v) in app.stats.history().enumerate() {
        let p = Point::new(x0 + first + i as i32, place(v));
        Line::new(prev.unwrap_or(p), p)
            .into_styled(PrimitiveStyle::with_stroke(ACCENT, 1))
            .draw(d)?;
        prev = Some(p);
    }
    let Some(c) = app.cursor.filter(|_| full) else { return Ok(()) };
    let c = c as i32;
    fill(d, x0 + c, y0, 1, h as u32, WARN)?;
    let text = match app.stats.history().nth((c - first).max(-1) as usize).filter(|_| c >= first) {
        Some(v) => {
            let ago = (HISTORY as i32 - 1 - c) as u32;
            let r = app.rate_x10.max(1) as u32;
            let t = ago * 100 / r;
            Buf::new(format_args!("{}  -{}.{}s", value_text(unit, v).as_str(), t / 10, t % 10))
        }
        None => Buf::new(format_args!("no data")),
    };
    let w = text.len as i32 * 7 + 8;
    let tx = (x0 + c - w / 2).clamp(x0, x0 + HISTORY as i32 - w);
    fill(d, tx, y0 + h - 16, w as u32, 15, WARN)?;
    label(d, text.as_str(), tx + 4, y0 + h - 15, &ascii::FONT_7X13, BG, Alignment::Left)
}

/// One line with the reading, for the graph view.
fn small_value<D: DrawTarget<Color = Rgb565>>(d: &mut D, r: &Reading) -> Result<(), D::Error> {
    let s = match r.value {
        Value::Number { counts, decimals } => {
            let p = crate::dmm::POW10[decimals as usize];
            let sign = if counts < 0 { "-" } else { "" };
            let a = counts.unsigned_abs();
            if decimals == 0 {
                Buf::new(format_args!("{sign}{a} {}", r.unit.label()))
            } else {
                let w = decimals as usize;
                Buf::new(format_args!("{sign}{}.{:0w$} {}", a / p as u32, a % p as u32, r.unit.label()))
            }
        }
        Value::Overload => Buf::new(format_args!("OVERLOAD")),
        Value::AutoIdle => Buf::new(format_args!("AUTO")),
        Value::Blank | Value::Other => Buf::new(format_args!("- - -")),
    };
    label(d, s.as_str(), 160, 30, &ascii::FONT_10X20, TEXT, Alignment::Center)?;
    label(d, coupling(r), 312, 30, &ascii::FONT_10X20, ACCENT, Alignment::Right)
}

fn coupling(r: &Reading) -> &'static str {
    match r.coupling {
        Coupling::Dc => "DC",
        Coupling::Ac => "AC",
        Coupling::None => "",
    }
}

fn title_bar<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App, title: &str) -> Result<(), D::Error> {
    fill(d, 0, 0, WIDTH, 24, PANEL)?;
    label(d, title, 8, 5, &ascii::FONT_9X15_BOLD, TEXT, Alignment::Left)?;
    if app.gen_on {
        fill(d, 166, 4, 44, 16, GOOD)?;
        label(d, "GEN", 188, 5, &ascii::FONT_7X13_BOLD, BG, Alignment::Center)?;
    }
    if let Some(log) = &app.log {
        fill(d, 214, 4, 44, 16, BAD)?;
        label(d, text!("REC{}", if log.dropped > 0 { "!" } else { "" }), 236, 5, &ascii::FONT_7X13_BOLD, TEXT,
            Alignment::Center)?;
    }
    let c = match (app.charging, app.battery) {
        (true, _) => ACCENT,
        (_, 0..=15) => BAD,
        (_, 16..=30) => WARN,
        _ => GOOD,
    };
    let s = if app.charging {
        Buf::new(format_args!("CHG"))
    } else {
        Buf::new(format_args!("{}%", app.battery))
    };
    label(d, s.as_str(), 312, 5, &ascii::FONT_9X15, c, Alignment::Right)
}

fn header<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, app.mode().map_or("KNOB?", mode_name))?;
    let mut x = 128;
    for (on, s, c) in [(app.hold, "HOLD", WARN), (app.rel.is_some(), "REL", ACCENT)] {
        if on {
            fill(d, x, 4, s.len() as u32 * 7 + 8, 16, c)?;
            label(d, s, x + 4, 5, &ascii::FONT_7X13_BOLD, BG, Alignment::Left)?;
            x += s.len() as i32 * 7 + 14;
        }
    }
    if app.log.is_none() {
        let r = app.rate_x10;
        label(d, text!("{}.{}/s", r / 10, r % 10), 258, 6, &ascii::FONT_7X13, DIM, Alignment::Right)?;
    }
    Ok(())
}

fn hint<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App, s: &str) -> Result<(), D::Error> {
    if app.notice.is_some() {
        return footer(d, app);
    }
    label(d, s, 160, 228, &ascii::FONT_6X10, DIM, Alignment::Center)
}

fn menu<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "MENU")?;
    for (i, (name, _)) in MENU.iter().enumerate() {
        let y = 32 + i as i32 * 38;
        let on = i == app.menu_row as usize;
        fill(d, 20, y, 280, 32, if on { ACCENT } else { PANEL })?;
        label(d, name, 36, y + 6, &ascii::FONT_10X20, if on { BG } else { TEXT }, Alignment::Left)?;
    }
    hint(d, app, "UP/DOWN choose   ENTER open   POWER back")
}

fn settings<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "SETTINGS")?;
    let s = &app.settings;
    for (i, name) in SETTING_ROWS.iter().enumerate() {
        let y = 26 + i as i32 * 16;
        let on = i == app.settings_row as usize;
        fill(d, 10, y, 300, 16, if on { PANEL } else { BG })?;
        if on {
            fill(d, 10, y, 4, 16, ACCENT)?;
        }
        label(d, name, 22, y + 1, &ascii::FONT_9X15, if on { TEXT } else { DIM }, Alignment::Left)?;
        let v = match i {
            0 => Buf::new(format_args!("{}%", s.brightness)),
            1 if s.volume == 0 => Buf::new(format_args!("off")),
            1 => Buf::new(format_args!("{}", s.volume)),
            2 => Buf::new(format_args!("{}", if s.key_click { "on" } else { "off" })),
            3 => match AUTO_OFF_MIN[s.auto_off as usize] {
                0 => Buf::new(format_args!("never")),
                m => Buf::new(format_args!("{m} min")),
            },
            4 => Buf::new(format_args!("{}", if s.fahrenheit { "F" } else { "C" })),
            5 => Buf::new(format_args!("{}", LOG_INTERVAL_NAMES[s.log_interval as usize])),
            6 => Buf::new(format_args!("{}", if s.light { "light" } else { "dark" })),
            7 => Buf::new(format_args!("{}", START_NAMES[s.start as usize])),
            STORAGE_ROW => Buf::new(format_args!("{}", if on { "ENTER" } else { "" })),
            RESET_ROW if app.reset_ask => Buf::new(format_args!("ENTER again")),
            RESET_ROW => Buf::new(format_args!("{}", if on { "ENTER" } else { "" })),
            _ => Buf::new(format_args!("{}", env!("CARGO_PKG_VERSION"))),
        };
        let v = if on && i < STORAGE_ROW {
            Buf::new(format_args!("< {} >", v.as_str()))
        } else {
            v
        };
        let c = if i == RESET_ROW && app.reset_ask { BAD } else if on { ACCENT } else { TEXT };
        label(d, v.as_str(), 300, y + 1, &ascii::FONT_9X15, c, Alignment::Right)?;
    }
    let (note, c) = if app.reset_ask {
        ("Every setting back as it came; files stay", WARN)
    } else if app.can_save {
        ("Saved when you leave this screen", DIM)
    } else {
        ("Cannot save on this unit: settings reset at power off", WARN)
    };
    label(d, note, 160, 205, &ascii::FONT_6X10, c, Alignment::Center)?;
    hint(d, app, "UP/DOWN choose   LEFT/RIGHT change   POWER back")
}

fn trimmed(p: &[u8]) -> &str {
    let end = p.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
    core::str::from_utf8(&p[..end]).unwrap_or("?")
}

fn name83(n: &[u8; 11]) -> Buf {
    let part = trimmed;
    let (base, ext) = (part(&n[..8]), part(&n[8..]));
    if ext.is_empty() {
        Buf::new(format_args!("{base}"))
    } else {
        Buf::new(format_args!("{base}.{ext}"))
    }
}

fn size_text(bytes: u32) -> Buf {
    if bytes >= 1 << 20 {
        Buf::new(format_args!("{}.{}MB", bytes >> 20, (bytes & 0xFFFFF) * 10 >> 20))
    } else if bytes >= 1024 {
        Buf::new(format_args!("{}KB", bytes >> 10))
    } else {
        Buf::new(format_args!("{bytes}B"))
    }
}

fn storage<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "STORAGE")?;
    let Some(info) = &app.storage else {
        label(d, "Reading...", 160, 100, &ascii::FONT_10X20, DIM, Alignment::Center)?;
        return hint(d, app, "POWER back");
    };
    let font = &ascii::FONT_6X10;
    let mut y = 30;
    let mut line = |d: &mut D, s: &str, c: Rgb565| -> Result<(), D::Error> {
        label(d, s, 8, y, font, c, Alignment::Left)?;
        y += 11;
        Ok(())
    };
    let [m, t, c] = info.jedec;
    let cap = info.capacity().map_or(Buf::new(format_args!("unknown size")), size_text);
    line(d, text!("Flash id {m:02X} {t:02X} {c:02X}, {}", cap.as_str()), TEXT)?;
    for (i, v) in info.volumes.iter().enumerate() {
        let n = i + 2;
        let Some(v) = v else {
            line(d, text!("Disk {n}: no FAT volume at 0x{:06X}", crate::storage::VOLUME_BASE[i]), WARN)?;
            continue;
        };
        line(d, text!("Disk {n} \"{}\": FAT{} at 0x{:06X}, {}", name83(&v.label).as_str(), v.fat, v.base,
            size_text(v.bytes()).as_str()), ACCENT)?;
        if let Some(u) = v.usage {
            let bytes = v.sector as u32 * v.per_cluster as u32;
            line(d, text!("  Free {} of {} clusters of {} ({})", u.free, u.clusters, size_text(bytes).as_str(),
                size_text(u.free * bytes).as_str()), if u.free == 0 { WARN } else { GOOD })?;
            let [h0, h1, h2, h3] = u.head;
            line(d, text!("  FAT {h0:02X} {h1:02X} {h2:02X} {h3:02X}: ends {} links {} bad {} odd {}{}", u.ends, u.links,
                u.bad, u.wild, if u.copies_match { "" } else { ", copies DIFFER" }),
                if u.copies_match && u.wild == 0 { DIM } else { WARN })?;
        }
        if i == 0 {
            use crate::fat::Health;
            match app.disk2 {
                Some(Health::FromCopy) => line(d, "  FAT copy 1 damaged, copy 2 good: ENTER restores", WARN)?,
                Some(Health::Blank) => line(d, "  FAT blank: ENTER rebuilds it from the folders", WARN)?,
                Some(Health::Odd) => line(d, "  FAT damaged: cannot repair it here", WARN)?,
                _ => {}
            }
        }
        for e in &v.entries[..v.count as usize] {
            let name = name83(&e.name);
            if e.dir {
                line(d, text!("  {}/", name.as_str()), TEXT)?;
            } else {
                line(d, text!("  {}  {}", name.as_str(), size_text(e.size).as_str()), TEXT)?;
            }
        }
        if v.more {
            line(d, "  ...", DIM)?;
        }
    }
    let w = app.write_diag;
    if w.writes > 0 {
        let c = if w.failed > 0 { WARN } else { DIM };
        line(d, text!("Writes {}, failed {}, SR {:02X}, erase {} ms", w.writes, w.failed, w.status, w.erase_ms), c)?;
        if w.failed > 0 {
            line(d, text!("  Last: {:?} at 0x{:06X} page {} read {:02X} want {:02X}", w.stage, w.addr, w.page,
                w.got, w.want), WARN)?;
        }
    }
    for (i, g) in info.gaps.iter().enumerate() {
        if let Some(g) = g {
            let what = if i == 0 { "Between disks" } else { "After disk 3" };
            line(d, text!("{what}: 0x{:06X}, {}, {}", g.start, size_text(g.len).as_str(),
                if g.erased { "empty" } else { "NOT empty" }), if g.erased { GOOD } else { WARN })?;
        }
    }
    hint(d, app, if app.repairable() { "ENTER repair disk 2   POWER back" } else { "POWER back" })
}

fn usb<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "USB DISK (read only)")?;
    let (configured, blocks, refused) = app.usb;
    let (state, c) = if configured { ("Connected to a computer", GOOD) } else { ("Waiting for a computer...", DIM) };
    label(d, state, 160, 50, &ascii::FONT_10X20, c, Alignment::Center)?;
    let f = &ascii::FONT_7X13;
    label(d, "The device disk (LOGO, screenshots) is", 160, 90, f, TEXT, Alignment::Center)?;
    label(d, "shown to the computer. Files can be", 160, 106, f, TEXT, Alignment::Center)?;
    label(d, "copied from it; nothing can be written.", 160, 122, f, TEXT, Alignment::Center)?;
    label(d, text!("Read: {}", size_text(blocks * 4096).as_str()), 160, 154, f, DIM, Alignment::Center)?;
    if refused > 0 {
        label(d, text!("Write attempts refused: {refused}"), 160, 172, f, WARN, Alignment::Center)?;
    }
    let g = app.usb_diag;
    let state = ["Default", "Addressed", "Configured", "Suspend"].get(g[0] as usize).copied().unwrap_or("?");
    let f = &ascii::FONT_6X10;
    label(d, text!("{state} addr {} frame {} lock {} D+{} D-{}", g[1] & 0x7F, g[2] & 0x7FF, g[2] >> 13 & 1,
        g[2] >> 15 & 1, g[2] >> 14 & 1), 160, 190, f, DIM, Alignment::Center)?;
    label(d, text!("CNTR {:04X} ISTR {:04X} EP0 {:04X} ACC {:X}/{:04X} loop {}us", g[3], g[4], g[5], g[6], g[7], g[8]),
        160, 202, f, DIM, Alignment::Center)?;
    hint(d, app, "POWER back (disconnects)")
}

fn files<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "FILES")?;
    let small = &ascii::FONT_6X10;
    let list = match &app.files {
        None => {
            label(d, "Reading...", 160, 26, small, DIM, Alignment::Center)?;
            None
        }
        Some(Err(e)) => {
            let what = if *e == crate::fat::Error::Corrupt {
                "Disk damaged: repair it in Settings > Storage info"
            } else {
                "Disk cannot be read"
            };
            label(d, what, 160, 26, small, WARN, Alignment::Center)?;
            None
        }
        Some(Ok(l)) => {
            label(d, text!("DST210RS: {} files    free {}", l.total, size_text(l.free).as_str()), 160, 26, small, DIM,
                Alignment::Center)?;
            Some(l)
        }
    };
    const SHOWN_ROWS: u16 = 9;
    let rows = app.files_rows();
    let top = app.files_row.saturating_sub(SHOWN_ROWS - 1).min(rows.saturating_sub(SHOWN_ROWS));
    for row in top..rows.min(top + SHOWN_ROWS) {
        let y = 42 + (row - top) as i32 * 18;
        let on = row == app.files_row;
        fill(d, 10, y, 300, 17, if on { PANEL } else { BG })?;
        if on {
            fill(d, 10, y, 4, 17, ACCENT)?;
        }
        let f = &ascii::FONT_9X15;
        let (name, value, c) = match (row, list) {
            (0, _) => (Buf::new(format_args!("USB transfer")), Buf::new(format_args!("to a computer")), TEXT),
            (r, Some(l)) => match l.at_row(r as usize) {
                Some(file) => {
                    let recording = app.log.as_ref().is_some_and(|g| crate::record::log_name(g.number) == file.name);
                    (name83(&file.name), if recording { Buf::new(format_args!("REC")) } else { size_text(file.size) },
                        if recording { WARN } else { TEXT })
                }
                None => (Buf::new(format_args!("Delete all files")), Buf::new(format_args!("{}", l.total)), WARN),
            },
            _ => continue,
        };
        label(d, name.as_str(), 22, y + 2, f, if on { c } else { DIM }, Alignment::Left)?;
        label(d, value.as_str(), 300, y + 2, f, if on { ACCENT } else { DIM }, Alignment::Right)?;
    }
    if app.delete_ask && app.notice.is_none() {
        let what = match list.and_then(|l| l.at_row(app.files_row as usize)) {
            Some(f) => Buf::new(format_args!("Delete {}?  ENTER yes   POWER no", name83(&f.name).as_str())),
            None => Buf::new(format_args!("Delete ALL files?  ENTER yes   POWER no")),
        };
        fill(d, 0, 218, 320, 22, WARN)?;
        return label(d, what.as_str(), 160, 222, &ascii::FONT_7X13, BG, Alignment::Center);
    }
    hint(d, app, "ENTER open   hold ENTER delete   POWER back")
}

/// Frequency in 0.1 Hz as text, e.g. "1000.0 Hz" or, with `digits`, "01000.0 Hz".
fn freq_text(dhz: u32, digits: bool) -> Buf {
    if digits {
        Buf::new(format_args!("{:05}.{} Hz", dhz / 10, dhz % 10))
    } else {
        Buf::new(format_args!("{}.{} Hz", dhz / 10, dhz % 10))
    }
}

fn generator<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    use crate::app::*;
    use crate::gen::{fill as wave_fill, plan, pwm, SweepMode, Wave, PRESETS};
    title_bar(d, app, "GENERATOR")?;
    let g = &app.settings.gen;
    let sw = &app.gen_sweep;
    // Two periods of the shape, on the output's own scale: the box spans
    // 0 to 3.0 V; the dashed line is the offset.
    let (x0, y0, w, h) = (10, 26, 300u32, 70u32);
    fill(d, x0, y0, w, h, PANEL)?;
    let mut t = [0u16; 150];
    wave_fill(&mut t, 150, g);
    let colour = if app.gen_on { GOOD } else { DIM };
    let style = PrimitiveStyle::with_stroke(colour, 1);
    // Text lines above and below the trace.
    let y_of = |cv: f32| y0 + h as i32 - 14 - (cv * (h as f32 - 28.0) / 300.0) as i32;
    if g.wave != Wave::Dc {
        let zero = y_of(g.offset as f32);
        for x in (x0..x0 + w as i32).step_by(6) {
            fill(d, x, zero, 3, 1, GRID)?;
        }
    }
    let mut prev = None;
    for i in 0..w as i32 {
        let v = t[(i as usize * 2 * t.len() / w as usize) % t.len()] as f32;
        let p = Point::new(x0 + i, y_of((v - 20.0) * 300.0 / 4075.0));
        Line::new(prev.unwrap_or(p), p).into_styled(style).draw(d)?;
        prev = Some(p);
    }
    let (state, c) = if app.gen_on { ("OUTPUT ON", GOOD) } else { ("OUTPUT OFF", DIM) };
    label(d, state, x0 + 4, y0 + 2, &ascii::FONT_6X10, c, Alignment::Left)?;
    let small = |d: &mut D, s: &str, x: i32, y: i32, c: Rgb565, a: Alignment| label(d, s, x, y, &ascii::FONT_6X10, c, a);
    let right = x0 + w as i32 - 4;
    let exact = g.wave == Wave::Square && !sw.on();
    let (how, actual) = if exact {
        (Buf::new(format_args!("exact PWM")), pwm(g.dhz, g.duty).mhz())
    } else {
        let p = plan(g.dhz);
        (Buf::new(format_args!("{} points", p.points)), p.mhz())
    };
    if g.wave != Wave::Dc && !sw.on() {
        small(d, how.as_str(), right, y0 + 2, DIM, Alignment::Right)?;
        if actual.abs_diff(g.dhz as u64 * 100) * 20_000 > g.dhz as u64 * 100 {
            small(d, text!("actual {}.{:03} Hz", actual / 1000, actual % 1000), right, y0 + h as i32 - 11, WARN,
                Alignment::Right)?;
        }
    }
    let bottom = y0 + h as i32 - 11;
    if let (true, true, Some(f)) = (app.gen_on, sw.on(), app.gen_sweep_now) {
        small(d, text!("sweep now {}.{} Hz", f / 10, f % 10), x0 + 4, bottom, TEXT, Alignment::Left)?;
    } else if let (true, Some(m)) = (app.gen_on, app.gen_measured) {
        let f = match m.mhz {
            Some(f) => Buf::new(format_args!("{}.{} Hz", f / 1000, f % 1000 / 100)),
            // Slow signals take a period or two.
            None if g.dhz < 1000 => Buf::new(format_args!("measuring")),
            None => Buf::new(format_args!("- Hz")),
        };
        let duty = match (g.wave, m.duty) {
            (Wave::Square, Some(p)) => Buf::new(format_args!(", {}.{} %", p / 10, p % 10)),
            _ => Buf::new(format_args!("")),
        };
        small(d, text!("PA4: {}, {}.{:02}-{}.{:02} V{}", f.as_str(), m.lo_mv / 1000, m.lo_mv % 1000 / 10,
            m.hi_mv / 1000, m.hi_mv % 1000 / 10, duty.as_str()), x0 + 4, bottom, TEXT, Alignment::Left)?;
    }
    // Six rows at a time; the list scrolls with the cursor.
    const SHOWN: usize = 6;
    let (top, pitch) = (99, 19);
    let first = (app.gen_row as usize).saturating_sub(2).min(GEN_ROWS.len() - SHOWN);
    let f = &ascii::FONT_9X15;
    for (slot, i) in (first..first + SHOWN).enumerate() {
        let y = top + slot as i32 * pitch;
        let on = i == app.gen_row as usize;
        fill(d, 10, y, 296, pitch as u32 - 1, if on { PANEL } else { BG })?;
        if on {
            fill(d, 10, y, 4, pitch as u32 - 1, ACCENT)?;
        }
        let name = match i {
            GEN_DUTY => g.wave.duty_name().unwrap_or(GEN_ROWS[i]),
            GEN_AMP if g.wave == Wave::Dc => "Level",
            _ => GEN_ROWS[i],
        };
        let sweep_row = matches!(i, GEN_SWEEP_TO | GEN_SWEEP_TIME) && !sw.on();
        label(d, name, 22, y + 2, f, if on { TEXT } else { DIM }, Alignment::Left)?;
        let editing = on && app.gen_digit.is_some();
        let v = match i {
            GEN_WAVE => Buf::new(format_args!("{}", g.wave.name())),
            GEN_FREQ => freq_text(g.dhz, editing),
            GEN_AMP if g.wave == Wave::Dc => Buf::new(format_args!("{}.{} V", g.dv / 10, g.dv % 10)),
            GEN_AMP => Buf::new(format_args!("{}.{} Vpp", g.dv / 10, g.dv % 10)),
            GEN_OFFSET if g.wave == Wave::Dc => Buf::new(format_args!("-")),
            GEN_OFFSET => Buf::new(format_args!("{}.{:02} V", g.offset / 100, g.offset % 100)),
            GEN_DUTY if g.wave.duty_name().is_none() => Buf::new(format_args!("-")),
            GEN_DUTY if editing => Buf::new(format_args!("{:02}.{} %", g.duty / 10, g.duty % 10)),
            GEN_DUTY => Buf::new(format_args!("{}.{} %", g.duty / 10, g.duty % 10)),
            GEN_SWEEP => Buf::new(format_args!("{}", match sw.mode {
                SweepMode::Off => "Off",
                SweepMode::Linear => "Linear",
                SweepMode::Log => "Log",
            })),
            GEN_SWEEP_TO => freq_text(sw.to_dhz, editing),
            GEN_SWEEP_TIME => Buf::new(format_args!("{}.{} s", sw.ds / 10, sw.ds % 10)),
            _ => Buf::new(format_args!("{}", PRESETS[app.gen_preset as usize].0)),
        };
        let vc = if on { ACCENT } else if sweep_row { DIM } else { TEXT };
        label(d, v.as_str(), 298, y + 2, f, vc, Alignment::Right)?;
        if let (true, Some(k)) = (editing, app.gen_digit) {
            // Mark under the digit being edited: digits end before the unit
            // (" Hz", " V", " %"), with the point among them.
            let (digits, k) = (GEN_DIGITS[i].len() as i32, k as i32);
            let unit = if matches!(i, GEN_FREQ | GEN_SWEEP_TO) { 3 } else { 2 };
            let point = (digits - 1 - k >= GEN_DECIMALS[i] as i32) as i32;
            let x = 298 - (unit + (digits - k) + point) * 9;
            fill(d, x, y + 15, 9, 2, WARN)?;
        }
    }
    // Where the six rows are in the list.
    let (bar_y, bar_h) = (top, SHOWN as i32 * pitch - 1);
    fill(d, 309, bar_y, 2, bar_h as u32, GRID)?;
    let thumb = bar_h * SHOWN as i32 / GEN_ROWS.len() as i32;
    fill(d, 309, bar_y + (bar_h - thumb) * first as i32 / (GEN_ROWS.len() - SHOWN) as i32, 2, thumb as u32, ACCENT)?;
    let hint_text = if app.gen_digit.is_some() {
        "LEFT/RIGHT digit   UP/DOWN change   ENTER done"
    } else if app.gen_row as usize == GEN_PRESET {
        "RUN on/off   LEFT/RIGHT choose   ENTER apply"
    } else if matches!(app.gen_row as usize, GEN_FREQ | GEN_OFFSET | GEN_DUTY | GEN_SWEEP_TO) {
        "RUN on/off   LEFT/RIGHT change   ENTER digits"
    } else {
        "RUN on/off   UP/DOWN row   LEFT/RIGHT change"
    };
    hint(d, app, hint_text)
}

fn usb_confirm<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    title_bar(d, app, "USB TRANSFER")?;
    let f = &ascii::FONT_10X20;
    label(d, "Recording is running", 160, 60, f, WARN, Alignment::Center)?;
    if let Some(log) = &app.log {
        label(d, text!("LOG{:04}.CSV, {} rows", log.number, log.rows), 160, 90, &ascii::FONT_7X13, TEXT,
            Alignment::Center)?;
    }
    label(d, "ENTER: stop it and connect", 160, 130, &ascii::FONT_9X15, TEXT, Alignment::Center)?;
    label(d, "POWER: keep recording", 160, 152, &ascii::FONT_9X15, DIM, Alignment::Center)?;
    hint(d, app, "")
}

/// Volts from millivolts, with a unit that fits.
fn volts(mv: f32) -> Buf {
    let a = if mv < 0.0 { -mv } else { mv };
    if a >= 10_000.0 {
        Buf::new(format_args!("{:.1}V", mv / 1000.0))
    } else if a >= 1000.0 {
        Buf::new(format_args!("{:.2}V", mv / 1000.0))
    } else {
        Buf::new(format_args!("{:.0}mV", mv))
    }
}

/// Frequency from mHz.
fn hertz(mhz: u64) -> Buf {
    let hz = mhz as f64 / 1000.0;
    if hz >= 1e6 {
        Buf::new(format_args!("{:.3}MHz", hz / 1e6))
    } else if hz >= 1e3 {
        Buf::new(format_args!("{:.3}kHz", hz / 1e3))
    } else {
        Buf::new(format_args!("{:.2}Hz", hz))
    }
}

/// A time with its unit, e.g. "-2.000ms" or "500.0ns".
fn seconds(t: f64) -> Buf {
    match t.abs() {
        a if a >= 1.0 => Buf::new(format_args!("{t:.3}s")),
        a if a >= 1e-3 => Buf::new(format_args!("{:.3}ms", t * 1e3)),
        a if a >= 1e-6 => Buf::new(format_args!("{:.3}us", t * 1e6)),
        _ => Buf::new(format_args!("{:.1}ns", t * 1e9)),
    }
}

fn scope<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    use crate::scope::{Edge, Focus, TrigMode, DIV, DIVS_X, DIVS_Y, WIDTH};
    const CURSOR: [Rgb565; 2] = CURSORS;
    let s = &app.scope;
    let tb = s.timebase();
    let rolling = tb.roll;
    let mv = s.mv_div();
    let range = if mv >= 1000 { Buf::new(format_args!("{}V", mv / 1000)) } else { Buf::new(format_args!("{}mV", mv)) };
    let fft = app.scope_fft;
    let sp = app.scope_spectrum.as_ref().filter(|_| fft && !rolling);
    title_bar(d, app, text!("{} {} {}{}{}", range.as_str(), tb.name, if s.dc { "DC" } else { "AC" },
        if s.x10 { " x10" } else { "" }, if fft { " FFT" } else { "" }))?;
    // Grid: 12 by 8 divisions of 25 px, dotted; the middle lines denser.
    let (x0, y0) = (10, 25);
    let (w, h) = (DIV * DIVS_X, DIV * DIVS_Y);
    for i in 0..=DIVS_X {
        let x = x0 + i * DIV;
        let step = if i == DIVS_X / 2 { 2 } else { 5 };
        for y in (y0..=y0 + h).step_by(step) {
            fill(d, x, y, 1, 1, GRID)?;
        }
    }
    for j in 0..=DIVS_Y {
        let y = y0 + j * DIV;
        let step = if j == DIVS_Y / 2 { 2 } else { 5 };
        for x in (x0..=x0 + w).step_by(step) {
            fill(d, x, y, 1, 1, GRID)?;
        }
    }
    // Corrected code 228 is the top line, 28 the bottom.
    let y_of = |code: i32| (y0 + 228 - code).clamp(y0, y0 + h);
    if let Some(sp) = sp {
        // The spectrum: 10 dB a division down from the top, filled.
        for x in 0..WIDTH {
            let bar = (h - sp.below[x] as i32 * DIV / 20).max(0);
            if bar > 0 {
                fill(d, x0 + x as i32, y0 + h - bar, 1, bar as u32, TRACE)?;
            }
        }
    } else if let (false, Some(t)) = (fft, &app.scope_trace) {
        // A kept trace follows the position set since it was taken.
        let shift = (s.pos - t.pos) as i32;
        let y_of = |code: i32| y_of(code + shift);
        let mut prev: Option<i32> = None;
        for x in 0..WIDTH {
            let (lo, hi) = (t.lo[x] as i32, t.hi[x] as i32);
            if lo > hi {
                // Outside the capture.
                prev = None;
                continue;
            }
            // Joined to the last column so steep edges stay one line.
            let (a, b) = match prev {
                Some(p) => (lo.min(p), hi.max(p)),
                None => (lo, hi),
            };
            let (ya, yb) = (y_of(b), y_of(a));
            fill(d, x0 + x as i32, ya, 1, (yb - ya + 1) as u32, TRACE)?;
            prev = Some((lo + hi) / 2);
        }
    }
    // Markers: 0 V on the left, the trigger level on the right, the trigger
    // point at the top.
    let zero = y_of(128 + s.pos as i32);
    for i in (0..4).filter(|_| !fft) {
        fill(d, 2 + i, zero - (3 - i), 1, (2 * (3 - i) + 1) as u32, TRACE)?;
    }
    // The level the trigger used: Auto may have taken the signal's middle.
    let auto = app.scope_trace.as_ref().and_then(|t| t.auto_level).filter(|_| s.mode == TrigMode::Auto);
    let level = auto.unwrap_or(s.level as f32);
    let lvl = y_of(128 + s.pos as i32 + level as i32);
    for i in (0..4).filter(|_| !fft) {
        fill(d, 317 - i, lvl - (3 - i), 1, (2 * (3 - i) + 1) as u32, WARN)?;
    }
    // The trigger point on top; at an edge, pointing out, when shifted off.
    let tx = w / 2 - s.hpos as i32;
    if rolling || fft {
        // No trigger: the newest sample is at the right edge; no time.
    } else if (0..=w).contains(&tx) {
        fill(d, x0 + tx - 2, y0, 5, 3, WARN)?;
    } else {
        // A small triangle, its tip at the edge.
        for i in 0..4 {
            let x = if tx < 0 { x0 + i } else { x0 + w - i };
            fill(d, x, y0 + 4 - i, 1, (2 * i + 1) as u32, WARN)?;
        }
    }
    // Cursors, while they are being moved: dotted lines, B over A.
    let k = &app.scope_cursors;
    let cursors = matches!(app.scope_focus, Focus::CursorA | Focus::CursorB);
    if cursors {
        for i in 0..2 {
            let x = x0 + k.x[i] as i32;
            for y in (y0..=y0 + h).step_by(3) {
                fill(d, x, y, 1, 1, CURSOR[i])?;
            }
            if fft {
                continue;
            }
            let y = y_of(k.code[i] as i32);
            for x in (x0..=x0 + w).step_by(3) {
                fill(d, x, y, 1, 1, CURSOR[i])?;
            }
        }
    }
    // What the keys do now (cursor values while moving them), and the run
    // state.
    // The focus by name, then what the keys do (the cursor's own time and
    // level while moving it).
    let name = match app.scope_focus {
        Focus::Scale => "SCALE",
        Focus::Position => "POSITION",
        Focus::Trigger => "TRIGGER",
        Focus::Measure => "MEASURE",
        Focus::CursorA => "CURSOR A",
        Focus::CursorB => "CURSOR B",
    };
    let i = (app.scope_focus == Focus::CursorB) as usize;
    // In the spectrum a cursor reads frequency and level at its column.
    let at = |x: i16| sp.map(|sp| (hertz((sp.hz(x as usize) * 1e3) as u64), sp.dbv(x as usize)));
    let what = match app.scope_focus {
        Focus::Scale if fft => Buf::new(format_args!("10dB/div  UP/DN top  L/R span")),
        Focus::CursorA | Focus::CursorB if fft => match at(k.x[i]) {
            Some((f, db)) => Buf::new(format_args!("f {}  {:.1}dBV", f.as_str(), db)),
            None => Buf::new(format_args!("no spectrum yet")),
        },
        Focus::Scale => Buf::new(format_args!("UP/DN V/div  L/R time")),
        Focus::Position => Buf::new(format_args!("UP/DN vertical  L/R time shift")),
        Focus::Trigger => Buf::new(format_args!("UP/DN level  L edge  R mode")),
        Focus::Measure => Buf::new(format_args!("all measurements")),
        _ => Buf::new(format_args!("t {}  {}", seconds(k.time(s, i)).as_str(), volts(k.mv(s, i)).as_str())),
    };
    let badge = match app.scope_focus {
        Focus::CursorA | Focus::CursorB => CURSOR[i],
        _ => ACCENT,
    };
    let bw = name.len() as i32 * 6 + 6;
    fill(d, x0 + 1, y0 + 1, bw as u32, 11, badge)?;
    label(d, name, x0 + 4, y0 + 2, &ascii::FONT_6X10, BG, Alignment::Left)?;
    fill(d, x0 + 1 + bw, y0 + 1, what.as_str().len() as u32 * 6 + 6, 11, BG)?;
    label(d, what.as_str(), x0 + 4 + bw, y0 + 2, &ascii::FONT_6X10, badge, Alignment::Left)?;
    // Just after ENTER, the name big in the middle.
    if app.scope_banner.is_some() {
        let bw = name.len() as u32 * 10 + 24;
        fill(d, x0 + (w - bw as i32) / 2, y0 + h / 2 + 10, bw, 26, PANEL)?;
        label(d, name, x0 + w / 2, y0 + h / 2 + 13, &ascii::FONT_10X20, badge, Alignment::Center)?;
    }
    if fft && rolling {
        let why = "NO SPECTRUM IN ROLL MODE";
        let w = why.len() as u32 * 7 + 12;
        fill(d, x0 + (WIDTH as i32 - w as i32) / 2, y0 + h / 2 - 22, w, 17, PANEL)?;
        label(d, why, x0 + WIDTH as i32 / 2, y0 + h / 2 - 20, &ascii::FONT_7X13, WARN, Alignment::Center)?;
    }
    let waiting = app.scope_waiting.filter(|_| app.scope_run && s.mode != TrigMode::Auto);
    let state = match (app.scope_run, app.scope_trace.as_ref().map(|t| t.triggered)) {
        (false, _) => ("STOP", BAD),
        _ if rolling => ("ROLL", GOOD),
        (true, Some(false)) => ("TRIG?", WARN),
        _ if waiting.is_some() => ("TRIG?", WARN),
        _ => ("RUN", GOOD),
    };
    // Normal or Single waiting: why, if the level misses the signal.
    if let Some(m) = waiting {
        let lv = s.mv(128.0 + s.pos as f32 + s.level as f32);
        let why = if lv > m.max_mv {
            "LEVEL ABOVE THE SIGNAL"
        } else if lv < m.min_mv {
            "LEVEL BELOW THE SIGNAL"
        } else {
            "WAITING FOR A TRIGGER"
        };
        let w = why.len() as u32 * 7 + 12;
        fill(d, x0 + (WIDTH as i32 - w as i32) / 2, y0 + h / 2 - 22, w, 17, PANEL)?;
        label(d, why, x0 + WIDTH as i32 / 2, y0 + h / 2 - 20, &ascii::FONT_7X13, WARN, Alignment::Center)?;
    }
    fill(d, x0 + w - 34, y0 + 1, 33, 11, BG)?;
    label(d, state.0, x0 + w - 2, y0 + 2, &ascii::FONT_6X10, state.1, Alignment::Right)?;
    let meas = app.scope_trace.as_ref().map(|t| &t.meas).or(waiting.as_ref());
    // All the measurements, in a box over the grid.
    if app.scope_focus == Focus::Measure {
        let (bx, by) = (x0 + 4, y0 + 15);
        fill(d, bx, by, 292, 49, PANEL)?;
        match meas {
            None => label(d, "No capture yet", bx + 146, by + 19, &ascii::FONT_6X10, DIM, Alignment::Center)?,
            Some(m) => {
                let none = || Buf::new(format_args!("-"));
                let rows = [
                    ("Max", volts(m.max_mv), "Min", volts(m.min_mv)),
                    ("Vpp", volts(m.max_mv - m.min_mv), "Avg", volts(m.avg_mv)),
                    ("RMS", volts(m.rms_mv), "Freq", m.mhz.map_or_else(none, hertz)),
                    ("Period", m.mhz.map_or_else(none, |f| seconds(1e3 / f as f64)), "Duty",
                        m.duty.map_or_else(none, |d| Buf::new(format_args!("{:.1}%", d * 100.0)))),
                ];
                for (j, (a, va, b, vb)) in rows.iter().enumerate() {
                    let y = by + 3 + j as i32 * 11;
                    label(d, a, bx + 6, y, &ascii::FONT_6X10, DIM, Alignment::Left)?;
                    label(d, va.as_str(), bx + 138, y, &ascii::FONT_6X10, TEXT, Alignment::Right)?;
                    label(d, b, bx + 154, y, &ascii::FONT_6X10, DIM, Alignment::Left)?;
                    label(d, vb.as_str(), bx + 286, y, &ascii::FONT_6X10, TEXT, Alignment::Right)?;
                }
            }
        }
    }
    if app.notice.is_some() {
        return footer(d, app);
    }
    // Cursor differences, or the measurements, on the left; the trigger on
    // the right.
    if let (true, Some(sp)) = (fft, sp) {
        if cursors {
            let df = (sp.hz(k.x[1] as usize) - sp.hz(k.x[0] as usize)).abs();
            return label(d, text!("dF {}  A {:.1}dBV  B {:.1}dBV", hertz((df * 1e3) as u64).as_str(),
                sp.dbv(k.x[0] as usize), sp.dbv(k.x[1] as usize)), 4, 228, &ascii::FONT_6X10, TEXT, Alignment::Left);
        }
        label(d, text!("PEAK {} {:.1}dBV", hertz((sp.peak_hz * 1e3) as u64).as_str(), sp.peak_dbv), 4, 228,
            &ascii::FONT_6X10, TEXT, Alignment::Left)?;
        let per = hertz((sp.span_hz / DIVS_X as f64 * 1e3) as u64);
        return label(d, text!("top {:+}dBV  {}/div", sp.top_dbv, per.as_str()), 316, 228, &ascii::FONT_6X10, WARN,
            Alignment::Right);
    }
    if cursors {
        let dt = k.time(s, 1) - k.time(s, 0);
        let inv = if dt != 0.0 { hertz((1e3 / dt.abs()) as u64) } else { Buf::new(format_args!("-")) };
        label(d, text!("dT {}  1/dT {}  dV {}", seconds(dt).as_str(), inv.as_str(), volts(k.mv(s, 1) - k.mv(s, 0)).as_str()),
            4, 228, &ascii::FONT_6X10, TEXT, Alignment::Left)?;
        return Ok(());
    }
    if let Some(m) = meas {
        let f = m.mhz.map_or(Buf::new(format_args!("-")), hertz);
        let vpp = volts(m.max_mv - m.min_mv);
        let avg = volts(m.avg_mv);
        label(d, text!("f {}  pp {}  avg {}", f.as_str(), vpp.as_str(), avg.as_str()), 4, 228, &ascii::FONT_6X10,
            if m.clipped { BAD } else { TEXT }, Alignment::Left)?;
    }
    let mode = match s.mode {
        TrigMode::Auto => "AUTO",
        TrigMode::Normal => "NORM",
        TrigMode::Single => "SNGL",
    };
    if rolling {
        return label(d, "ROLL", 316, 228, &ascii::FONT_6X10, WARN, Alignment::Right);
    }
    let lv = volts(s.mv(128.0 + s.pos as f32 + level));
    let mode = if auto.is_some() { "AUTO 50%" } else { mode };
    label(d, text!("{} {} {}", mode, if s.edge == Edge::Rising { "/" } else { "\\" }, lv.as_str()), 316, 228,
        &ascii::FONT_6X10, WARN, Alignment::Right)
}

fn value<D: DrawTarget<Color = Rgb565>>(d: &mut D, r: &Reading) -> Result<(), D::Error> {
    let word = match r.value {
        Value::Number { counts, decimals } => {
            big_number(d, 262, 36, counts, decimals, TEXT)?;
            // Bar graph over the full 20000-count scale.
            let len = (counts.unsigned_abs().min(20000) * HISTORY as u32) / 20000;
            fill(d, 10, 122, HISTORY as u32, 8, PANEL)?;
            fill(d, 10, 122, len, 8, if counts < 0 { WARN } else { ACCENT })?;
            for i in 0..=10 {
                fill(d, 10 + i * 30 - (i == 10) as i32, 131, 1, if i % 5 == 0 { 5 } else { 3 }, DIM)?;
            }
            None
        }
        Value::Overload => Some(("OVERLOAD", WARN)),
        Value::AutoIdle => Some(("AUTO", DIM)),
        Value::Blank => Some(("", DIM)),
        Value::Other => Some(("- - -", DIM)),
    };
    if let Some((s, c)) = word {
        label(d, s, 160, 66, &ascii::FONT_10X20, c, Alignment::Center)?;
    }
    label(d, coupling(r), 312, 38, &ascii::FONT_10X20, ACCENT, Alignment::Right)?;
    label(d, r.unit.label(), 312, 92, &ascii::FONT_10X20, TEXT, Alignment::Right)
}

pub fn draw<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    d.clear(BG)?;
    match app.screen {
        Screen::Dmm => dmm(d, app),
        Screen::Menu => menu(d, app),
        Screen::Settings => settings(d, app),
        Screen::Storage => storage(d, app),
        Screen::Usb => usb(d, app),
        Screen::UsbConfirm => usb_confirm(d, app),
        Screen::Files => files(d, app),
        Screen::Scope => scope(d, app),
        Screen::Generator => generator(d, app),
        Screen::Viewer => viewer(d, app),
    }
}

/// A value with about four digits, e.g. "-2.500" or "1234".
fn value4(v: f32) -> Buf {
    match v.abs() {
        a if a >= 1000.0 => Buf::new(format_args!("{v:.0}")),
        a if a >= 100.0 => Buf::new(format_args!("{v:.1}")),
        a if a >= 10.0 => Buf::new(format_args!("{v:.2}")),
        _ => Buf::new(format_args!("{v:.3}")),
    }
}

/// A span of time, e.g. "45.0s", "12m34s" or "2h05m".
fn duration(s: f32) -> Buf {
    let n = s as u32;
    match n {
        _ if s < 1.0 => seconds(s as f64),
        0..=59 => Buf::new(format_args!("{s:.1}s")),
        60..=3599 => Buf::new(format_args!("{}m{:02}s", n / 60, n % 60)),
        _ => Buf::new(format_args!("{}h{:02}m", n / 3600, n / 60 % 60)),
    }
}

fn viewer<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    use crate::view::{Kind, GRAPH_W, ROWS};
    let Some(v) = &app.opened else { return Ok(()) };
    let small = &ascii::FONT_6X10;
    match (v.kind, v.graph_on, &v.graph) {
        (Kind::Picture, ..) => {
            // The firmware draws the picture over this.
            title_bar(d, app, name83(&v.name).as_str())?;
            if v.picture.is_none() {
                label(d, "Not a screenshot of this firmware", 160, 100, small, WARN, Alignment::Center)?;
                label(d, "(320x240 16-bit BMP)", 160, 114, small, DIM, Alignment::Center)?;
            }
            hint(d, app, "ENTER/POWER back")
        }
        (Kind::Log, true, Some(g)) => {
            title_bar(d, app, name83(&v.name).as_str())?;
            let unit = g.unit.as_str();
            label(d, text!("{} rows  {}{}", g.points, duration(g.seconds).as_str(), if g.mixed { "  units mixed" } else { "" }),
                10, 27, small, DIM, Alignment::Left)?;
            label(d, text!("min {}  avg {}  max {} {}", value4(g.min).as_str(), value4(g.avg).as_str(),
                value4(g.max).as_str(), unit), 10, 39, small, TEXT, Alignment::Left)?;
            // The values: 0 at the bottom of the box, 255 at the top.
            let (x0, y0, h) = (10, 56, 160);
            fill(d, x0, y0, GRAPH_W as u32, 1, GRID)?;
            fill(d, x0, y0 + h, GRAPH_W as u32, 1, GRID)?;
            fill(d, x0, y0 + h / 2, GRAPH_W as u32, 1, PANEL)?;
            let y_of = |c: u8| y0 + h - c as i32 * h / 255;
            let w = GRAPH_W as i32 / g.cols as i32;
            let mut prev: Option<i32> = None;
            for x in 0..g.cols {
                let (lo, hi) = (y_of(g.lo[x]), y_of(g.hi[x]));
                let (top, bottom) = match prev {
                    Some(p) => (hi.min(p), lo.max(p)),
                    None => (hi, lo),
                };
                fill(d, x0 + x as i32 * w, top, w.max(1) as u32, (bottom - top + 1) as u32, ACCENT)?;
                prev = Some((lo + hi) / 2);
            }
            label(d, value4(g.max).as_str(), 308, y0 + 2, small, DIM, Alignment::Right)?;
            label(d, value4(g.min).as_str(), 308, y0 + h - 11, small, DIM, Alignment::Right)?;
            hint(d, app, "ENTER text   POWER back")
        }
        _ => {
            title_bar(d, app, name83(&v.name).as_str())?;
            if v.rows == 0 {
                label(d, if v.size == 0 { "(empty)" } else { "Reading..." }, 160, 100, small, DIM, Alignment::Center)?;
            }
            for (i, line) in v.text.iter().enumerate() {
                label(d, line.as_str(), 4, 27 + i as i32 * 11, small, TEXT, Alignment::Left)?;
            }
            // Where the page is in the file.
            if v.rows > ROWS as u32 {
                let (bar_y, bar_h) = (26, ROWS as i32 * 11);
                fill(d, 316, bar_y, 2, bar_h as u32, GRID)?;
                let thumb = (bar_h * ROWS as i32 / v.rows as i32).max(4);
                let at = (bar_h - thumb) * v.top as i32 / v.last_top().max(1) as i32;
                fill(d, 316, bar_y + at, 2, thumb as u32, ACCENT)?;
            }
            hint(d, app, if v.kind == Kind::Log {
                "UP/DOWN line  LEFT/RIGHT page  ENTER graph"
            } else {
                "UP/DOWN line   LEFT/RIGHT page   POWER back"
            })
        }
    }
}

fn dmm<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    header(d, app)?;
    let shown = app.shown();
    if app.view == View::Graph {
        match &shown {
            Some(r) => small_value(d, r)?,
            None => label(d, "NO DATA", 160, 30, &ascii::FONT_10X20, DIM, Alignment::Center)?,
        }
        graph(d, app, 56, 164, true)?;
        return footer(d, app);
    }
    match &shown {
        Some(r) => value(d, r)?,
        None => label(d, "NO DATA", 160, 66, &ascii::FONT_10X20, DIM, Alignment::Center)?,
    }
    let unit = shown.map_or(Unit::None, |r| r.unit);
    let s = &app.stats;
    let some = |v| (s.count > 0).then_some(v);
    cell(d, 10, "MIN", some(s.min), unit)?;
    cell(d, 110, "AVG", some(s.avg()), unit)?;
    cell(d, 210, "MAX", some(s.max), unit)?;
    graph(d, app, 178, 46, false)?;
    footer(d, app)
}

fn footer<D: DrawTarget<Color = Rgb565>>(d: &mut D, app: &App) -> Result<(), D::Error> {
    if let Some((text, _)) = &app.notice {
        fill(d, 0, 224, WIDTH, 16, WARN)?;
        return label(d, text.as_str(), 160, 226, &ascii::FONT_7X13_BOLD, BG, Alignment::Center);
    }
    let foot = concat!("dst210-rs ", env!("CARGO_PKG_VERSION"));
    label(d, foot, 10, 228, &ascii::FONT_6X10, DIM, Alignment::Left)?;
    if let Some((key, long)) = app.last_key {
        let s = Buf::new(format_args!("{key:?}{}", if long { " long" } else { "" }));
        label(d, s.as_str(), 310, 228, &ascii::FONT_6X10, DIM, Alignment::Right)?;
    }
    Ok(())
}

/// Screen shown while the device is off and charging.
/// The boot logo, with the name and the version under it.
pub fn draw_logo<D: DrawTarget<Color = Rgb565>>(d: &mut D) -> Result<(), D::Error> {
    use embedded_graphics::pixelcolor::raw::RawU16;
    let all = Rectangle::new(Point::zero(), Size::new(WIDTH, HEIGHT));
    d.fill_contiguous(&all, crate::logo::pixels().map(|c| Rgb565::from(RawU16::new(c))))?;
    // The name in gold with a glow.
    for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
        label(d, "WHITE FOX", 160 + dx, 206 + dy, &ascii::FONT_10X20, rgb(110, 80, 30), Alignment::Center)?;
    }
    label(d, "WHITE FOX", 160, 206, &ascii::FONT_10X20, rgb(255, 236, 190), Alignment::Center)?;
    label(d, concat!("dst210-rs ", env!("CARGO_PKG_VERSION")), 160, 230, &ascii::FONT_6X10, DIM, Alignment::Center)
}

pub fn draw_charging<D: DrawTarget<Color = Rgb565>>(d: &mut D, battery: u8) -> Result<(), D::Error> {
    d.clear(Rgb565::BLACK)?;
    fill(d, 110, 90, 100, 48, DIM)?;
    fill(d, 210, 104, 6, 20, DIM)?;
    fill(d, 113, 93, 94, 42, Rgb565::BLACK)?;
    fill(d, 115, 95, battery.min(100) as u32 * 90 / 100, 38, GOOD)?;
    label(d, text!("Charging {battery}%"), 160, 150, &ascii::FONT_10X20, TEXT, Alignment::Center)
}

