//! Protocol of the multimeter chip (UART, 9600 baud, 8N1).
//!
//! The chip streams 12-byte frames `5A A5 ..` holding LCD segment data and
//! answers commands with 10-byte frames `AA 55 ..`.

/// Knob positions, in the order of the rotary switch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Auto,
    Voltage,
    Resistance,
    Continuity,
    Diode,
    Capacitance,
    Temperature,
    Frequency,
    MilliAmp,
    Amp,
    /// Live-wire detection, selected with a key rather than the knob.
    Live,
}

impl Mode {
    /// `pos` is the knob position, 1..=10.
    pub fn from_knob(pos: u8) -> Option<Mode> {
        use Mode::*;
        Some(match pos {
            1 => Auto,
            2 => Voltage,
            3 => Resistance,
            4 => Continuity,
            5 => Diode,
            6 => Capacitance,
            7 => Temperature,
            8 => Frequency,
            9 => MilliAmp,
            10 => Amp,
            _ => return None,
        })
    }

    pub fn has_ac(self) -> bool {
        matches!(self, Mode::Voltage | Mode::MilliAmp | Mode::Amp)
    }

    /// Mode code understood by the chip. This enum is the only source of
    /// commands: the chip also accepts factory calibration commands, which
    /// must never be sent.
    fn code(self, ac: bool) -> u8 {
        match (self, ac) {
            (Mode::Auto, _) => 0x14,
            (Mode::Voltage, false) => 0x0C,
            (Mode::Voltage, true) => 0x0D,
            (Mode::Resistance, _) => 0x0B,
            (Mode::Continuity, _) => 0x17,
            (Mode::Diode, _) => 0x0E,
            (Mode::Capacitance, _) => 0x0A,
            (Mode::Temperature, _) => 0x12,
            (Mode::Frequency, _) => 0x0F,
            (Mode::MilliAmp, false) => 0x11,
            (Mode::MilliAmp, true) => 0x16,
            (Mode::Amp, false) => 0x10,
            (Mode::Amp, true) => 0x15,
            (Mode::Live, _) => 0x13,
        }
    }

    pub fn command(self, ac: bool) -> [u8; 10] {
        let code = self.code(ac);
        [0xAA, 0x55, 0x05, code, 0, 0, 0, 0, 0, 0x05 + code]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    MilliVolt,
    Volt,
    Ohm,
    KiloOhm,
    MegaOhm,
    NanoFarad,
    MicroFarad,
    MilliFarad,
    Farad,
    MicroAmp,
    MilliAmp,
    Amp,
    Celsius,
    Fahrenheit,
    Hertz,
    KiloHertz,
    MegaHertz,
    None,
}

impl Unit {
    /// Multiplier to the base unit (V, ohm, F, A, C, Hz).
    pub fn scale(self) -> f32 {
        use Unit::*;
        match self {
            NanoFarad => 1e-9,
            MicroFarad | MicroAmp => 1e-6,
            MilliVolt | MilliFarad | MilliAmp => 1e-3,
            KiloOhm | KiloHertz => 1e3,
            MegaOhm | MegaHertz => 1e6,
            _ => 1.0,
        }
    }

    pub fn label(self) -> &'static str {
        use Unit::*;
        match self {
            MilliVolt => "mV",
            Volt => "V",
            Ohm => "Ohm",
            KiloOhm => "kOhm",
            MegaOhm => "MOhm",
            NanoFarad => "nF",
            MicroFarad => "uF",
            MilliFarad => "mF",
            Farad => "F",
            MicroAmp => "uA",
            MilliAmp => "mA",
            Amp => "A",
            Celsius => "C",
            Fahrenheit => "F",
            Hertz => "Hz",
            KiloHertz => "kHz",
            MegaHertz => "MHz",
            None => "",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Value {
    /// Display counts (0..=19999, signed) and digits after the point.
    Number { counts: i32, decimals: u8 },
    Overload,
    /// Chip shows "Auto" (nothing connected in automatic mode).
    AutoIdle,
    Blank,
    /// Segment pattern without a numeric meaning.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Coupling {
    None,
    Dc,
    Ac,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Reading {
    pub value: Value,
    pub unit: Unit,
    pub coupling: Coupling,
    /// What is measured; differs from the knob in automatic mode.
    pub mode: Mode,
}

impl Reading {
    /// Value in base units.
    pub fn base(&self) -> Option<f32> {
        match self.value {
            Value::Number { counts, decimals } => {
                Some(counts as f32 / POW10[decimals as usize] as f32 * self.unit.scale())
            }
            _ => None,
        }
    }
}

pub const POW10: [i32; 5] = [1, 10, 100, 1000, 10000];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame(pub [u8; 12]);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Packet {
    Data(Frame),
    /// The chip confirmed the command with this mode code.
    Ack(u8),
}

/// Splits the byte stream into packets, resynchronising on noise.
pub struct Parser {
    buf: [u8; 12],
    len: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub const fn new() -> Self {
        Parser { buf: [0; 12], len: 0 }
    }

    pub fn push(&mut self, byte: u8) -> Option<Packet> {
        if self.len == 1 {
            let ok = matches!((self.buf[0], byte), (0x5A, 0xA5) | (0xAA, 0x55));
            if !ok {
                self.len = 0;
            }
        }
        if self.len == 0 && byte != 0x5A && byte != 0xAA {
            return None;
        }
        self.buf[self.len] = byte;
        self.len += 1;
        if self.buf[0] == 0xAA && self.len == 10 {
            self.len = 0;
            return Some(Packet::Ack(self.buf[3]));
        }
        if self.len == 12 {
            self.len = 0;
            return Some(Packet::Data(Frame(self.buf)));
        }
        None
    }
}

const BLANK: u8 = 0x10;

/// Seven-segment pattern to digit; letters get codes above 9.
fn segment(bits: u8) -> u8 {
    match bits & 0xEF {
        0xEB => 0,
        0x0A => 1,
        0xAD => 2,
        0x8F => 3,
        0x4E => 4,
        0xC7 => 5,
        0xE7 => 6,
        0x8A => 7,
        0xEF => 8,
        0xCF => 9,
        0xEE => 0x0A, // A
        0x23 => 0x0B, // u
        0x65 => 0x0C, // t
        0x27 => 0x0D, // o
        0x61 => 0x0E, // L
        0x00 => BLANK,
        _ => 0xFF,
    }
}

impl Frame {
    fn digits(&self) -> [u8; 4] {
        let b = &self.0;
        core::array::from_fn(|i| segment((b[2 + i] & 0xF0) | (b[3 + i] & 0x0F)))
    }

    pub fn decode(&self, knob: Mode) -> Reading {
        let b = &self.0;
        let d = self.digits();
        let (mode, unit, coupling) = self.function(knob);

        let value = if d == [0x0A, 0x0B, 0x0C, 0x0D] {
            Value::AutoIdle
        } else if d[1] == 0 && d[2] == 0x0E {
            Value::Overload
        } else if d == [BLANK; 4] {
            Value::Blank
        } else if d.iter().all(|&x| x <= 9 || x == BLANK) {
            let mut counts = d
                .iter()
                .fold(0i32, |a, &x| a * 10 + if x == BLANK { 0 } else { x as i32 });
            let freq = mode == Mode::Frequency;
            if !freq && b[2] & 0x08 != 0 {
                counts += 10000;
            }
            let decimals = if !freq && b[8] & 0x80 != 0 {
                4
            } else if b[3] & 0x10 != 0 {
                3
            } else if b[4] & 0x10 != 0 {
                2
            } else {
                (b[5] & 0x10 != 0) as u8
            };
            if b[2] & 0x10 != 0 {
                counts = -counts;
            }
            Value::Number { counts, decimals }
        } else {
            Value::Other
        };
        Reading { value, unit, coupling, mode }
    }

    fn function(&self, knob: Mode) -> (Mode, Unit, Coupling) {
        let b = &self.0;
        let milli = b[7] & 0x01 != 0;
        let coupling = if b[2] & 0x02 != 0 {
            Coupling::Dc
        } else if b[2] & 0x01 != 0 {
            Coupling::Ac
        } else {
            Coupling::None
        };
        let prefixed = |one, kilo, mega| {
            if b[7] & 0x04 != 0 {
                mega
            } else if b[6] & 0x40 != 0 {
                kilo
            } else {
                one
            }
        };
        let ohms = prefixed(Unit::Ohm, Unit::KiloOhm, Unit::MegaOhm);
        let volts = if milli { Unit::MilliVolt } else { Unit::Volt };
        let amps = if b[6] & 0x10 != 0 {
            Unit::MicroAmp
        } else if milli {
            Unit::MilliAmp
        } else {
            Unit::Amp
        };
        match knob {
            Mode::Auto => {
                if b[7] & 0x20 != 0 {
                    (Mode::Resistance, ohms, Coupling::None)
                } else if coupling != Coupling::None {
                    (Mode::Voltage, volts, coupling)
                } else if b[7] & 0x08 != 0 {
                    (Mode::Continuity, ohms, Coupling::None)
                } else {
                    (Mode::Auto, Unit::None, Coupling::None)
                }
            }
            Mode::Voltage => (knob, volts, coupling),
            Mode::Resistance | Mode::Continuity => (knob, ohms, Coupling::None),
            Mode::Diode => (knob, volts, Coupling::None),
            Mode::Capacitance => {
                let unit = if b[6] & 0x20 != 0 {
                    Unit::NanoFarad
                } else if b[6] & 0x10 != 0 {
                    Unit::MicroFarad
                } else if milli {
                    Unit::MilliFarad
                } else {
                    Unit::Farad
                };
                (knob, unit, Coupling::None)
            }
            Mode::Temperature => (knob, Unit::Celsius, Coupling::None),
            Mode::Frequency => (
                knob,
                prefixed(Unit::Hertz, Unit::KiloHertz, Unit::MegaHertz),
                Coupling::None,
            ),
            Mode::MilliAmp | Mode::Amp => (knob, amps, coupling),
            Mode::Live => (knob, Unit::None, Coupling::None),
        }
    }
}

/// Builds frames the way the chip does. For tests and the PC simulator.
pub fn encode(counts: i32, decimals: u8, flags: [u8; 3], coupling: Coupling) -> Frame {
    const SEG: [u8; 10] = [0xEB, 0x0A, 0xAD, 0x8F, 0x4E, 0xC7, 0xE7, 0x8A, 0xEF, 0xCF];
    let mut b = [0u8; 12];
    b[0] = 0x5A;
    b[1] = 0xA5;
    let n = counts.unsigned_abs();
    for (i, p) in [1000u32, 100, 10, 1].into_iter().enumerate() {
        let s = SEG[(n / p % 10) as usize];
        b[2 + i] |= s & 0xE0;
        b[3 + i] |= s & 0x0F;
    }
    b[2] |= match coupling {
        Coupling::Dc => 2,
        Coupling::Ac => 1,
        Coupling::None => 0,
    };
    b[2] |= if n >= 10000 { 0x08 } else { 0 } | if counts < 0 { 0x10 } else { 0 };
    b[6] |= flags[0];
    b[7] |= flags[1];
    b[8] |= flags[2];
    match decimals {
        4 => b[8] |= 0x80,
        3 => b[3] |= 0x10,
        2 => b[4] |= 0x10,
        1 => b[5] |= 0x10,
        _ => {}
    }
    Frame(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(p: &mut Parser, bytes: &[u8]) -> Vec<Packet> {
        bytes.iter().filter_map(|&b| p.push(b)).collect()
    }

    #[test]
    fn numbers_survive_a_round_trip() {
        for counts in (-19999..=19999).step_by(7) {
            for decimals in 0..=4 {
                let r = encode(counts, decimals, [0; 3], Coupling::Dc).decode(Mode::Voltage);
                assert_eq!(r.value, Value::Number { counts, decimals });
                assert_eq!((r.unit, r.coupling), (Unit::Volt, Coupling::Dc));
            }
        }
    }

    #[test]
    fn parser_resynchronises() {
        let f = encode(1234, 2, [0; 3], Coupling::Dc);
        let mut p = Parser::new();
        let mut stream = vec![0x00, 0x5A, 0x5A, 0x13, 0xAA];
        stream.extend(f.0);
        stream.extend([0xAA, 0x55, 5, 0x0C, 0, 0, 0, 0xAA, 0, 0]);
        stream.extend(f.0);
        assert_eq!(
            feed(&mut p, &stream),
            [Packet::Data(f), Packet::Ack(0x0C), Packet::Data(f)]
        );
    }

    #[test]
    fn calibration_command_is_unreachable() {
        use Mode::*;
        let allowed = [
            0x14, 0x0C, 0x0D, 0x0B, 0x17, 0x0E, 0x0A, 0x12, 0x0F, 0x11, 0x16, 0x10, 0x15, 0x13,
        ];
        for m in [
            Auto, Voltage, Resistance, Continuity, Diode, Capacitance, Temperature, Frequency,
            MilliAmp, Amp, Live,
        ] {
            for ac in [false, true] {
                let c = m.command(ac);
                assert_eq!(&c[..3], &[0xAA, 0x55, 0x05]);
                assert!(allowed.contains(&c[3]));
                assert_eq!(c[9], c[2] + c[3]);
            }
        }
    }
}
