//! Text that goes into files: lines of SAVED.TXT and of CSV logs.

use core::fmt::Write;

use crate::dmm::{Coupling, Reading, Unit, Value, POW10};

/// Every SAVED.TXT line has this length with CR LF, so its number follows
/// from the file size.
pub const SAVED_LINE: usize = 102;

/// Fixed buffer that drops what does not fit.
#[derive(Clone, Copy, Debug)]
pub struct Line<const N: usize> {
    pub data: [u8; N],
    pub len: usize,
}

impl<const N: usize> Default for Line<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Line<N> {
    pub const fn new() -> Self {
        Line { data: [0; N], len: 0 }
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
    pub fn clear(&mut self) {
        self.len = 0;
    }
    pub fn room(&self) -> usize {
        N - self.len
    }
    pub fn push(&mut self, b: &[u8]) {
        let n = b.len().min(self.room());
        self.data[self.len..self.len + n].copy_from_slice(&b[..n]);
        self.len += n;
    }
}

impl<const N: usize> From<&str> for Line<N> {
    fn from(s: &str) -> Self {
        let mut l = Line::new();
        l.push(s.as_bytes());
        l
    }
}

/// Stored name of log `n`: `LOGnnnn CSV`.
pub fn log_name(n: u32) -> [u8; 11] {
    numbered(b"LOG", n, b"CSV")
}

/// `PPPnnnn.EXT` as a stored 8.3 name.
pub fn numbered(prefix: &[u8; 3], n: u32, ext: &[u8; 3]) -> [u8; 11] {
    let mut name = *b"XXX0000 XXX";
    name[..3].copy_from_slice(prefix);
    name[8..].copy_from_slice(ext);
    for (i, d) in [1000, 100, 10, 1].into_iter().enumerate() {
        name[3 + i] = b'0' + (n / d % 10) as u8;
    }
    name
}

/// A stored 8.3 name shown as `NAME.EXT`.
pub struct Name83<'a>(pub &'a [u8; 11]);

impl core::fmt::Display for Name83<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        fn part(b: &[u8]) -> &str {
            let end = b.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
            core::str::from_utf8(&b[..end]).unwrap_or("?")
        }
        let (name, ext) = (part(&self.0[..8]), part(&self.0[8..]));
        if ext.is_empty() { f.write_str(name) } else { write!(f, "{name}.{ext}") }
    }
}

impl<const N: usize> Write for Line<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.push(s.as_bytes());
        Ok(())
    }
}

/// Fixed-point number with the given separator.
fn number<const N: usize>(out: &mut Line<N>, counts: i32, decimals: u8, sep: char) {
    let p = POW10[decimals as usize] as u32;
    let a = counts.unsigned_abs();
    let sign = if counts < 0 { "-" } else { "" };
    if decimals == 0 {
        let _ = write!(out, "{sign}{a}");
    } else {
        let w = decimals as usize;
        let _ = write!(out, "{sign}{}{sep}{:0w$}", a / p, a % p);
    }
}

/// Base-unit value in `unit` with `decimals` digits after the point.
fn scaled<const N: usize>(out: &mut Line<N>, v: f32, unit: Unit, decimals: u8) {
    let x = v / unit.scale() * POW10[decimals as usize] as f32;
    let counts = (x + if x < 0.0 { -0.5 } else { 0.5 }) as i32;
    number(out, counts, decimals, '.');
}

pub fn coupling(c: Coupling) -> &'static str {
    match c {
        Coupling::Dc => "DC",
        Coupling::Ac => "AC",
        Coupling::None => "",
    }
}

/// What is saved by a long RUN/SAVE press.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub ms: u32,
    pub mode: &'static str,
    pub reading: Reading,
    /// Min, average, max in base units.
    pub stats: Option<(f32, f32, f32)>,
}

/// One SAVED.TXT line, number `n`, padded to `SAVED_LINE` with CR LF.
pub fn saved_line(n: u32, s: &Snapshot) -> Line<SAVED_LINE> {
    let mut l = Line::<SAVED_LINE>::new();
    let t = s.ms / 1000;
    let _ = write!(l, "{n:04}  {:02}:{:02}:{:02}  ", t / 3600, t / 60 % 60, t % 60);
    let _ = write!(l, "{:<14} ", Line::<20>::from_parts(s.mode, coupling(s.reading.coupling)).as_str());
    let unit = s.reading.unit;
    let decimals = match s.reading.value {
        Value::Number { counts, decimals } => {
            let mut v = Line::<16>::new();
            number(&mut v, counts, decimals, '.');
            let _ = write!(l, "{:>9} {:<5}", v.as_str(), unit.label());
            decimals
        }
        Value::Overload => {
            let _ = write!(l, "{:>9} {:<5}", "OL", unit.label());
            3
        }
        _ => {
            let _ = write!(l, "{:>9} {:<5}", "---", "");
            3
        }
    };
    if let Some((min, avg, max)) = s.stats {
        for (name, v) in [("min", min), ("avg", avg), ("max", max)] {
            let _ = write!(l, " {name} ");
            scaled(&mut l, v, unit, decimals);
        }
    }
    l.len = l.len.min(SAVED_LINE - 2);
    while l.len < SAVED_LINE - 2 {
        l.push(b" ");
    }
    l.push(b"\r\n");
    l
}

impl<const N: usize> Line<N> {
    fn from_parts(a: &str, b: &str) -> Self {
        let mut l = Self::new();
        l.push(a.as_bytes());
        if !b.is_empty() {
            l.push(b" ");
            l.push(b.as_bytes());
        }
        l
    }
}

/// CSV header. The layout is the international one: `,` between fields and a
/// decimal point.
pub const CSV_HEADER: &str = "time_s,value,unit,mode\r\n";

/// One CSV row, or nothing for readings without a value.
pub fn csv_line<const N: usize>(out: &mut Line<N>, since_ms: u32, r: &Reading) -> bool {
    let (sep, dec) = (',', '.');
    let mut row = Line::<48>::new();
    number(&mut row, (since_ms / 100) as i32, 1, dec);
    let _ = write!(row, "{sep}");
    match r.value {
        Value::Number { counts, decimals } => number(&mut row, counts, decimals, dec),
        Value::Overload => row.push(b"OL"),
        _ => return false,
    }
    let _ = write!(row, "{sep}{}{sep}{}\r\n", r.unit.label(), coupling(r.coupling));
    if row.len > out.room() {
        return false;
    }
    out.push(row.as_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmm::Mode;

    fn volts(counts: i32, decimals: u8) -> Reading {
        Reading { value: Value::Number { counts, decimals }, unit: Unit::Volt, coupling: Coupling::Dc, mode: Mode::Voltage }
    }

    #[test]
    fn saved_lines_have_one_length() {
        let s = Snapshot { ms: 754_000, mode: "VOLTAGE", reading: volts(12345, 3), stats: Some((12.3, 12.321, 12.4)) };
        let l = saved_line(3, &s);
        assert_eq!(l.len, SAVED_LINE);
        assert!(l.as_str().starts_with("0003  00:12:34  VOLTAGE DC        12.345 V     min 12.300 avg 12.321 max 12.400"), "{}", l.as_str());
        assert!(l.as_str().ends_with(" \r\n"));
        let o = Snapshot { reading: Reading { value: Value::Overload, ..volts(0, 0) }, stats: None, ..s };
        assert_eq!(saved_line(10_000, &o).len, SAVED_LINE);
    }

    #[test]
    fn csv_rows() {
        let mut out = Line::<64>::new();
        assert!(csv_line(&mut out, 12_345, &volts(-1234, 3)));
        assert_eq!(out.as_str(), "12.3,-1.234,V,DC\r\n");
        out.clear();
        assert!(csv_line(&mut out, 500, &volts(7, 0)));
        assert_eq!(out.as_str(), "0.5,7,V,DC\r\n");
        let blank = Reading { value: Value::Blank, ..volts(0, 0) };
        assert!(!csv_line(&mut out, 0, &blank));
        let mut small = Line::<8>::new();
        assert!(!csv_line(&mut small, 0, &volts(1, 0)), "no partial rows");
        assert_eq!(small.len, 0);
    }
}
