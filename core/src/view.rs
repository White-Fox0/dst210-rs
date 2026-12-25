//! Opening a file of DST210RS: text a page at a time, a CSV log as a graph
//! of its values, a screenshot as the picture.
//!
//! The file comes as a stream: `read` calls its argument with the bytes in
//! order, a piece at a time, until that returns false or the file ends.

use crate::record::Line;

/// Characters on a text row (6×10 font) and rows on a page.
pub const COLS: usize = 52;
pub const ROWS: usize = 18;
/// Columns of the graph.
pub const GRAPH_W: usize = 300;

/// The whole file, piece by piece, to the function given.
pub type Read<'a> = &'a mut dyn FnMut(&mut dyn FnMut(&[u8]) -> bool);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    /// A CSV log: a graph, or its text.
    Log,
    /// A screenshot: the firmware draws it straight from the file.
    Picture,
}

/// What a file is, by its extension.
pub fn kind(name: &[u8; 11]) -> Kind {
    match &name[8..] {
        b"CSV" => Kind::Log,
        b"BMP" => Kind::Picture,
        _ => Kind::Text,
    }
}

/// A log's values, per graph column the lowest and highest scaled to
/// 0..=255 between `min` and `max`.
#[derive(Clone, Copy, Debug)]
pub struct Graph {
    pub lo: [u8; GRAPH_W],
    pub hi: [u8; GRAPH_W],
    /// Columns in use: fewer than `GRAPH_W` for a short log.
    pub cols: usize,
    pub points: u32,
    pub min: f32,
    pub max: f32,
    pub avg: f32,
    /// Time from the first row to the last, s.
    pub seconds: f32,
    pub unit: Line<6>,
    /// Rows in more than one unit (the mode changed while recording).
    pub mixed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub name: [u8; 11],
    pub size: u32,
    pub kind: Kind,
    /// A log shown as its graph rather than its text.
    pub graph_on: bool,
    /// First text row shown and rows in all.
    pub top: u32,
    pub rows: u32,
    pub text: [Line<COLS>; ROWS],
    pub graph: Option<Graph>,
    /// The picture is a screenshot this firmware can show, rows from the
    /// top when `top_down`.
    pub picture: Option<bool>,
}

impl View {
    pub fn new(name: [u8; 11], size: u32) -> View {
        let kind = kind(&name);
        View {
            name,
            size,
            kind,
            graph_on: kind == Kind::Log,
            top: 0,
            rows: 0,
            text: [Line::new(); ROWS],
            graph: None,
            picture: None,
        }
    }

    /// Highest first row that still fills the page.
    pub fn last_top(&self) -> u32 {
        self.rows.saturating_sub(ROWS as u32)
    }
}

/// Rows a line goes on over start this far in.
const INDENT: usize = 6;
/// CSV columns lined up; the rest follow as they are.
const CSV_COLS: usize = 6;
/// Longest line read; the rest of it is dropped.
const LINE: usize = 160;

/// The text rows from `v.top` on, and how many rows the file makes. A CSV
/// shows as a table; a line longer than a row goes on over the next ones,
/// broken between fields where it can.
pub fn page(v: &mut View, read: Read) {
    let widths = (v.kind == Kind::Log).then(|| csv_widths(read));
    let (top, mut row) = (v.top, 0u32);
    let text = &mut v.text;
    text.iter_mut().for_each(Line::clear);
    lines(read, &mut |line| {
        let mut shown = Line::<LINE>::new();
        match &widths {
            Some(w) => csv_row(line, w, &mut shown),
            None => line.iter().for_each(|&b| shown.push(&[clean(b)])),
        }
        wrap(shown.as_bytes(), &mut |part, indent| {
            if (top..top + ROWS as u32).contains(&row) {
                let r = &mut text[(row - top) as usize];
                r.clear();
                r.push(&[b' '; INDENT][..indent]);
                r.push(part);
            }
            row += 1;
        });
    });
    v.rows = row;
}

/// A byte as shown: printable ASCII, a tab as a space, the rest as '.'.
fn clean(b: u8) -> u8 {
    match b {
        b'\t' => b' ',
        0x20..=0x7E => b,
        _ => b'.',
    }
}

/// Widest field of each CSV column over the whole file.
fn csv_widths(read: Read) -> [usize; CSV_COLS] {
    let mut w = [0; CSV_COLS];
    lines(read, &mut |line| {
        for (i, f) in line.split(|&b| b == b',').take(CSV_COLS).enumerate() {
            w[i] = w[i].max(f.trim_ascii().len().min(16));
        }
    });
    w
}

/// A CSV line lined up in columns: numbers to the right, text to the left.
fn csv_row(line: &[u8], w: &[usize; CSV_COLS], out: &mut Line<LINE>) {
    for (i, f) in line.split(|&b| b == b',').enumerate() {
        let f = f.trim_ascii();
        if i > 0 {
            out.push(b"  ");
        }
        let pad = w.get(i).map_or(0, |&w| w.saturating_sub(f.len()));
        let right = number(f).is_some();
        if right {
            out.push(&[b' '; 16][..pad.min(16)]);
        }
        f.iter().for_each(|&b| out.push(&[clean(b)]));
        if !right {
            out.push(&[b' '; 16][..pad.min(16)]);
        }
    }
    while out.len > 0 && out.data[out.len - 1] == b' ' {
        out.len -= 1;
    }
}

/// The rows of a line: `f` gets each part and how far in it goes. A row
/// breaks at the last gap of two spaces that fits, else at the last space.
fn wrap(line: &[u8], f: &mut dyn FnMut(&[u8], usize)) {
    let mut rest = line;
    let mut indent = 0;
    loop {
        let room = COLS - indent;
        if rest.len() <= room {
            f(rest, indent);
            return;
        }
        let head = &rest[..=room];
        let gap = head.windows(2).rposition(|p| p == b"  ").filter(|&at| at > 0);
        let at = gap.or_else(|| head.iter().rposition(|&b| b == b' ').filter(|&at| at > 0)).unwrap_or(room);
        f(rest[..at].trim_ascii_end(), indent);
        rest = rest[at..].trim_ascii_start();
        if rest.is_empty() {
            return;
        }
        indent = INDENT;
    }
}

/// Each line of the file (without its end), cut at `LINE` bytes.
fn lines(read: Read, f: &mut dyn FnMut(&[u8])) {
    let mut cur = Line::<LINE>::new();
    read(&mut |bytes| {
        for &b in bytes {
            match b {
                b'\n' => {
                    f(cur.as_bytes());
                    cur.clear();
                }
                b'\r' => {}
                _ => cur.push(&[b]),
            }
        }
        true
    });
    if cur.len > 0 {
        f(cur.as_bytes());
    }
}

/// A decimal number such as "-0.0123", "12" or "-6.75e-3"; None for
/// anything else.
pub fn number(s: &[u8]) -> Option<f32> {
    let s = s.trim_ascii();
    let (mantissa, exp) = match s.iter().position(|&b| b == b'e' || b == b'E') {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let (neg, m) = match mantissa.first() {
        Some(b'-') => (true, &mantissa[1..]),
        Some(b'+') => (false, &mantissa[1..]),
        _ => (false, mantissa),
    };
    let (mut v, mut scale, mut digits, mut point) = (0f64, 1f64, 0, false);
    for &b in m {
        match b {
            b'0'..=b'9' => {
                v = v * 10.0 + (b - b'0') as f64;
                if point {
                    scale *= 10.0;
                }
                digits += 1;
            }
            b'.' if !point => point = true,
            _ => return None,
        }
    }
    if digits == 0 {
        return None;
    }
    let mut v = (if neg { -v } else { v }) / scale;
    if let Some(e) = exp {
        let (eneg, e) = match e.first() {
            Some(b'-') => (true, &e[1..]),
            Some(b'+') => (false, &e[1..]),
            _ => (false, e),
        };
        if e.is_empty() || e.len() > 3 || !e.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let n = e.iter().fold(0i32, |n, d| n * 10 + (d - b'0') as i32);
        v *= libm::pow(10.0, if eneg { -n } else { n } as f64);
    }
    Some(v as f32)
}

/// Time, value and unit of a log row: "time_s,value,unit,mode".
fn row(line: &[u8]) -> Option<(f32, f32, &[u8])> {
    let mut f = line.split(|&b| b == b',');
    let t = number(f.next()?)?;
    let v = number(f.next()?)?;
    Some((t, v, f.next().unwrap_or(&[]).trim_ascii()))
}

/// A log's graph: one pass for the count, levels and unit, one for the
/// columns. None when no row has a value.
pub fn graph(read: Read) -> Option<Graph> {
    let mut g = Graph {
        lo: [255; GRAPH_W],
        hi: [0; GRAPH_W],
        cols: 0,
        points: 0,
        min: f32::MAX,
        max: f32::MIN,
        avg: 0.0,
        seconds: 0.0,
        unit: Line::new(),
        mixed: false,
    };
    let (mut sum, mut start) = (0f64, 0f32);
    // A heading "...,volts" (a saved waveform) gives the unit rows leave out.
    let mut volts = false;
    lines(read, &mut |line| {
        let Some((t, v, unit)) = row(line) else {
            volts |= g.points == 0 && line.trim_ascii_end().ends_with(b",volts");
            return;
        };
        let unit = if unit.is_empty() && volts { &b"V"[..] } else { unit };
        if g.points == 0 {
            g.unit.push(unit);
            start = t;
        } else if g.unit.as_bytes() != unit {
            g.mixed = true;
        }
        g.points += 1;
        g.min = g.min.min(v);
        g.max = g.max.max(v);
        g.seconds = t - start;
        sum += v as f64;
    });
    if g.points == 0 {
        return None;
    }
    g.avg = (sum / g.points as f64) as f32;
    g.cols = (g.points as usize).min(GRAPH_W);
    let span = g.max - g.min;
    let scale = |v: f32| if span > 0.0 { ((v - g.min) / span * 255.0 + 0.5) as u8 } else { 128 };
    let (points, cols) = (g.points as u64, g.cols as u64);
    let mut i = 0u64;
    lines(read, &mut |line| {
        let Some((_, v, _)) = row(line) else { return };
        let x = (i * cols / points).min(cols - 1) as usize;
        let y = scale(v);
        g.lo[x] = g.lo[x].min(y);
        g.hi[x] = g.hi[x].max(y);
        i += 1;
    });
    Some(g)
}

/// Size of the BMP header this firmware writes.
pub const BMP_HEADER: usize = 66;

/// A 16-bit 5-6-5 BMP header for a picture stored top row first.
pub fn bmp_header(w: u32, h: u32) -> [u8; BMP_HEADER] {
    let mut b = [0u8; BMP_HEADER];
    let put = |b: &mut [u8; BMP_HEADER], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    b[..2].copy_from_slice(b"BM");
    put(&mut b, 2, BMP_HEADER as u32 + w * h * 2);
    put(&mut b, 10, BMP_HEADER as u32);
    put(&mut b, 14, 40);
    put(&mut b, 18, w);
    // Negative height: rows from the top.
    put(&mut b, 22, (h as i32).wrapping_neg() as u32);
    b[26] = 1;
    b[28] = 16;
    // Bit fields: red, green and blue masks follow the header.
    put(&mut b, 30, 3);
    put(&mut b, 34, w * h * 2);
    put(&mut b, 54, 0xF800);
    put(&mut b, 58, 0x07E0);
    put(&mut b, 62, 0x001F);
    b
}

/// Whether `head` starts a `w`×`h` 5-6-5 BMP with its pixels right after
/// the header: Some(rows from the top).
pub fn bmp_check(head: &[u8], w: u32, h: u32) -> Option<bool> {
    let u32_at = |at: usize| head.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let u16_at = |at: usize| head.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let height = u32_at(22)? as i32;
    let ok = head.get(..2)? == b"BM"
        && u32_at(10)? == BMP_HEADER as u32
        && u32_at(18)? == w
        && height.unsigned_abs() == h
        && u16_at(28)? == 16
        && u32_at(30)? == 3
        && (u32_at(54)?, u32_at(58)?, u32_at(62)?) == (0xF800, 0x07E0, 0x001F);
    ok.then_some(height < 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `read` over a byte string in pieces of 7.
    fn source(data: &[u8]) -> impl FnMut(&mut dyn FnMut(&[u8]) -> bool) + '_ {
        move |f| {
            for piece in data.chunks(7) {
                if !f(piece) {
                    break;
                }
            }
        }
    }

    #[test]
    fn pages_text() {
        let mut data = std::vec::Vec::new();
        for i in 0..30 {
            data.extend_from_slice(std::format!("line {i}\r\n").as_bytes());
        }
        // A long line takes two rows, broken at a gap; a tab and a byte
        // outside ASCII show.
        data.extend_from_slice(b"0001  00:00:08  VOLTAGE DC        0.0028 V     min 0.0028 avg 0.0028 max 0.0028\r\n");
        data.extend_from_slice(b"\tend\xFF");
        let mut v = View::new(*b"SAVED   TXT", data.len() as u32);
        assert_eq!(v.kind, Kind::Text);
        page(&mut v, &mut source(&data));
        assert_eq!(v.rows, 33);
        assert_eq!(v.text[0].as_str(), "line 0");
        assert_eq!(v.text[17].as_str(), "line 17");
        v.top = v.last_top();
        page(&mut v, &mut source(&data));
        assert_eq!(v.top, 15);
        assert_eq!(v.text[15].as_str(), "0001  00:00:08  VOLTAGE DC        0.0028 V");
        assert_eq!(v.text[16].as_str(), "      min 0.0028 avg 0.0028 max 0.0028");
        assert_eq!(v.text[17].as_str(), " end.");
        // Without gaps a line breaks at a space, and with none at the row.
        let mut rows = std::vec::Vec::new();
        wrap(&[b'x'; COLS + 3], &mut |p, i| rows.push((p.len(), i)));
        assert_eq!(rows, [(COLS, 0), (3, INDENT)]);
    }

    #[test]
    fn lines_up_csv() {
        let data = b"time_s,value,unit,mode\r\n9.0,0.0028,V,DC\r\n10.1,-0.7655,mV,AC\r\n";
        let mut v = View::new(*b"LOG0001 CSV", data.len() as u32);
        v.graph_on = false;
        page(&mut v, &mut source(data));
        assert_eq!(v.rows, 3);
        assert_eq!(v.text[0].as_str(), "time_s  value    unit  mode");
        assert_eq!(v.text[1].as_str(), "   9.0   0.0028  V     DC");
        assert_eq!(v.text[2].as_str(), "  10.1  -0.7655  mV    AC");
    }

    #[test]
    fn graphs_logs() {
        let mut data = std::vec::Vec::from(&crate::record::CSV_HEADER.as_bytes()[..]);
        for i in 0..1000 {
            let v = if i < 500 { 1.0 } else { -2.5 };
            data.extend_from_slice(std::format!("{}.0,{v:.4},V,DC\n", i).as_bytes());
        }
        data.extend_from_slice(b"1000.0,7.0000,mV,DC\n");
        let g = graph(&mut source(&data)).unwrap();
        assert_eq!((g.points, g.cols), (1001, GRAPH_W));
        assert_eq!((g.min, g.max, g.seconds), (-2.5, 7.0, 1000.0));
        assert!((g.avg - (500.0 - 1250.0 + 7.0) / 1001.0).abs() < 1e-4);
        assert_eq!(g.unit.as_str(), "V");
        assert!(g.mixed);
        let one = ((1.0 + 2.5) / 9.5 * 255.0 + 0.5) as u8;
        assert_eq!((g.lo[0], g.hi[0]), (one, one));
        assert_eq!((g.lo[200], g.hi[200]), (0, 0));
        assert_eq!(g.hi[GRAPH_W - 1], 255);
        // A short log: a column per row; nothing to draw: none.
        let g = graph(&mut source(b"t,v\n0.0,2.0,A,DC\n1.0,2.0,A,DC\n")).unwrap();
        assert_eq!((g.cols, g.lo[1], g.mixed), (2, 128, false));
        assert!(graph(&mut source(b"time_s,value\n")).is_none());
        // A saved waveform: time from before the trigger, the unit in the
        // heading.
        let g = graph(&mut source(b"# dst210-rs waveform\r\ntime_s,volts\r\n-1.0000e-3,0.5\r\n1.5000e-3,1.5\r\n")).unwrap();
        assert_eq!((g.points, g.unit.as_str()), (2, "V"));
        assert!((g.seconds - 2.5e-3).abs() < 1e-6, "{}", g.seconds);
    }

    #[test]
    fn numbers() {
        assert_eq!(number(b" -0.0123"), Some(-0.0123));
        assert_eq!(number(b"12"), Some(12.0));
        assert_eq!(number(b"OL"), None);
        assert_eq!(number(b"-"), None);
        assert_eq!(number(b"1.2.3"), None);
        assert_eq!(number(b"-6.7500e-3"), Some(-0.00675));
        assert_eq!(number(b"2E+2"), Some(200.0));
        assert_eq!(number(b"1e"), None);
    }

    #[test]
    fn bmp_headers() {
        let h = bmp_header(320, 240);
        assert_eq!(bmp_check(&h, 320, 240), Some(true));
        assert_eq!(bmp_check(&h, 160, 240), None);
        assert_eq!(bmp_check(&h[..30], 320, 240), None);
        assert_eq!(kind(b"SCR0001 BMP"), Kind::Picture);
        assert_eq!(kind(b"LOG0001 CSV"), Kind::Log);
    }
}
