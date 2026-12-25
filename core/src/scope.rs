//! Oscilloscope: ranges, timebases, the factory calibration, and turning a
//! capture into a trace on the screen with its trigger and measurements.
//!
//! The front end puts the input on an 8-bit ADC; 25 codes make a division,
//! and code 128 plus the position is 0 V (as the factory firmware has it).

/// Pixels (and corrected ADC codes) per division.
pub const DIV: i32 = 25;
pub const DIVS_X: i32 = 12;
pub const DIVS_Y: i32 = 8;
/// Trace width, pixels.
pub const WIDTH: usize = (DIV * DIVS_X) as usize;
/// Capture buffer, bytes: one ring, or four of `SEG` at 48 MSa/s.
pub const CAPTURE: usize = 16_384;
pub const SEG: usize = CAPTURE / 4;
/// Vertical position limit, codes either way from the middle.
pub const POS_MAX: i16 = 100;
/// Whether `v` is a read torn between two outputs of the converter where
/// the signal is flat two samples either way: each bit from one of two
/// values next to its neighbours (on 0x7F/0x80 that is any value). On an
/// edge a torn read cannot be told from a fast signal: neighbours either
/// side of 0x80 mix into almost anything, a real peak among them.
fn torn(v: u8, p: u8, q: u8, flat: bool) -> bool {
    let mix = |a: u8, b: u8| (v ^ a) & (v ^ b) == 0;
    let (lo, hi) = (p.min(q).saturating_sub(1), p.max(q).saturating_add(1));
    flat && (lo..=hi).any(|a| (a..=hi).any(|b| mix(a, b)))
}

/// How far outside its neighbours a sample must be to be mended.
const MEND_OFF: u8 = 6;
/// Trigger level limit, codes either way from 0 V.
pub const LEVEL_MAX: i16 = 200;

/// Volts per division: label and mV.
pub const VRANGES: [(&str, u32); 10] = [
    ("10mV", 10),
    ("20mV", 20),
    ("50mV", 50),
    ("100mV", 100),
    ("200mV", 200),
    ("500mV", 500),
    ("1V", 1000),
    ("2V", 2000),
    ("5V", 5000),
    ("10V", 10_000),
];

/// One timebase: time per division and how the ADC is clocked. `fast` is
/// four DMA channels a quarter clock apart, 48 MSa/s; otherwise TMR4 clocks
/// the ADC at 240 MHz / ((psc + 1)(arr + 1)) and one channel takes every
/// sample.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timebase {
    pub name: &'static str,
    pub ns_div: u64,
    pub fast: bool,
    /// Chart recorder: samples go onto the screen as they come, no trigger.
    pub roll: bool,
    pub psc: u16,
    pub arr: u16,
}

const fn tb(name: &'static str, ns_div: u64, psc: u16, arr: u16) -> Timebase {
    Timebase { name, ns_div, fast: false, roll: false, psc, arr }
}

/// A chart-recorder time base: 6 kSa/s into the ring, read as it fills.
const fn roll(name: &'static str, ns_div: u64) -> Timebase {
    Timebase { name, ns_div, fast: false, roll: true, psc: 399, arr: 99 }
}

const fn fast(name: &'static str, ns_div: u64) -> Timebase {
    Timebase { name, ns_div, fast: true, roll: false, psc: 0, arr: 4 }
}

pub const TIMEBASES: [Timebase; 26] = [
    fast("100ns", 100),
    fast("200ns", 200),
    fast("500ns", 500),
    fast("1us", 1_000),
    fast("2us", 2_000),
    fast("5us", 5_000),
    fast("10us", 10_000),
    tb("20us", 20_000, 0, 9),
    tb("50us", 50_000, 1, 9),
    tb("100us", 100_000, 3, 9),
    tb("200us", 200_000, 9, 9),
    tb("500us", 500_000, 19, 9),
    tb("1ms", 1_000_000, 3, 99),
    tb("2ms", 2_000_000, 9, 99),
    tb("5ms", 5_000_000, 19, 99),
    tb("10ms", 10_000_000, 39, 99),
    tb("20ms", 20_000_000, 99, 99),
    tb("50ms", 50_000_000, 199, 99),
    tb("100ms", 100_000_000, 399, 99),
    roll("200ms", 200_000_000),
    roll("500ms", 500_000_000),
    roll("1s", 1_000_000_000),
    roll("2s", 2_000_000_000),
    roll("5s", 5_000_000_000),
    roll("10s", 10_000_000_000),
    roll("20s", 20_000_000_000),
];

impl Timebase {
    /// Samples per second.
    pub fn rate(&self) -> u64 {
        if self.fast {
            48_000_000
        } else {
            240_000_000 / ((self.psc as u64 + 1) * (self.arr as u64 + 1))
        }
    }

    /// Samples per pixel.
    pub fn per_px(&self) -> f32 {
        (self.rate() as f64 * self.ns_div as f64 / 1e9 / DIV as f64) as f32
    }

    /// Time to fill the buffer once, ms (at least 1).
    pub fn fill_ms(&self) -> u32 {
        (CAPTURE as u64 * 1000 / self.rate()).max(1) as u32 + 1
    }

    /// Which of the factory's three offset tables fits this sample rate.
    fn cal_group(&self) -> usize {
        match self.rate() {
            r if r >= 24_000_000 => 2,
            r if r >= 6_000_000 => 1,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Rising,
    Falling,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrigMode {
    /// Shows the latest capture when nothing triggers.
    Auto,
    /// Keeps the last triggered trace.
    Normal,
    /// Stops after one trigger.
    Single,
}

/// What the keys change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Scale,
    Position,
    Trigger,
    /// All the measurements on show.
    Measure,
    /// Moving cursor A or B: a time line and a level line each.
    CursorA,
    CursorB,
}

impl Focus {
    /// The next one for ENTER.
    pub fn next(self) -> Focus {
        match self {
            Focus::Scale => Focus::Position,
            Focus::Position => Focus::Trigger,
            Focus::Trigger => Focus::Measure,
            Focus::Measure => Focus::CursorA,
            Focus::CursorA => Focus::CursorB,
            Focus::CursorB => Focus::Scale,
        }
    }
}

/// Two cursors: per cursor a column of the screen (0 is the left edge, the
/// trigger point in the middle) and a level as a corrected code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cursors {
    pub x: [i16; 2],
    pub code: [i16; 2],
}

impl Cursors {
    pub const DEFAULT: Cursors = Cursors { x: [75, 225], code: [178, 78] };
    /// Lowest and highest code a level line can take: the screen's edges.
    pub const CODES: (i16, i16) = (28, 228);

    /// Time of cursor `i` from the trigger point, s.
    pub fn time(&self, s: &Scope, i: usize) -> f64 {
        (self.x[i] as f64 - WIDTH as f64 / 2.0) * s.timebase().ns_div as f64 / DIV as f64 * 1e-9
    }

    /// Level of cursor `i`, mV at the probe tip.
    pub fn mv(&self, s: &Scope, i: usize) -> f32 {
        s.mv(self.code[i] as f32)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Scope {
    pub range: u8,
    pub tb: u8,
    pub dc: bool,
    pub x10: bool,
    /// Where 0 V sits, codes above the middle.
    pub pos: i16,
    /// Trigger level, codes above 0 V, so it moves with the trace.
    pub level: i16,
    pub edge: Edge,
    pub mode: TrigMode,
    /// Time shift: screen columns from the trigger point to the middle.
    pub hpos: i16,
}

impl Scope {
    pub const DEFAULT: Scope =
        Scope { range: 6, tb: 12, dc: true, x10: false, pos: 0, level: 0, edge: Edge::Rising, mode: TrigMode::Auto, hpos: 0 };
    /// Furthest time shift, columns.
    pub const HPOS_MAX: i16 = 8000;

    /// Stored form, kept over power off (the time shift is not kept).
    pub fn pack(&self) -> [u8; 7] {
        let mode = match self.mode {
            TrigMode::Auto => 0,
            TrigMode::Normal => 1,
            TrigMode::Single => 2,
        };
        let flags = self.dc as u8 | (self.x10 as u8) << 1 | ((self.edge == Edge::Falling) as u8) << 2 | mode << 3;
        let (p, l) = (self.pos.to_le_bytes(), self.level.to_le_bytes());
        [self.range, self.tb, flags, p[0], p[1], l[0], l[1]]
    }

    pub fn unpack(b: &[u8]) -> Option<Scope> {
        let b = b.get(..7)?;
        let s = Scope {
            range: b[0],
            tb: b[1],
            dc: b[2] & 1 != 0,
            x10: b[2] & 2 != 0,
            edge: if b[2] & 4 != 0 { Edge::Falling } else { Edge::Rising },
            mode: match b[2] >> 3 {
                0 => TrigMode::Auto,
                1 => TrigMode::Normal,
                2 => TrigMode::Single,
                _ => return None,
            },
            pos: i16::from_le_bytes([b[3], b[4]]),
            level: i16::from_le_bytes([b[5], b[6]]),
            hpos: 0,
        };
        let ok = (s.range as usize) < VRANGES.len()
            && (s.tb as usize) < TIMEBASES.len()
            && s.pos.abs() <= POS_MAX
            && s.level.abs() <= LEVEL_MAX;
        ok.then_some(s)
    }

    pub fn timebase(&self) -> &'static Timebase {
        &TIMEBASES[(self.tb as usize).min(TIMEBASES.len() - 1)]
    }

    /// mV per division at the probe tip.
    pub fn mv_div(&self) -> u32 {
        VRANGES[self.range as usize].1 * if self.x10 { 10 } else { 1 }
    }

    /// mV for a corrected code.
    pub fn mv(&self, code: f32) -> f32 {
        (code - 128.0 - self.pos as f32) * self.mv_div() as f32 / DIV as f32
    }
}

/// The factory calibration in the settings page at 0x08006000.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cal {
    /// Offset PWM for the lowest and highest position, per sample-rate
    /// group and range.
    pub lo: [[u16; 10]; 3],
    pub hi: [[u16; 10]; 3],
    /// Gain: 178 is exact; 0 or 255 means none.
    pub gain: u8,
    /// Read from the page (otherwise the factory defaults).
    pub stored: bool,
}

impl Cal {
    /// The factory firmware's values for a device without calibration.
    pub const DEFAULT: Cal = Cal {
        lo: [
            [0x5d6, 0x5e2, 0x5e8, 0x5e4, 0x5e5, 0x5e3, 0x5e6, 0x5ef, 0x5f0, 0x5f2],
            [0x5dc, 0x5e2, 0x5e8, 0x5ea, 0x5eb, 0x5e4, 0x5e5, 0x5ef, 0x5f0, 0x5f1],
            [0x5d8, 0x5e0, 0x5e7, 0x5e4, 0x5ea, 0x5de, 0x5eb, 0x5ef, 0x5eb, 0x5f1],
        ],
        hi: [
            [0x9e9, 0x9fd, 0xa00, 0x9ff, 0xa03, 0x9fb, 0xa02, 0xa06, 0xa0b, 0xa0c],
            [0x9ed, 0x9f4, 0xa00, 0xa03, 0xa04, 0x9fb, 0xa02, 0xa09, 0xa09, 0xa0b],
            [0x9f4, 0x9f8, 0x9fe, 0xa00, 0xa01, 0x9f9, 0xa03, 0x9c2, 0xa08, 0xa0b],
        ],
        gain: 0,
        stored: false,
    };

    /// From the page's bytes: magic 0x55 or 0xAA, then from 0x20 three low
    /// tables (slow, 12 MSa/s, fast) and three high ones, then the gain.
    pub fn parse(page: &[u8]) -> Cal {
        if page.len() < 0x99 || !matches!(page[0], 0x55 | 0xAA) {
            return Cal::DEFAULT;
        }
        let word = |i: usize| u16::from_le_bytes([page[0x20 + 2 * i], page[0x21 + 2 * i]]);
        let mut c = Cal { gain: page[0x98], stored: true, ..Cal::DEFAULT };
        for g in 0..3 {
            for r in 0..10 {
                c.lo[g][r] = word(g * 10 + r);
                c.hi[g][r] = word(30 + g * 10 + r);
            }
        }
        // A page with nonsense in it is not used.
        let sane = (0..3).all(|g| (0..10).all(|r| c.lo[g][r] < c.hi[g][r] && c.hi[g][r] < 0xFFE));
        if sane {
            c
        } else {
            Cal::DEFAULT
        }
    }

    /// Offset PWM (of 0xFFE) for a range, timebase and position.
    pub fn offset(&self, s: &Scope) -> u16 {
        let (g, r) = (s.timebase().cal_group(), s.range as usize);
        let (lo, hi) = (self.lo[g][r] as f32, self.hi[g][r] as f32);
        (lo + (hi - lo) / 200.0 * (s.pos + 100) as f32 + 0.5) as u16
    }

    /// Gain correction factor for raw codes around the zero.
    fn gain(&self) -> f32 {
        match self.gain {
            0 | 255 | 0..=28 => 1.0,
            g => 150.0 / (g as f32 - 28.0),
        }
    }
}

/// A capture as it lies in memory: one ring, or four interleaved ones.
///
/// At 48 MSa/s ring s+1 takes the sample after ring s (ring 0 after ring 3);
/// `first` is the ring that takes a sample first after the start. Each
/// ring has then taken as many samples as the ones before it in that order,
/// or one less, which shows in where they would write next.
pub struct Capture<'a> {
    pub buf: &'a [u8],
    pub fast: bool,
    /// Next write position of each ring (only the first without `fast`).
    pub next: [usize; 4],
    pub first: u8,
    map: Map,
}

/// Where the samples of a 48 MSa/s capture sit, worked out once: sample k
/// is turn u = base + k; turn u went to ring p = u mod 4 (counted from
/// `first`), at slot start[p] + u / 4 of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Map {
    base: i64,
    ring: [usize; 4],
    start: [i64; 4],
}

const _: () = assert!(SEG.is_power_of_two());

impl<'a> Capture<'a> {
    pub fn new(buf: &'a [u8], fast: bool, next: [usize; 4], first: u8) -> Capture<'a> {
        let mut c = Capture { buf, fast, next, first, map: Map { base: 0, ring: [0; 4], start: [0; 4] } };
        // The newest turn per ring is 4 (c - 1) + p, c being 1 for the
        // rings ahead and 0 for the others.
        let r = c.ahead();
        let last = |p: i64| 4 * ((p < r) as i64 - 1) + p;
        let newest = (0..4).map(last).max().unwrap_or(0);
        c.map.base = newest - (4 * SEG as i64 - 1);
        for p in 0..4 {
            let ring = c.ring(p as i64);
            c.map.ring[p] = ring * SEG;
            c.map.start[p] = next[ring] as i64 - (p < r as usize) as i64;
        }
        c
    }
}

impl Capture<'_> {
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Ring for turn `p` (0 = `first`).
    fn ring(&self, p: i64) -> usize {
        (self.first as i64 + p).rem_euclid(4) as usize
    }

    /// How many rings, from `first` on, took one more sample than the rest.
    fn ahead(&self) -> i64 {
        let base = self.next[self.ring(0)];
        let same = (0..4).take_while(|&p| self.next[self.ring(p)] == base).count();
        if same == 4 {
            0
        } else {
            same as i64
        }
    }

    /// Sample `k`, oldest first.
    pub fn at(&self, k: usize) -> u8 {
        self.buf[self.index(k)]
    }

    /// Which ring took sample `k` (0 without `fast`).
    pub fn ring_of(&self, k: usize) -> usize {
        if self.fast {
            self.index(k) / SEG
        } else {
            0
        }
    }

    /// Where sample `k` sits in the buffer.
    fn index(&self, k: usize) -> usize {
        if !self.fast {
            return (self.next[0] + k) % self.buf.len();
        }
        let u = self.map.base + k as i64;
        let p = (u & 3) as usize;
        self.map.ring[p] + ((self.map.start[p] + (u >> 2)) & (SEG as i64 - 1)) as usize
    }

    /// Mends samples read while the converter's outputs were changing: at
    /// 48 MSa/s a read held up by another transfer on the same controller
    /// (the generator's, on its edges) now and then catches some bits of
    /// one value and some of the next, far outside both: 0x7F and 0x80
    /// differ in every bit. Such a sample becomes the mean of its
    /// neighbours.
    pub fn mend(buf: &mut [u8], next: [usize; 4], first: u8) -> u32 {
        let n = buf.len();
        // Fast indexes do not look at the buffer.
        let map = Capture::new(&[], true, next, first);
        let at = |k: usize| map.index(k);
        let mut mended = 0;
        // Five samples around the one judged, by their places.
        let mut w = [at(0), at(1), at(2), at(3), 0];
        for k in 4..n {
            w[4] = at(k);
            let [pp, p, v, q, qq] = w.map(|i| buf[i]);
            let (lo, hi) = (p.min(q), p.max(q));
            let far = v < lo.saturating_sub(MEND_OFF) || v > hi.saturating_add(MEND_OFF);
            let flat = [pp, p, q, qq].iter().max().unwrap() - [pp, p, q, qq].iter().min().unwrap() <= 2;
            if far && torn(v, p, q, flat) {
                buf[w[2]] = ((p as u16 + q as u16) / 2) as u8;
                mended += 1;
            }
            w.copy_within(1.., 0);
        }
        mended
    }

    /// Which ring goes first, judged by which order makes the smoothest
    /// signal; `hint` when the signal tells nothing (flat or noise). It only
    /// matters when all rings stopped level: otherwise the ring that wrote
    /// last shows in where they stopped.
    pub fn best_first(buf: &[u8], next: [usize; 4], hint: u8) -> u8 {
        let rough = |first: u8| {
            let c = Capture::new(buf, true, next, first);
            let mut prev = c.at(0) as i32;
            (1..4096).fold(0u32, |sum, k| {
                let v = c.at(k) as i32;
                let d = (v - prev).unsigned_abs();
                prev = v;
                sum + d
            })
        };
        let r = [rough(0), rough(1), rough(2), rough(3)];
        let best = (0..4).min_by_key(|&i| r[i]).unwrap_or(0);
        let worst = *r.iter().max().unwrap_or(&0);
        if worst > r[best] * 3 / 2 + 64 {
            best as u8
        } else {
            hint
        }
    }
}

/// The converter's clock at 48 MSa/s: the edge within the five 240 MHz
/// ticks of a sample (CCR3 of TMR4, PB8 low below it). The factory's 3
/// left reads near where the converter's output changes: with the
/// generator running (its DMA holds reads up) about 2.6 torn samples a
/// capture of 16384, 1.6 of them past mending. Tried on the unit
/// (0.0.37), 1, 2 and 4 gave none; 1 sits farthest from 3 either way.
/// With 1 and 2 the rings stay evenly spaced (0.0.39: `skews` within 0.02
/// of a sample); 4 drags them 0.18 off, the trace jitters and undershoots.
pub const FAST_CCR3: u32 = 1;

/// How far each ring's samples sit from evenly spaced time, summed for
/// a least-squares fit: per ring, residual times slope and slope squared.
/// The residual is a sample less the mean of its neighbours, the slope
/// half their difference: a sample taken d samples late shows d times the
/// slope (less its neighbours' own d).
pub fn skews(c: &Capture, acc: &mut [(f32, f32); 4]) {
    let n = c.len();
    if n < 3 {
        return;
    }
    let (mut a, mut b) = (c.at(0) as f32, c.at(1) as f32);
    for k in 2..n {
        let v = c.at(k) as f32;
        let slope = (v - a) / 2.0;
        // Steep enough to tell, and no clipped stretch.
        if slope.abs() >= 2.0 && a > 0.0 && v < 255.0 {
            let r = b - (a + v) / 2.0;
            let e = &mut acc[c.ring_of(k - 1)];
            e.0 += r * slope;
            e.1 += slope * slope;
        }
        (a, b) = (b, v);
    }
}

/// Samples far outside both neighbours (more than 20 codes past the
/// nearer): reads torn while the converter's output changed. A real
/// signal at 48 MSa/s, under 10 MHz, never jumps out and back in one
/// sample.
pub fn glitches(c: &Capture) -> u32 {
    let n = c.len();
    if n < 3 {
        return 0;
    }
    let (mut a, mut b) = (c.at(0) as i32, c.at(1) as i32);
    let mut count = 0;
    for k in 2..n {
        let v = c.at(k) as i32;
        if b > a.max(v) + 20 || b < a.min(v) - 20 {
            count += 1;
        }
        (a, b) = (b, v);
    }
    count
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Meas {
    pub mhz: Option<u64>,
    pub max_mv: f32,
    pub min_mv: f32,
    pub avg_mv: f32,
    /// Root mean square, the mean included.
    pub rms_mv: f32,
    /// Share of whole periods above the middle level, 0..1.
    pub duty: Option<f32>,
    /// Some samples at the ADC's ends.
    pub clipped: bool,
}

/// What the screen shows: per pixel the lowest and highest corrected code.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Trace {
    pub lo: [u8; WIDTH],
    pub hi: [u8; WIDTH],
    pub triggered: bool,
    pub meas: Meas,
    /// The position it was taken at: a kept trace moves with the position.
    pub pos: i16,
    /// Trigger point, samples from the oldest.
    pub at: f32,
    /// Auto found no crossing of the set level and took the middle of the
    /// signal instead: that level, codes above 0 V.
    pub auto_level: Option<f32>,
}

impl Trace {
    pub const EMPTY: Trace = Trace { lo: [0; WIDTH], hi: [0; WIDTH], triggered: false, meas: Meas {
        mhz: None, max_mv: 0.0, min_mv: 0.0, avg_mv: 0.0, rms_mv: 0.0, duty: None, clipped: false,
    }, pos: 0, at: 0.0, auto_level: None };
}

/// Builds the trace with the trigger at the middle of the screen; `None`
/// when nothing triggered and the mode is not Auto.
/// The trace, or with Normal and Single and no trigger only the levels.
pub fn analyze(c: &Capture, cap: &Scope, view: &Scope, cal: &Cal, anchor: Option<f32>) -> Result<Trace, Meas> {
    // `cap` says how the capture was taken (its codes and rate), `view` how
    // to show it: time per division, shift, trigger. They differ only for
    // a stopped capture looked at again; `anchor` then keeps its trigger.
    let n = c.len();
    let g = cal.gain();
    let zero = 128.0 + cap.pos as f32;
    let fix = |v: u8| (v as f32 - zero) * g + zero;
    let rate = cap.timebase().rate() as f64;
    let per_px = (rate * view.timebase().ns_div as f64 / 1e9 / DIV as f64) as f32;
    // Samples the screen needs before and after the trigger point.
    let need = |px: f32| libm::ceilf(px.max(0.0) * per_px) as usize + 2;
    let (before, after) = (need(WIDTH as f32 / 2.0 - view.hpos as f32), need(WIDTH as f32 / 2.0 + view.hpos as f32));
    let (from, to) = if before + after + 2 < n { (before, n - after) } else { (2, n.saturating_sub(2)) };
    // The trigger: a crossing of the level with a little hysteresis,
    // the first one with the samples the screen needs about it.
    let hyst = 2.0;
    let search = |level: f32| {
        if to <= from + 1 {
            return None;
        }
        // On the raw codes, the levels taken back through the gain once:
        // for whole codes v < t is v < ceil t, v > t is v > floor t.
        let raw = |l: f32| (l - zero) / g + zero;
        let up = |l: f32| libm::ceilf(raw(l)) as i32;
        let down = |l: f32| libm::floorf(raw(l)) as i32;
        let mut armed = false;
        let mut prev = c.at(from) as i32;
        let (arm, cross) = match view.edge {
            Edge::Rising => (up(level - hyst), up(level)),
            Edge::Falling => (down(level + hyst), down(level)),
        };
        for k in from + 1..to {
            let v = c.at(k) as i32;
            let (below, above) = match view.edge {
                Edge::Rising => (v < arm, prev < cross && v >= cross),
                Edge::Falling => (v > arm, prev > cross && v <= cross),
            };
            if below {
                armed = true;
            } else if armed && above {
                // Where between the two samples it crossed.
                let (a, b) = (fix(prev as u8), fix(v as u8));
                let frac = if a != b { ((level - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 };
                return Some(k as f32 - 1.0 + frac);
            }
            prev = v;
        }
        None
    };
    let mut found = anchor.or_else(|| search(zero + view.level as f32));
    let mut auto_level = None;
    if found.is_none() && view.mode == TrigMode::Auto {
        // The set level misses the signal: the middle of it, if it moves.
        let (mut lo, mut hi) = (255u8, 0u8);
        for k in 0..n {
            let v = c.at(k);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if hi - lo >= 8 {
            let mid = (fix(lo) + fix(hi)) / 2.0;
            found = search(mid);
            auto_level = found.map(|_| mid - zero);
        }
    }
    let triggered = found.is_some();
    if !triggered && view.mode != TrigMode::Auto {
        return Err(measure(c, cap, &fix));
    }
    let at = found.unwrap_or(to as f32);
    let centre = at + view.hpos as f32 * per_px;
    let mut t = Trace { triggered, pos: cap.pos, auto_level, at, ..Trace::EMPTY };
    let clamp = |v: f32| v.clamp(0.0, 255.0) as u8;
    for x in 0..WIDTH {
        let a = centre + (x as f32 - WIDTH as f32 / 2.0) * per_px;
        if a < 0.0 || a > (n - 1) as f32 {
            // Outside the capture: nothing.
            (t.lo[x], t.hi[x]) = (255, 0);
        } else if per_px < 1.0 {
            // Fewer samples than pixels: straight lines between them.
            let k = (a as usize).min(n - 2);
            let f = (a - k as f32).clamp(0.0, 1.0);
            let v = fix(c.at(k)) * (1.0 - f) + fix(c.at(k + 1)) * f;
            t.lo[x] = clamp(v);
            t.hi[x] = t.lo[x];
        } else {
            let k0 = (a as usize).min(n - 1);
            let k1 = ((a + per_px) as usize).clamp(k0 + 1, n);
            let (mut lo, mut hi) = (255u8, 0u8);
            for k in k0..k1 {
                let v = c.at(k);
                lo = lo.min(v);
                hi = hi.max(v);
            }
            t.lo[x] = clamp(fix(lo));
            t.hi[x] = clamp(fix(hi));
        }
    }
    t.meas = measure(c, cap, &fix);
    Ok(t)
}

/// The chart recorder: samples as they come, a screen column per
/// `per_col` of them, the newest on the right. A column done keeps its
/// lowest and highest code, its mean and mean square (small: it lives on
/// the stack).
#[derive(Clone, Copy, Debug)]
pub struct Roll {
    lo: [u8; WIDTH],
    hi: [u8; WIDTH],
    /// Mean code × 256 and mean square of the codes, per column done.
    mean: [u16; WIDTH],
    msq: [u16; WIDTH],
    /// The column being filled (it shows as it grows): its sums.
    sum: u32,
    squares: u32,
    count: u32,
    head: usize,
    done: usize,
    per_col: u32,
}

impl Roll {
    pub fn new(s: &Scope) -> Roll {
        Roll {
            lo: [255; WIDTH],
            hi: [0; WIDTH],
            mean: [0; WIDTH],
            msq: [0; WIDTH],
            sum: 0,
            squares: 0,
            count: 0,
            head: 0,
            done: 0,
            per_col: (s.timebase().per_px() as u32).max(1),
        }
    }

    /// A new sample; true when it starts a new column.
    pub fn feed(&mut self, v: u8) -> bool {
        let started = self.count >= self.per_col;
        if started {
            let h = self.head;
            self.mean[h] = ((self.sum as u64 * 256 + self.count as u64 / 2) / self.count as u64) as u16;
            self.msq[h] = ((self.squares as u64 + self.count as u64 / 2) / self.count as u64) as u16;
            self.head = (h + 1) % WIDTH;
            self.done += 1;
            (self.lo[self.head], self.hi[self.head]) = (255, 0);
            (self.sum, self.squares, self.count) = (0, 0, 0);
        }
        let h = self.head;
        self.lo[h] = self.lo[h].min(v);
        self.hi[h] = self.hi[h].max(v);
        self.sum += v as u32;
        self.squares += v as u32 * v as u32;
        self.count += 1;
        started
    }

    /// What the screen shows: the columns so far, the newest at the right
    /// edge, and the levels over them.
    pub fn trace(&self, s: &Scope, cal: &Cal) -> Trace {
        let g = cal.gain();
        let zero = 128.0 + s.pos as f32;
        let fix = |v: f32| (v - zero) * g + zero;
        let clamp = |v: f32| v.clamp(0.0, 255.0) as u8;
        // Columns not yet reached stay empty.
        let mut t = Trace { lo: [255; WIDTH], hi: [0; WIDTH], triggered: true, pos: s.pos, ..Trace::EMPTY };
        let shown = (self.done + 1).min(WIDTH);
        let (mut lo, mut hi, mut sum, mut squares, mut n) = (255u8, 0u8, 0f64, 0f64, 0f64);
        for back in 0..shown {
            let c = (self.head + WIDTH - back) % WIDTH;
            // The open column by its sums, the others by their means.
            let (w, mean, msq) = if back == 0 {
                if self.count == 0 {
                    continue;
                }
                let w = self.count as f64;
                (w, self.sum as f64 / w, self.squares as f64 / w)
            } else {
                (self.per_col as f64, self.mean[c] as f64 / 256.0, self.msq[c] as f64)
            };
            let x = WIDTH - 1 - back;
            t.lo[x] = clamp(fix(self.lo[c] as f32));
            t.hi[x] = clamp(fix(self.hi[c] as f32));
            lo = lo.min(self.lo[c]);
            hi = hi.max(self.hi[c]);
            sum += mean * w;
            squares += msq * w;
            n += w;
        }
        if n > 0.0 {
            // mV is linear in the code: mean and RMS from the sums.
            let k = g as f64 * s.mv_div() as f64 / DIV as f64;
            let z = zero as f64;
            let mean = sum / n;
            let rms = libm::sqrt((squares / n - 2.0 * z * mean + z * z).max(0.0));
            t.meas = Meas {
                mhz: None,
                max_mv: s.mv(fix(hi as f32)),
                min_mv: s.mv(fix(lo as f32)),
                avg_mv: ((mean - z) * k) as f32,
                rms_mv: (rms * k) as f32,
                duty: None,
                clipped: lo == 0 || hi == 255,
            };
        }
        t
    }
}

/// A stopped capture kept in the buffer: where its rings stopped, how it
/// was taken and where it triggered.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Held {
    pub next: [usize; 4],
    pub first: u8,
    pub cap: Scope,
    pub at: f32,
}

impl Held {
    pub fn capture<'a>(&self, buf: &'a [u8]) -> Capture<'a> {
        Capture::new(buf, self.cap.timebase().fast, self.next, self.first)
    }
}

/// A capture as CSV, "time_s,volts" a row, time from the trigger point,
/// made a piece at a time.
pub struct WaveCsv<'a> {
    c: Capture<'a>,
    cap: Scope,
    gain: f32,
    at: f32,
    /// Next row, counting the two heading lines.
    row: usize,
    line: crate::record::Line<96>,
    sent: usize,
}

impl<'a> WaveCsv<'a> {
    pub fn new(buf: &'a [u8], held: &Held, cal: &Cal) -> Self {
        WaveCsv { c: held.capture(buf), cap: held.cap, gain: cal.gain(), at: held.at, row: 0,
            line: crate::record::Line::new(), sent: 0 }
    }

    /// Bytes into `out`; 0 once all are out.
    pub fn fill(&mut self, out: &mut [u8]) -> usize {
        use core::fmt::Write;
        let mut n = 0;
        while n < out.len() {
            if self.sent == self.line.len {
                self.line.clear();
                self.sent = 0;
                let s = &self.cap;
                let rate = s.timebase().rate();
                let _ = match self.row {
                    0 => write!(self.line, "# dst210-rs waveform: {} mV/div {}, {}/div, {} Sa/s\r\n", s.mv_div(),
                        if s.dc { "DC" } else { "AC" }, s.timebase().name, rate),
                    1 => write!(self.line, "time_s,volts\r\n"),
                    r if r - 2 < self.c.len() => {
                        let k = r - 2;
                        let zero = 128.0 + s.pos as f32;
                        let code = (self.c.at(k) as f32 - zero) * self.gain + zero;
                        let t = (k as f64 - self.at as f64) / rate as f64;
                        write!(self.line, "{:.4e},{:.4}\r\n", t, s.mv(code) / 1000.0)
                    }
                    _ => return n,
                };
                self.row += 1;
            }
            let part = &self.line.as_bytes()[self.sent..];
            let m = part.len().min(out.len() - n);
            out[n..n + m].copy_from_slice(&part[..m]);
            n += m;
            self.sent += m;
        }
        n
    }
}

/// Levels over the whole capture, and the frequency and duty from crossings
/// of the middle level.
fn measure(c: &Capture, s: &Scope, fix: &dyn Fn(u8) -> f32) -> Meas {
    let n = c.len();
    // Levels from how often each code came.
    let mut hist = [0u32; 256];
    for k in 0..n {
        hist[c.at(k) as usize] += 1;
    }
    let lo = hist.iter().position(|&h| h > 0).unwrap_or(0) as u8;
    let hi = hist.iter().rposition(|&h| h > 0).unwrap_or(0) as u8;
    let (mut sum, mut squares) = (0f64, 0f64);
    for (v, &h) in hist.iter().enumerate().filter(|(_, &h)| h > 0) {
        let mv = s.mv(fix(v as u8)) as f64;
        sum += mv * h as f64;
        squares += mv * mv * h as f64;
    }
    let mut m = Meas {
        mhz: None,
        max_mv: s.mv(fix(hi)),
        min_mv: s.mv(fix(lo)),
        avg_mv: (sum / n.max(1) as f64) as f32,
        rms_mv: libm::sqrt(squares / n.max(1) as f64) as f32,
        duty: None,
        clipped: hist[0] > 0 || hist[255] > 0,
    };
    if hi - lo < 8 {
        return m;
    }
    let mid = (lo as f32 + hi as f32) / 2.0;
    let span = (hi - lo) as f32;
    let (low, high) = (mid - span * 0.1, mid + span * 0.1);
    let (mut armed, mut first, mut last, mut count) = (false, 0f32, 0f32, 0u32);
    let mut prev = c.at(0) as f32;
    for k in 1..n {
        let v = c.at(k) as f32;
        if v < low {
            armed = true;
        } else if armed && v >= high {
            armed = false;
            // Placed where it passed the middle, between samples.
            let mut j = k;
            let mut pv = prev;
            let mut cur = v;
            while j > 1 && pv >= mid {
                j -= 1;
                cur = pv;
                pv = c.at(j - 1) as f32;
            }
            let at = (j - 1) as f32 + if cur != pv { (mid - pv) / (cur - pv) } else { 0.0 };
            if count == 0 {
                first = at;
            }
            last = at;
            count += 1;
        }
        prev = v;
    }
    if count >= 2 && last > first {
        let rate = s.timebase().rate() as f64;
        m.mhz = Some(((count - 1) as f64 * rate * 1000.0 / (last - first) as f64) as u64);
        // Over whole periods, first rising crossing to last.
        let (a, b) = (libm::ceilf(first) as usize, last as usize);
        if b > a {
            let above = (a..b).filter(|&k| c.at(k) as f32 >= mid).count();
            m.duty = Some(above as f32 / (b - a) as f32);
        }
    }
    m
}

/// Real samples into the spectrum (each the mean of a few captured ones).
pub const FFT_N: usize = 2048;

/// The spectrum of a capture: per screen column the strongest bin in it,
/// 10 dB a division down from the top line.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spectrum {
    /// Half-dB steps below the top line (255: that far or lower).
    pub below: [u8; WIDTH],
    /// The top line, dBV: a sine filling the screen reaches it.
    pub top_dbv: i16,
    /// The right edge: half the rate of the samples taken.
    pub span_hz: f64,
    /// The strongest line past the first few bins (DC stays out).
    pub peak_hz: f64,
    pub peak_dbv: f32,
}

impl Spectrum {
    /// Level of column `x`, dBV.
    pub fn dbv(&self, x: usize) -> f32 {
        self.top_dbv as f32 - self.below[x] as f32 / 2.0
    }

    /// Frequency at the left of column `x`.
    pub fn hz(&self, x: usize) -> f64 {
        self.span_hz * x as f64 / WIDTH as f64
    }
}

/// Captured samples averaged into one for the spectrum: the whole buffer
/// (a fine resolution, the average a rough filter against aliases); at 48
/// MSa/s none, for the whole 24 MHz: in pairs the harmonics of a square
/// from 12 to 24 MHz, hardly weakened, folded back over the top of the
/// span as a mirror of the lower ones (seen on the unit, 0.0.38).
pub fn decimation(tb: &Timebase) -> usize {
    if tb.fast {
        1
    } else {
        CAPTURE / FFT_N
    }
}

/// The spectrum of a capture taken with `cap`: Hann window, a complex FFT of
/// half the length on the samples in pairs, `work` holding them.
pub fn spectrum(c: &Capture, cap: &Scope, cal: &Cal, work: &mut [f32; FFT_N]) -> Spectrum {
    let k = decimation(cap.timebase());
    let zero = (128.0 + cap.pos as f32) * k as f32;
    let volts = cal.gain() * cap.mv_div() as f32 / DIV as f32 / 1000.0 / k as f32;
    let mut turn = Turns::new(FFT_N);
    for (n, w) in work.iter_mut().enumerate() {
        let sum: u32 = (0..k).map(|j| c.at(n * k + j) as u32).sum();
        let hann = 0.5 - 0.5 * turn.next().0;
        *w = (sum as f32 - zero) * volts * hann;
    }
    fft(work);
    // The real spectrum from the half-length one: bin q and m - q come from
    // Z[q] and Z[m - q], and their powers go where those were.
    let m = FFT_N / 2;
    let (r0, i0) = (work[0], work[1]);
    work[0] = (r0 + i0) * (r0 + i0);
    let mut turn = Turns::new(FFT_N);
    turn.next();
    for q in 1..=m / 2 {
        let p = m - q;
        let (ar, ai, br, bi) = (work[2 * q], work[2 * q + 1], work[2 * p], work[2 * p + 1]);
        // E = (Z[q] + conj Z[p]) / 2, O = (Z[q] - conj Z[p]) / 2i.
        let (er, ei) = ((ar + br) / 2.0, (ai - bi) / 2.0);
        let (or, oi) = ((ai + bi) / 2.0, (br - ar) / 2.0);
        let (cs, s) = turn.next();
        let s = -s;
        // X[q] = E + W^q O; X[p] = conj E + W^p conj O, W^p = -conj W^q.
        let (xr, xi) = (er + cs * or - s * oi, ei + cs * oi + s * or);
        let (yr, yi) = (er - cs * or - s * oi, -ei + cs * oi - s * or);
        work[2 * q] = xr * xr + xi * xi;
        work[2 * p] = yr * yr + yi * yi;
    }
    let power = |q: usize| work[2 * q];
    // A sine of amplitude A gives |X| = A N / 4 under the window.
    let scale = 20.0 * libm::log10f(4.0 / FFT_N as f32 / core::f32::consts::SQRT_2);
    let db = |q: usize| 10.0 * libm::log10f(power(q).max(1e-30)) + scale;
    let fs = cap.timebase().rate() as f64 / k as f64;
    let bin = fs / FFT_N as f64;
    let full = 4.0 * cap.mv_div() as f32 / 1000.0 / core::f32::consts::SQRT_2;
    let top = libm::ceilf(20.0 * libm::log10f(full) / 10.0) as i16 * 10;
    let mut sp = Spectrum { below: [255; WIDTH], top_dbv: top, span_hz: fs / 2.0, peak_hz: 0.0, peak_dbv: -200.0 };
    for x in 0..WIDTH {
        let (a, b) = (x * m / WIDTH, ((x + 1) * m / WIDTH).max(x * m / WIDTH + 1));
        let best = (a..b).map(power).fold(0f32, f32::max);
        let d = 10.0 * libm::log10f(best.max(1e-30)) + scale;
        sp.below[x] = ((top as f32 - d) * 2.0).clamp(0.0, 255.0) as u8;
    }
    let q = (3..m - 1).max_by(|&a, &b| power(a).total_cmp(&power(b))).unwrap_or(3);
    // Between bins: a parabola through the dB of the three.
    let (a, b, cc) = (db(q - 1), db(q), db(q + 1));
    let den = a - 2.0 * b + cc;
    let off = if den != 0.0 { (0.5 * (a - cc) / den).clamp(-0.5, 0.5) } else { 0.0 };
    sp.peak_hz = (q as f64 + off as f64) * bin;
    sp.peak_dbv = b - 0.25 * (a - cc) * off;
    sp
}

/// cos and sin of 2 pi i / n for i = 0, 1, 2 and on: a small turn each step,
/// set right again every 64 (libm's own work in f64, done in software on
/// this chip: far slower).
struct Turns {
    n: usize,
    i: usize,
    c: f32,
    s: f32,
    dc: f32,
    ds: f32,
}

impl Turns {
    fn new(n: usize) -> Turns {
        let (ds, dc) = libm::sincosf(2.0 * core::f32::consts::PI / n as f32);
        Turns { n, i: 0, c: 1.0, s: 0.0, dc, ds }
    }

    fn next(&mut self) -> (f32, f32) {
        let now = (self.c, self.s);
        self.i += 1;
        if self.i % 64 == 0 {
            let (s, c) = libm::sincosf(2.0 * core::f32::consts::PI * (self.i % self.n) as f32 / self.n as f32);
            (self.c, self.s) = (c, s);
        } else {
            (self.c, self.s) = (self.c * self.dc - self.s * self.ds, self.s * self.dc + self.c * self.ds);
        }
        now
    }
}

/// In-place complex FFT, radix 2: real and imaginary parts interleaved.
fn fft(z: &mut [f32]) {
    let m = z.len() / 2;
    let bits = m.trailing_zeros();
    for i in 0..m {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if j > i {
            z.swap(2 * i, 2 * j);
            z.swap(2 * i + 1, 2 * j + 1);
        }
    }
    let mut h = 1;
    while h < m {
        let mut turn = Turns::new(2 * h);
        for j in 0..h {
            let (wr, wi) = turn.next();
            let wi = -wi;
            let mut i = j;
            while i < m {
                let p = i + h;
                let (xr, xi) = (z[2 * p] * wr - z[2 * p + 1] * wi, z[2 * p] * wi + z[2 * p + 1] * wr);
                z[2 * p] = z[2 * i] - xr;
                z[2 * p + 1] = z[2 * i + 1] - xi;
                z[2 * i] += xr;
                z[2 * i + 1] += xi;
                i += 2 * h;
            }
        }
        h *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn sine(n: usize, per: f64, amp: f64, mid: f64) -> Vec<u8> {
        (0..n).map(|k| (mid + amp * libm::sin(k as f64 * 6.283185307 / per)).round() as u8).collect()
    }

    #[test]
    fn timebases() {
        for t in TIMEBASES.iter().filter(|t| !t.roll) {
            assert!(t.rate() * t.ns_div / 1_000_000_000 * 12 <= CAPTURE as u64, "{t:?}: a screen fits");
        }
        // Chart recorder: the ring holds over two seconds, a column at least
        // a few samples.
        for t in TIMEBASES.iter().filter(|t| t.roll) {
            assert!(CAPTURE as u64 * 1000 / t.rate() > 2000 && t.per_px() >= 40.0, "{t:?}");
        }
        assert_eq!(TIMEBASES[12].rate(), 600_000);
        assert!((TIMEBASES[3].per_px() - 1.92).abs() < 1e-3);
    }

    #[test]
    fn calibration() {
        let mut page = [0xFFu8; 256];
        assert_eq!(Cal::parse(&page), Cal::DEFAULT, "empty page");
        page[0] = 0x55;
        for i in 0..60 {
            let v: u16 = if i < 30 { 1500 + i } else { 2500 + i };
            page[0x20 + 2 * i as usize..0x22 + 2 * i as usize].copy_from_slice(&v.to_le_bytes());
        }
        page[0x98] = 178;
        let c = Cal::parse(&page);
        assert!(c.stored && c.lo[1][2] == 1512 && c.hi[2][9] == 2559 && c.gain == 178);
        let s = Scope { range: 0, tb: 12, pos: -100, ..Scope::DEFAULT };
        assert_eq!(c.offset(&s), 1500);
        assert_eq!(c.offset(&Scope { pos: 100, ..s }), 2530);
        assert!((c.gain() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn triggers_and_measures() {
        // 1 kHz, 2 V peak to peak at 1 V/div: 50 codes; 600 kSa/s.
        let s = Scope::DEFAULT;
        // In the ring the oldest sample sits at the write position.
        let lin = sine(CAPTURE, 600.0, 25.0, 128.0);
        let mut buf = std::vec![0u8; CAPTURE];
        for (k, &v) in lin.iter().enumerate() {
            buf[(1234 + k) % CAPTURE] = v;
        }
        let c = Capture::new(&buf, false, [1234, 0, 0, 0], 0);
        let t = analyze(&c, &s, &s, &Cal::DEFAULT, None).unwrap();
        assert!(t.triggered);
        // At the middle the trace rises through the level.
        assert!(t.lo[WIDTH / 2 - 3] < 128 && t.hi[WIDTH / 2 + 3] > 128, "{:?}", &t.lo[140..160]);
        let f = t.meas.mhz.unwrap();
        assert!(f.abs_diff(1_000_000) < 500, "{f}");
        assert!((t.meas.max_mv - 1000.0).abs() < 41.0 && (t.meas.min_mv + 1000.0).abs() < 41.0, "{:?}", t.meas);
        // A sine: RMS is the peak over root 2, the mean near 0, duty a half.
        assert!((t.meas.rms_mv - 1000.0 / 2f32.sqrt()).abs() < 20.0, "{:?}", t.meas);
        assert!(t.meas.avg_mv.abs() < 10.0 && (t.meas.duty.unwrap() - 0.5).abs() < 0.01, "{:?}", t.meas);
        assert_eq!(t.auto_level, None);
        // Level above the signal: Auto takes its middle, Normal shows nothing.
        let high = Scope { level: 60, pos: -20, ..s };
        let t = analyze(&c, &high, &high, &Cal::DEFAULT, None).unwrap();
        assert!(t.triggered && (t.auto_level.unwrap() - 20.0).abs() < 2.0, "{:?}", t.auto_level);
        assert!(t.lo[WIDTH / 2 - 3] < 128 && t.hi[WIDTH / 2 + 3] > 128);
        // Normal: no trace, only the levels, all below the level.
        let normal = Scope { mode: TrigMode::Normal, ..high };
        let m = analyze(&c, &normal, &normal, &Cal::DEFAULT, None).unwrap_err();
        assert!(m.max_mv < high.mv(128.0 + high.pos as f32 + high.level as f32), "{m:?}");
        // A flat line: Auto shows it untriggered.
        let flat = std::vec![140u8; CAPTURE];
        let c = Capture::new(&flat, false, [0; 4], 0);
        assert!(!analyze(&c, &s, &s, &Cal::DEFAULT, None).unwrap().triggered);
    }

    /// The four rings after `n` turns starting with ring `first`, of a
    /// signal given per turn.
    fn rings(n: usize, first: usize, v: impl Fn(usize) -> u8) -> (Vec<u8>, [usize; 4]) {
        let mut buf = std::vec![0u8; CAPTURE];
        let mut count = [0usize; 4];
        for u in 0..n {
            let ring = (first + u) % 4;
            buf[ring * SEG + count[ring] % SEG] = v(u);
            count[ring] += 1;
        }
        (buf, count.map(|c| c % SEG))
    }

    #[test]
    fn mends_torn_reads() {
        // Seen on the device: zero at 0x7F/0x80 and, as the generator
        // starts an edge, a read torn between the two (anything: 0xBA up,
        // 0x23 down), then a fast edge.
        let (mut buf, next) = rings(CAPTURE, 1, |u| match u % 300 {
            60 => 0xBA,
            0..=100 => [0x7F, 0x80][u % 2],
            101 => 0xA5,
            102..=199 => 0xC8,
            250 => 0x23,
            _ => [0x80, 0x7F][u % 2],
        });
        let mended = Capture::mend(&mut buf, next, 1);
        let c = Capture::new(&buf, true, next, 1);
        assert!(mended >= 100, "{mended}");
        // The edge itself is kept.
        assert!((0..CAPTURE).any(|k| c.at(k) == 0xA5));
        assert!((0..CAPTURE).all(|k| (0x7F..=0xC8).contains(&c.at(k))), "a torn read is left");
        // A real sine, smooth or sharp-peaked, is left alone.
        for (dc, amp, per) in [(128.0, 100.0, 4.8), (102.0, 100.0, 4.8), (100.0, 37.0, 4.8), (128.0, 120.0, 6.1)] {
            let wave = |u: usize| (dc + amp * (u as f64 * 6.283185 / per).sin()).clamp(0.0, 255.0) as u8;
            let (mut buf, next) = rings(CAPTURE, 0, wave);
            let before = buf.clone();
            Capture::mend(&mut buf, next, 0);
            let changed = buf.iter().zip(&before).filter(|(a, b)| a != b).count();
            assert_eq!(changed, 0, "{dc} {amp} {per}");
        }
    }

    #[test]
    fn duty_and_cursors() {
        // A square 0..3 V, a quarter of each period high, 1 kHz at 600 kSa/s.
        let s = Scope::DEFAULT;
        let buf: Vec<u8> = (0..CAPTURE).map(|k| if k % 600 < 150 { 203 } else { 128 }).collect();
        let c = Capture::new(&buf, false, [0; 4], 0);
        let t = analyze(&c, &s, &s, &Cal::DEFAULT, None).unwrap();
        let m = t.meas;
        assert!((m.duty.unwrap() - 0.25).abs() < 0.01, "{m:?}");
        assert!(m.mhz.unwrap().abs_diff(1_000_000) < 500, "{m:?}");
        // Mean 0.75 V; RMS 3 V times root of a quarter.
        assert!((m.avg_mv - 770.0).abs() < 40.0 && (m.rms_mv - 1540.0).abs() < 60.0, "{m:?}");
        // Cursors: one division apart is 1 ms and 1 V at 1 V/div, 1 ms/div.
        let k = Cursors { x: [150, 175], code: [128, 153] };
        assert!((k.time(&s, 1) - k.time(&s, 0) - 1e-3).abs() < 1e-9 && k.time(&s, 0) == 0.0);
        assert!((k.mv(&s, 1) - k.mv(&s, 0) - 1000.0).abs() < 1e-3);
    }

    #[test]
    fn shifts_zooms_and_saves() {
        // A 1 kHz square at 600 kSa/s (1 ms/div): 24 samples a column.
        let s = Scope::DEFAULT;
        let buf: Vec<u8> = (0..CAPTURE).map(|k| if k % 600 < 300 { 178 } else { 78 }).collect();
        let c = Capture::new(&buf, false, [0; 4], 0);
        let t = analyze(&c, &s, &s, &Cal::DEFAULT, None).unwrap();
        assert_eq!((t.at + 0.5) as usize % 600, 0, "on a rising edge: {}", t.at);
        // Shifted a division later: the edge 25 columns left of the middle.
        let later = Scope { hpos: 25, ..s };
        let u = analyze(&c, &s, &later, &Cal::DEFAULT, Some(t.at)).unwrap();
        assert!(u.hi[WIDTH / 2 - 25 + 2] > 150 && u.lo[WIDTH / 2 - 25 - 2] < 100);
        // Shifted past the capture's end: those columns are empty.
        let far = Scope { hpos: 400, ..s };
        let u = analyze(&c, &s, &far, &Cal::DEFAULT, Some(t.at)).unwrap();
        assert!(u.lo[WIDTH - 1] > u.hi[WIDTH - 1]);
        // The same capture at 100 us/div: the edge in the middle, a column
        // 2.4 samples wide, so a whole half period is 125 columns.
        let zoom = Scope { tb: 9, ..s };
        let u = analyze(&c, &s, &zoom, &Cal::DEFAULT, Some(t.at)).unwrap();
        assert!(u.lo[WIDTH / 2 + 3] > 150 && u.hi[WIDTH / 2 - 3] < 100 && u.lo[WIDTH / 2 + 120] > 150);
        assert!(u.meas.mhz.unwrap().abs_diff(1_000_000) < 500, "measured at the capture's rate");
        // As CSV: two heading lines, then a row a sample from the oldest.
        let held = Held { next: [0; 4], first: 0, cap: s, at: 600.0 };
        let mut csv = WaveCsv::new(&buf, &held, &Cal { gain: 178, ..Cal::DEFAULT });
        let mut out = Vec::new();
        let mut piece = [0u8; 700];
        loop {
            let n = csv.fill(&mut piece);
            if n == 0 {
                break;
            }
            out.extend_from_slice(&piece[..n]);
        }
        let text = std::str::from_utf8(&out).unwrap();
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert!(lines[0].starts_with("# dst210-rs waveform: 1000 mV/div DC, 1ms/div, 600000 Sa/s"), "{}", lines[0]);
        assert_eq!(lines[1], "time_s,volts");
        assert_eq!(lines[2], "-1.0000e-3,2.0000");
        assert_eq!(lines[2 + 600 + 300], "5.0000e-4,-2.0000");
        assert_eq!(lines.len(), CAPTURE + 3);
    }

    #[test]
    fn rolls() {
        // 200 ms/div: 48 samples a column. 100 columns of a level that steps
        // from 0 V to 1 V halfway.
        let s = Scope { tb: 19, ..Scope::DEFAULT };
        assert!(s.timebase().roll);
        let mut r = Roll::new(&s);
        let mut new_cols = 0;
        for k in 0..48 * 100 {
            new_cols += r.feed(if k < 48 * 50 { 128 } else { 153 }) as u32;
        }
        assert_eq!(new_cols, 99);
        let t = r.trace(&s, &Cal { gain: 178, ..Cal::DEFAULT });
        // The newest column at the right edge, nothing left of the hundredth.
        assert_eq!((t.lo[WIDTH - 1], t.hi[WIDTH - 1]), (153, 153));
        assert_eq!((t.lo[WIDTH - 60], t.hi[WIDTH - 60]), (128, 128));
        assert!(t.lo[WIDTH - 101] > t.hi[WIDTH - 101]);
        assert!((t.meas.avg_mv - 500.0).abs() < 1.0 && (t.meas.max_mv - 1000.0).abs() < 1.0, "{:?}", t.meas);
        assert!((t.meas.rms_mv - 1000.0 / 2f32.sqrt()).abs() < 2.0, "{:?}", t.meas);
        // Over a screen the oldest columns go.
        for _ in 0..48 * 300 {
            r.feed(100);
        }
        let t = r.trace(&s, &Cal { gain: 178, ..Cal::DEFAULT });
        assert!(t.lo.iter().all(|&v| v == 100) && t.meas.min_mv < 0.0);
    }

    #[test]
    fn interleaved() {
        // Any stop point and any ring first: the samples come out in order.
        let v = |u: usize| (u * 7 % 251) as u8;
        for first in 0..4 {
            for n in [4 * SEG * 3, 4 * SEG * 3 + 1, 4 * SEG * 3 + 2, 4 * SEG * 3 + 3, 50_001] {
                let (buf, next) = rings(n, first, v);
                let c = Capture::new(&buf, true, next, first as u8);
                let start = n - CAPTURE;
                assert!((0..CAPTURE).all(|k| c.at(k) == v(start + k)), "first {first}, n {n}");
            }
        }
        // Only when all rings stopped level does it matter which went
        // first; then the smoothest order tells.
        let sig = |u: usize| (128.0 + 50.0 * libm::sin(u as f64 * 6.283185307 / 96.0)).round() as u8;
        let (buf, next) = rings(70_000, 3, sig);
        let first = Capture::best_first(&buf, next, 0);
        assert_eq!(first, 3);
        let c = Capture::new(&buf, true, next, first);
        let s = Scope { tb: 3, ..Scope::DEFAULT };
        let t = analyze(&c, &s, &s, &Cal::DEFAULT, None).unwrap();
        assert!(t.triggered && t.meas.mhz.unwrap().abs_diff(500_000_000) < 200_000, "{:?}", t.meas);
        assert_eq!(Capture::best_first(&std::vec![9u8; CAPTURE], [0; 4], 2), 2, "flat: keeps the hint");
    }

    #[test]
    fn spectra() {
        // 1 kHz, 1 V peak (-3 dBV) at 1 V/div, 600 kSa/s: a line at 1 kHz.
        let s = Scope::DEFAULT;
        let buf = sine(CAPTURE, 600.0, 25.0, 128.0);
        let c = Capture::new(&buf, false, [0; 4], 0);
        let mut work = [0f32; FFT_N];
        let sp = spectrum(&c, &s, &Cal::DEFAULT, &mut work);
        assert_eq!(sp.top_dbv, 10);
        assert!((sp.span_hz - 37_500.0).abs() < 1.0, "{}", sp.span_hz);
        assert!((sp.peak_hz - 1000.0).abs() < 10.0, "{}", sp.peak_hz);
        assert!((sp.peak_dbv + 3.0).abs() < 0.5, "{}", sp.peak_dbv);
        let x = (1000.0 / sp.span_hz * WIDTH as f64) as usize;
        assert!((sp.dbv(x) + 3.0).abs() < 1.5, "{}", sp.dbv(x));
        // Far from the line: the floor of 8 bits, well down.
        assert!(sp.dbv(200) < -50.0, "{}", sp.dbv(200));
        // 30 kHz: in the upper half of the bins, the other formula.
        let hi = sine(CAPTURE, 20.0, 25.0, 128.0);
        let sp = spectrum(&Capture { buf: &hi, ..c }, &s, &Cal::DEFAULT, &mut work);
        // The mean of 8 samples takes some off up there (sinc).
        assert!((sp.peak_hz - 30_000.0).abs() < 40.0 && sp.peak_dbv < -3.0 && sp.peak_dbv > -9.0, "{sp:?}");
        // A square wave: the third harmonic 9.5 dB under the first.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if (k / 300) % 2 == 0 { 153 } else { 103 }).collect();
        let c = Capture { buf: &sq, ..c };
        let sp = spectrum(&c, &s, &Cal::DEFAULT, &mut work);
        let at = |f: f64| (f / sp.span_hz * WIDTH as f64) as usize;
        let (h1, h3) = (sp.dbv(at(1000.0)), sp.dbv(at(3000.0)));
        assert!((h1 - h3 - 9.5).abs() < 1.5, "{h1} {h3}");
        assert!((sp.peak_hz - 1000.0).abs() < 10.0);
        // At 48 MSa/s every sample: 24 MHz across.
        let f = Scope { tb: 3, ..s };
        let sp = spectrum(&c, &f, &Cal::DEFAULT, &mut work);
        assert!((sp.span_hz - 24e6).abs() < 1.0);
        // A 15 MHz tone stays at 15 MHz (in pairs it folded to 9).
        let tone = sine(CAPTURE, 3.2, 25.0, 128.0);
        let sp = spectrum(&Capture::new(&tone, false, [0; 4], 0), &f, &Cal::DEFAULT, &mut work);
        assert!((sp.peak_hz - 15e6).abs() < 50e3, "{}", sp.peak_hz);
    }


    #[test]
    fn scope_settings_pack() {
        let s = Scope { range: 9, tb: 25, dc: false, x10: true, pos: -100, level: 200, edge: Edge::Falling,
            mode: TrigMode::Single, hpos: 0 };
        assert_eq!(Scope::unpack(&s.pack()), Some(s));
        assert_eq!(Scope::unpack(&Scope::DEFAULT.pack()), Some(Scope::DEFAULT));
        assert_eq!(Scope::unpack(&Scope { hpos: 40, ..Scope::DEFAULT }.pack()), Some(Scope::DEFAULT), "no shift kept");
        assert_eq!(Scope::unpack(&[10, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(Scope::unpack(&[0, 0, 0x18, 0, 0, 0, 0]), None);
    }


    #[test]
    fn counts_glitches() {
        // A 100 kHz square at 48 MSa/s with edges three samples long: none.
        let mut sq: Vec<u8> = (0..CAPTURE)
            .map(|k| match k % 480 {
                0..=239 => 78,
                240 => 103,
                241 => 153,
                _ => 178,
            })
            .collect();
        let c = Capture::new(&sq, false, [0; 4], 0);
        assert_eq!(glitches(&c), 0);
        // A torn read at the foot of an edge, one in the flat: two.
        sq[239] = 30;
        sq[1000] = 200;
        let c = Capture::new(&sq, false, [0; 4], 0);
        assert_eq!(glitches(&c), 2);
        // Ringing a few samples long is no glitch.
        let ring: Vec<u8> = (0..CAPTURE).map(|k| (128.0 + 60.0 * libm::sin(k as f64 * 6.283185307 / 6.0)) as u8).collect();
        assert_eq!(glitches(&Capture::new(&ring, false, [0; 4], 0)), 0);
    }


    #[test]
    fn measures_ring_skew() {
        // Ring 2 takes its samples 0.3 of a sample late: it shows +30, its
        // neighbours in time (rings 1 and 3) half that the other way.
        let late = |u: usize| if (1 + u) % 4 == 2 { 0.3 } else { 0.0 };
        let sig = |u: usize| (128.0 + 100.0 * libm::sin((u as f64 + late(u)) * 6.283185307 / 40.0)).round() as u8;
        let (buf, next) = rings(70_001, 1, sig);
        let c = Capture::new(&buf, true, next, 1);
        let mut acc = [(0f32, 0f32); 4];
        skews(&c, &mut acc);
        let t = crate::app::ScopeTest { skews: acc, ..crate::app::ScopeTest::NEW };
        let k = t.skew();
        assert!((k[2] - 30).abs() <= 4 && (k[1] + 15).abs() <= 4 && (k[3] + 15).abs() <= 4 && k[0].abs() <= 4, "{k:?}");
        // Evenly spaced: all near 0.
        let even = |u: usize| (128.0 + 100.0 * libm::sin(u as f64 * 6.283185307 / 40.0)).round() as u8;
        let (buf, next) = rings(70_001, 1, even);
        let mut acc = [(0f32, 0f32); 4];
        skews(&Capture::new(&buf, true, next, 1), &mut acc);
        let k = crate::app::ScopeTest { skews: acc, ..crate::app::ScopeTest::NEW }.skew();
        assert!(k.iter().all(|v| v.abs() <= 4), "{k:?}");
    }

}
