//! Decodes `<knob 1..10> <24 hex digits>` lines from standard input.
use dst_core::dmm::{Frame, Mode, Value};

fn main() {
    for line in std::io::stdin().lines() {
        let line = line.unwrap();
        let (knob, hex) = line.split_once(' ').unwrap();
        let bytes = core::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap());
        let r = Frame(bytes).decode(Mode::from_knob(knob.parse().unwrap()).unwrap());
        let v = match r.value {
            Value::Number { counts, decimals } => format!("{counts} {decimals}"),
            other => format!("{other:?} -"),
        };
        println!("{v} {:?} {:?}", r.unit, r.mode);
    }
}
