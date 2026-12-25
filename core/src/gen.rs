//! Signal generator: waveform tables and the timer plan.
//!
//! The output is the chip's 12-bit DAC, stepped through a table of points by a
//! timer; the table repeats once per period. The frequency is
//! `TIMER_HZ / (points * divider)`, so for each frequency the plan picks the
//! number of points and the timer divider that come closest to it.

/// Timer clock (APB1 timers at 240 MHz).
pub const TIMER_HZ: u64 = 240_000_000;
/// Fastest DAC update the plan uses, samples per second.
pub const MAX_RATE: u64 = 5_000_000;
/// Table size; also the most points per period.
pub const MAX_POINTS: usize = 2048;
/// Frequency limits, in 0.1 Hz.
pub const MIN_DHZ: u32 = 1;
pub const MAX_DHZ: u32 = 500_000;
/// Amplitude limit, in 0.1 V.
pub const MAX_DV: u8 = 30;
/// Output range, 0.01 V.
pub const MAX_CV: u16 = 300;
/// Shortest DAC step or PWM part, timer clocks.
const MIN_CLOCKS: u64 = TIMER_HZ / MAX_RATE;
/// DAC level of 0 V out, and of the full 3.0 V.
const DAC_LOW: f32 = 20.0;
const DAC_SPAN: f32 = 4075.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wave {
    Sine,
    Square,
    Triangle,
    RampUp,
    RampDown,
    HalfSine,
    FullSine,
    Staircase,
    ExpRise,
    ExpFall,
    Sinc,
    Noise,
    Dc,
}

pub const WAVES: [Wave; 13] = [
    Wave::Sine,
    Wave::Square,
    Wave::Triangle,
    Wave::RampUp,
    Wave::RampDown,
    Wave::HalfSine,
    Wave::FullSine,
    Wave::Staircase,
    Wave::ExpRise,
    Wave::ExpFall,
    Wave::Sinc,
    Wave::Noise,
    Wave::Dc,
];

impl Wave {
    pub fn name(self) -> &'static str {
        match self {
            Wave::Sine => "Sine",
            Wave::Square => "Square",
            Wave::Triangle => "Triangle",
            Wave::RampUp => "Ramp up",
            Wave::RampDown => "Ramp down",
            Wave::HalfSine => "Half sine",
            Wave::FullSine => "Full sine",
            Wave::Staircase => "Staircase",
            Wave::ExpRise => "Exp rise",
            Wave::ExpFall => "Exp fall",
            Wave::Sinc => "Sinc",
            Wave::Noise => "Noise",
            Wave::Dc => "DC",
        }
    }

    pub fn index(self) -> u8 {
        WAVES.iter().position(|&w| w == self).unwrap_or(0) as u8
    }

    pub fn from_index(i: u8) -> Option<Wave> {
        WAVES.get(i as usize).copied()
    }

    /// Where the shape's own zero lies, as a level 0..=1: the middle for shapes
    /// that swing both ways, the bottom for those that only rise from zero.
    pub fn zero(self) -> f32 {
        match self {
            Wave::HalfSine | Wave::FullSine | Wave::Staircase | Wave::ExpRise | Wave::ExpFall | Wave::Dc => 0.0,
            Wave::Sinc => 0.2172 / 1.2172,
            _ => 0.5,
        }
    }

    /// What the duty setting means for this shape, if anything.
    pub fn duty_name(self) -> Option<&'static str> {
        match self {
            Wave::Square => Some("Duty"),
            Wave::Triangle => Some("Symmetry"),
            _ => None,
        }
    }

    /// Level at `x` in 0..1 of the period, 0..=1. `duty` is 0..1.
    fn level(self, x: f32, duty: f32, noise: &mut u32) -> f32 {
        use core::f32::consts::PI;
        match self {
            Wave::Sine => 0.5 + 0.5 * libm::sinf(2.0 * PI * x),
            Wave::Square => (x < duty) as u8 as f32,
            Wave::Triangle if x < duty => x / duty,
            Wave::Triangle => (1.0 - x) / (1.0 - duty),
            Wave::RampUp => x,
            Wave::RampDown => 1.0 - x,
            Wave::HalfSine if x < 0.5 => libm::sinf(2.0 * PI * x),
            Wave::HalfSine => 0.0,
            Wave::FullSine => libm::sinf(PI * x),
            Wave::Staircase => libm::floorf(x * 8.0) / 7.0,
            Wave::ExpRise => (1.0 - libm::expf(-5.0 * x)) / (1.0 - libm::expf(-5.0)),
            Wave::ExpFall => (libm::expf(-5.0 * x) - libm::expf(-5.0)) / (1.0 - libm::expf(-5.0)),
            Wave::Sinc => {
                // Four lobes each side; scaled so the lowest dip is 0.
                let t = 8.0 * PI * (x - 0.5);
                let s = if t == 0.0 { 1.0 } else { libm::sinf(t) / t };
                (s + 0.2172) / 1.2172
            }
            Wave::Noise => {
                *noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (*noise >> 8) as f32 / (1u32 << 24) as f32
            }
            Wave::Dc => 1.0,
        }
    }
}

/// What the generator puts out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Gen {
    pub wave: Wave,
    /// Frequency, 0.1 Hz.
    pub dhz: u32,
    /// Peak to peak, 0.1 V; for DC the level.
    pub dv: u8,
    /// Duty or symmetry, 0.1 % (1..=999).
    pub duty: u16,
    /// Where the shape's own zero sits, 0.01 V: the middle of a sine, the
    /// foot of a half sine. Kept so the whole shape fits in 0..3.0 V.
    pub offset: u16,
}

impl Gen {
    pub const DEFAULT: Gen = Gen { wave: Wave::Sine, dhz: 10_000, dv: 30, duty: 500, offset: 150 };

    /// Peak to peak, 0.01 V.
    pub fn cv(&self) -> u16 {
        self.dv as u16 * 10
    }

    /// The offset range that keeps the shape inside the output range.
    pub fn offset_range(&self) -> (u16, u16) {
        let lo = libm::roundf(self.cv() as f32 * self.wave.zero()) as u16;
        (lo, lo + MAX_CV - self.cv())
    }

    /// Moves the offset back into range after any change.
    pub fn fit(&mut self) {
        if self.wave == Wave::Dc {
            return;
        }
        let (lo, hi) = self.offset_range();
        self.offset = self.offset.clamp(lo, hi);
    }

    /// The lowest and highest level, 0.01 V.
    pub fn levels(&self) -> (u16, u16) {
        if self.wave == Wave::Dc {
            return (self.cv(), self.cv());
        }
        let lo = self.offset - self.offset_range().0;
        (lo, lo + self.cv())
    }

    /// Packed into 6 bytes for the settings record. Records from before the
    /// offset have 0 there, which `fit` turns into their old shape: the
    /// lowest point at 0 V.
    pub fn pack(&self) -> [u8; 6] {
        let v = self.dhz as u64
            | (self.duty as u64) << 19
            | (self.wave.index() as u64) << 29
            | (self.dv as u64) << 33
            | (self.offset as u64) << 38;
        let b = v.to_le_bytes();
        [b[0], b[1], b[2], b[3], b[4], b[5]]
    }

    pub fn unpack(b: &[u8]) -> Option<Gen> {
        let mut w = [0u8; 8];
        w[..6].copy_from_slice(b.get(..6)?);
        let v = u64::from_le_bytes(w);
        let mut g = Gen {
            dhz: (v & 0x7FFFF) as u32,
            duty: (v >> 19 & 0x3FF) as u16,
            wave: Wave::from_index((v >> 29 & 0xF) as u8)?,
            dv: (v >> 33 & 0x1F) as u8,
            offset: (v >> 38 & 0x3FF) as u16,
        };
        let ok = (MIN_DHZ..=MAX_DHZ).contains(&g.dhz)
            && (1..=999).contains(&g.duty)
            && (1..=MAX_DV).contains(&g.dv)
            && g.offset <= MAX_CV;
        g.fit();
        ok.then_some(g)
    }
}

/// Ready settings for common jobs.
pub const PRESETS: [(&str, Gen); 5] = [
    ("1 kHz sine", Gen { wave: Wave::Sine, dhz: 10_000, dv: 30, duty: 500, offset: 150 }),
    ("50 Hz sine", Gen { wave: Wave::Sine, dhz: 500, dv: 30, duty: 500, offset: 150 }),
    ("1 kHz square", Gen { wave: Wave::Square, dhz: 10_000, dv: 30, duty: 500, offset: 150 }),
    ("Servo 50 Hz 1.5 ms", Gen { wave: Wave::Square, dhz: 500, dv: 30, duty: 75, offset: 150 }),
    ("Test 10 kHz square", Gen { wave: Wave::Square, dhz: 100_000, dv: 30, duty: 500, offset: 150 }),
];

/// Frequency sweep: from the generator's frequency to `to_dhz` and back to
/// the start, over and over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SweepMode {
    Off,
    Linear,
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sweep {
    pub mode: SweepMode,
    /// End frequency, 0.1 Hz.
    pub to_dhz: u32,
    /// Time from start to end, 0.1 s.
    pub ds: u16,
}

impl Sweep {
    pub const DEFAULT: Sweep = Sweep { mode: SweepMode::Off, to_dhz: 100_000, ds: 50 };
    pub const MAX_DS: u16 = 1000;

    pub fn on(&self) -> bool {
        self.mode != SweepMode::Off
    }

    /// The frequency `ms` after the start, 0.1 Hz.
    pub fn dhz_at(&self, from: u32, ms: u32) -> u32 {
        let total = self.ds.max(1) as u32 * 100;
        let x = (ms % total) as f32 / total as f32;
        let (a, b) = (from as f32, self.to_dhz as f32);
        let f = match self.mode {
            SweepMode::Log => a * libm::powf(b / a, x),
            _ => a + (b - a) * x,
        };
        (libm::roundf(f) as u32).clamp(MIN_DHZ, MAX_DHZ)
    }
}

/// Table points for a sweep: as many as the top frequency allows.
pub fn sweep_points(from: u32, to: u32) -> u16 {
    let top = from.max(to).clamp(MIN_DHZ, MAX_DHZ) as u64;
    (TIMER_HZ * 10 / (top * MIN_CLOCKS)).clamp(2, MAX_POINTS as u64) as u16
}

/// Timer prescaler and reload for `points` per period at `dhz`.
pub fn rate(points: u16, dhz: u32) -> (u16, u16) {
    let dhz = dhz.clamp(MIN_DHZ, MAX_DHZ) as u64;
    let n = points.max(1) as u64;
    split(((TIMER_HZ * 10 + dhz * n / 2) / (dhz * n)).max(MIN_CLOCKS))
}

/// A square wave timed by the timer itself: the DAC table holds just the
/// high and the low level, and a second DMA channel reloads the timer with
/// the length of each, so the duty is exact to one timer tick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pwm {
    pub psc: u16,
    /// Ticks high and low.
    pub high: u16,
    pub low: u16,
}

impl Pwm {
    /// The frequency this gives, mHz.
    pub fn mhz(&self) -> u64 {
        let d = (self.psc as u64 + 1) * (self.high as u64 + self.low as u64);
        (TIMER_HZ * 1000 + d / 2) / d
    }

    /// The duty this gives, 0.001 %.
    pub fn duty(&self) -> u32 {
        (self.high as u64 * 100_000 / (self.high as u64 + self.low as u64)) as u32
    }
}

pub fn pwm(dhz: u32, duty: u16) -> Pwm {
    let dhz = dhz.clamp(MIN_DHZ, MAX_DHZ) as u64;
    let period = (TIMER_HZ * 10 + dhz / 2) / dhz;
    let high = ((period * duty as u64 + 500) / 1000).clamp(MIN_CLOCKS, period - MIN_CLOCKS);
    // The smallest prescaler that fits, or a little more if it divides better.
    let first = high.max(period - high).div_ceil(65_536);
    let mut best = (u64::MAX, Pwm { psc: 0, high: 1, low: 1 });
    for k in first..first + if first > 1 { 128 } else { 1 } {
        let ticks = (period + k / 2) / k;
        let min = MIN_CLOCKS.div_ceil(k);
        let high_t = ((high + k / 2) / k).clamp(min, ticks - min);
        let err = (ticks * k).abs_diff(period) + (high_t * k).abs_diff(high);
        if err < best.0 && high_t.max(ticks - high_t) <= 65_536 {
            best = (err, Pwm { psc: (k - 1) as u16, high: high_t as u16, low: (ticks - high_t) as u16 });
        }
    }
    best.1
}

/// Timer settings for one frequency.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Plan {
    /// Table points per period.
    pub points: u16,
    /// Timer prescaler and reload: one point lasts (psc+1)*(arr+1) clocks.
    pub psc: u16,
    pub arr: u16,
}

impl Plan {
    pub fn divider(&self) -> u64 {
        (self.psc as u64 + 1) * (self.arr as u64 + 1)
    }

    /// The frequency this gives, mHz.
    pub fn mhz(&self) -> u64 {
        (TIMER_HZ * 1000 + self.divider() * self.points as u64 / 2) / (self.divider() * self.points as u64)
    }
}

/// Prescaler and reload for a divider; the divider they give may differ a little.
fn split(d: u64) -> (u16, u16) {
    let psc = (d - 1) / 65_536;
    let arr = ((d + (psc + 1) / 2) / (psc + 1)).clamp(1, 65_536) - 1;
    (psc as u16, arr as u16)
}

/// The plan nearest to `dhz` (0.1 Hz), with as many points as the DAC rate allows.
pub fn plan(dhz: u32) -> Plan {
    let dhz = dhz.clamp(MIN_DHZ, MAX_DHZ) as u64;
    // Clock ticks per period, times dhz: TIMER_HZ * 10.
    let want = TIMER_HZ * 10;
    let min_div = TIMER_HZ / MAX_RATE;
    let most = (want / (dhz * min_div)).clamp(2, MAX_POINTS as u64);
    let mut best: Option<(u64, Plan)> = None;
    for n in (most / 2).max(2)..=most {
        let d = ((want + dhz * n / 2) / (dhz * n)).max(min_div);
        let (psc, arr) = split(d);
        let p = Plan { points: n as u16, psc, arr };
        let err = (p.divider() * n * dhz).abs_diff(want);
        if best.is_none_or(|(e, _)| err <= e) {
            best = Some((err, p));
        }
    }
    best.map(|(_, p)| p).unwrap_or(Plan { points: 2, psc: 0, arr: 47 })
}

/// DAC code for a level in 0.01 V.
pub fn dac(cv: f32) -> u16 {
    (DAC_LOW + cv.clamp(0.0, MAX_CV as f32) * DAC_SPAN / MAX_CV as f32 + 0.5).min(4095.0) as u16
}

/// DAC levels for one period of `g` into `table[..points]`.
pub fn fill(table: &mut [u16], points: usize, g: &Gen) {
    let duty = g.duty as f32 / 1000.0;
    let (amp, zero) = (g.cv() as f32, g.wave.zero());
    let mut noise = 0x1234_5678;
    let n = points.min(table.len());
    for (i, v) in table[..n].iter_mut().enumerate() {
        let x = i as f32 / n as f32;
        let l = g.wave.level(x, duty, &mut noise).clamp(0.0, 1.0);
        *v = match g.wave {
            Wave::Dc => dac(amp),
            _ => dac(g.offset as f32 + (l - zero) * amp),
        };
    }
}

/// The output as measured: frequency (if two or more periods were seen),
/// the lowest and highest level, and the share of time above the middle
/// (0.1 %).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Measured {
    pub mhz: Option<u64>,
    pub lo_mv: u32,
    pub hi_mv: u32,
    pub duty: Option<u16>,
}

/// Measures ADC samples (12 bits of 3.3 V) taken every `dt_ns`.
pub fn measure(s: &[u16], dt_ns: u64) -> Measured {
    let (lo, hi) = s.iter().fold((u16::MAX, 0), |(l, h), &v| (l.min(v), h.max(v)));
    let mv = |v: u16| v as u32 * 3300 / 4095;
    let mut m = Measured { mhz: None, lo_mv: mv(lo), hi_mv: mv(hi), duty: None };
    if s.is_empty() || hi - lo < 40 {
        return m;
    }
    // Rising crossings of the middle, with 10 % hysteresis.
    let span = (hi - lo) as u32;
    let (low, high) = (lo as u32 + span * 4 / 10, lo as u32 + span * 6 / 10);
    let (mut armed, mut first, mut last, mut n) = (false, 0, 0, 0u64);
    for (i, &v) in s.iter().enumerate() {
        let v = v as u32;
        if v < low {
            armed = true;
        } else if v > high && armed {
            armed = false;
            if n == 0 {
                first = i;
            }
            last = i;
            n += 1;
        }
    }
    if n >= 3 {
        m.mhz = Some((n - 1) * 1_000_000_000_000 / ((last - first) as u64 * dt_ns));
        // Whole periods only, so the share is not tilted by a part period.
        let mid = (lo as u32 + hi as u32) / 2;
        let above = s[first..last].iter().filter(|&&v| v as u32 > mid).count();
        m.duty = Some((above * 1000 / (last - first)) as u16);
    }
    m
}

/// Frequency of slow signals from single samples taken whenever the main
/// loop comes round, each with its time. A crossing of the middle is placed
/// between the two samples around it; the period is the middle one of the
/// last crossings' spacings, so a crossing lost while the screen is drawn
/// does not count.
pub struct Tracker {
    /// Expected low and high ADC level, for the crossing thresholds.
    lo: u16,
    hi: u16,
    seen: (u16, u16),
    armed: bool,
    prev: Option<(u16, u32)>,
    last: Option<u32>,
    gaps: [u32; 16],
    n: usize,
    start: Option<u32>,
}

impl Tracker {
    /// Longest window, µs: two crossings of 0.1 Hz.
    const LONGEST_US: u32 = 25_000_000;

    /// The levels seen so far in this window, no frequency yet.
    pub fn partial(&self) -> Measured {
        let mv = |v: u16| v as u32 * 3300 / 4095;
        Measured { mhz: None, lo_mv: mv(self.seen.0.min(self.seen.1)), hi_mv: mv(self.seen.1), duty: None }
    }

    pub fn new(lo: u16, hi: u16) -> Tracker {
        Tracker { lo, hi, seen: (u16::MAX, 0), armed: false, prev: None, last: None, gaps: [0; 16], n: 0, start: None }
    }

    /// One sample at `t_us`; a result when a window is over.
    pub fn feed(&mut self, v: u16, t_us: u32) -> Option<Measured> {
        let start = *self.start.get_or_insert(t_us);
        self.seen = (self.seen.0.min(v), self.seen.1.max(v));
        let span = self.hi.saturating_sub(self.lo) as u32;
        let (low, mid) = (self.lo as u32 + span * 4 / 10, self.lo as u32 + span / 2);
        if (v as u32) < low {
            self.armed = true;
        }
        if let (true, Some((pv, pt))) = (self.armed && v as u32 >= mid && span >= 40, self.prev) {
            if (pv as u32) < mid {
                self.armed = false;
                let frac = (mid - pv as u32) as u64 * 1024 / (v as u32 - pv as u32) as u64;
                let t = pt.wrapping_add((t_us.wrapping_sub(pt) as u64 * frac / 1024) as u32);
                if let Some(l) = self.last {
                    self.gaps[self.n % self.gaps.len()] = t.wrapping_sub(l);
                    self.n += 1;
                }
                self.last = Some(t);
            }
        }
        self.prev = Some((v, t_us));
        let age = t_us.wrapping_sub(start);
        // One whole period is enough: its two crossings are placed exactly.
        if !(age >= 2_000_000 && self.n >= 1 || age >= Self::LONGEST_US) {
            return None;
        }
        let k = self.n.min(self.gaps.len());
        let mut g = self.gaps;
        g[..k].sort_unstable();
        let m = Measured { mhz: (k > 0).then(|| 1_000_000_000_000 / g[k / 2].max(1) as u64 / 1000), ..self.partial() };
        *self = Tracker { last: self.last, prev: self.prev, armed: self.armed, ..Tracker::new(self.lo, self.hi) };
        Some(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_are_close() {
        for dhz in [1, 7, 10, 500, 9_999, 10_000, 123_457, 370_000, 470_000, 499_999, 500_000] {
            let p = plan(dhz);
            let want = dhz as u64 * 100;
            let err = p.mhz().abs_diff(want) as f64 / want as f64;
            assert!(err < 2e-4, "{dhz}: {p:?} gives {} mHz", p.mhz());
            assert!(p.divider() >= TIMER_HZ / MAX_RATE, "DAC rate kept");
            assert!(p.points as usize <= MAX_POINTS);
        }
        assert_eq!(plan(500_000), Plan { points: 100, psc: 0, arr: 47 });
        assert_eq!((plan(10_000).points, plan(10_000).mhz()), (2000, 1_000_000), "1 kHz: exact, near the full table");
        assert!(plan(1).psc > 0, "0.1 Hz needs the prescaler");
    }

    #[test]
    fn shapes() {
        let mut t = [0u16; MAX_POINTS];
        let g = Gen { wave: Wave::Square, dhz: 500, dv: 30, duty: 75, offset: 150 };
        fill(&mut t, 2000, &g);
        assert_eq!(t[..2000].iter().filter(|&&v| v == 4095).count(), 150, "7.5 % high");
        assert_eq!(t[1999], 20);
        let mut half = Gen { wave: Wave::Sine, dv: 15, ..g };
        half.fit();
        fill(&mut t, 1000, &half);
        let (lo, hi) = (t[..1000].iter().min().unwrap(), t[..1000].iter().max().unwrap());
        assert_eq!((*lo, *hi), (dac(75.0), dac(225.0)), "1.5 Vpp around 1.5 V");
        half.offset = 0;
        half.fit();
        assert_eq!((half.offset, half.levels()), (75, (0, 150)), "offset kept in range");
        let mut hs = Gen { wave: Wave::HalfSine, ..half };
        hs.fit();
        assert_eq!(hs.offset_range(), (0, 150), "a half sine stands on its offset");
        for w in WAVES {
            fill(&mut t, 100, &Gen { wave: w, ..g });
            assert!(t[..100].iter().all(|&v| (20..=4095).contains(&v)), "{w:?}");
        }
    }

    #[test]
    fn measures() {
        // 1 kHz sine sampled every 2 us for 8 ms.
        let s: std::vec::Vec<u16> =
            (0..4000).map(|i| (2048.0 + 2000.0 * libm::sin(i as f64 * 2e-6 * 1000.0 * 6.2832)) as u16).collect();
        let m = measure(&s, 2000);
        assert!(m.mhz.is_some_and(|f| f.abs_diff(1_000_000) < 2_000), "{m:?}");
        assert!(m.lo_mv < 50 && m.hi_mv > 3240);
        assert!(m.duty.is_some_and(|d| d.abs_diff(500) < 10), "{m:?}");
        assert_eq!(measure(&[1000; 100], 2000).mhz, None, "flat: no frequency");
    }

    #[test]
    fn packs() {
        for (_, g) in PRESETS {
            assert_eq!(Gen::unpack(&g.pack()), Some(g));
        }
        let g = Gen { wave: Wave::Dc, dhz: MAX_DHZ, dv: MAX_DV, duty: 999, offset: 150 };
        assert_eq!(Gen::unpack(&g.pack()), Some(g));
        assert_eq!(Gen::unpack(&[0; 6]), None);
        // A record from before the offset: 1 V sine, offset 0 -> foot at 0 V.
        let mut old = Gen { dv: 10, offset: 0, ..Gen::DEFAULT }.pack();
        old[5] = 0;
        assert_eq!(Gen::unpack(&old).map(|g| g.levels()), Some((0, 100)));
    }

    #[test]
    fn pwm_is_exact() {
        for (dhz, duty) in [(500, 75), (10_000, 500), (100_000, 1), (500_000, 999), (1, 500), (37, 333)] {
            let p = pwm(dhz, duty);
            let f = p.mhz() as f64 / (dhz as f64 * 100.0);
            assert!((f - 1.0).abs() < 1e-4, "{dhz}: {p:?}");
            let ticks = (p.psc as u64 + 1) * p.high.min(p.low) as u64;
            assert!(ticks >= 48, "{dhz} {duty}: {p:?}");
            if dhz <= 100_000 && (10..=990).contains(&duty) {
                assert!(p.duty().abs_diff(duty as u32 * 100) <= 30, "{dhz} {duty}: {p:?} {}", p.duty());
            }
        }
        let servo = pwm(500, 75);
        assert_eq!((servo.psc as u64 + 1) * servo.high as u64, 360_000, "1.5 ms at 240 MHz");
    }

    #[test]
    fn sweeps() {
        let s = Sweep { mode: SweepMode::Log, to_dhz: 100_000, ds: 10 };
        assert_eq!(s.dhz_at(1000, 0), 1000);
        assert!(s.dhz_at(1000, 500).abs_diff(10_000) < 3, "log: 10x at the middle");
        assert_eq!(s.dhz_at(1000, 1000), 1000, "starts again");
        let l = Sweep { mode: SweepMode::Linear, ..s };
        assert_eq!(l.dhz_at(1000, 500), 50_500);
        assert_eq!(sweep_points(1000, 500_000), 100);
        let (psc, arr) = rate(100, 1000);
        assert_eq!((psc as u64 + 1) * (arr as u64 + 1) * 100 * 1000, 240_000_000 * 10);
    }

    #[test]
    fn tracks_slow_signals() {
        // 1.25 Hz sine, sampled every 3 ms with 40 ms gaps now and then.
        let mut tr = Tracker::new(20, 4000);
        let (mut t, mut out) = (0u32, None);
        while out.is_none() {
            let v = 2010.0 + 1990.0 * libm::sin(t as f64 * 1e-6 * 1.25 * 6.283185);
            out = tr.feed(v as u16, t);
            t += if t / 1000 % 997 < 3 { 40_000 } else { 3_000 };
        }
        let m = out.unwrap();
        assert!(m.mhz.is_some_and(|f| f.abs_diff(1250) < 3), "{m:?}");
        assert!(m.lo_mv < 30 && m.hi_mv > 3200, "{m:?}");
        // 0.2 Hz: a result two crossings in, so within two periods.
        let mut tr = Tracker::new(20, 4000);
        let (mut t, mut out) = (0u32, None);
        while out.is_none() && t < 25_000_000 {
            let v = 2010.0 + 1990.0 * libm::sin(t as f64 * 1e-6 * 0.2 * 6.283185);
            out = tr.feed(v as u16, t);
            t += 5_000;
        }
        assert!(t <= 10_100_000, "after {t} us");
        assert!(out.unwrap().mhz.is_some_and(|f| f.abs_diff(200) < 2), "{out:?}");
    }
}
