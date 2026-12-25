//! Device state: turns bytes, keys and knob positions into what is shown.

use crate::dmm::{Coupling, Mode, Packet, Parser, Reading, Value, POW10};
use crate::record::{self, Line, Snapshot};
use crate::stats::{Stats, HISTORY};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Mode,
    Hold,
    Live,
    Enter,
    Up,
    Left,
    Right,
    Down,
    Power,
}

/// What fills the screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Dmm,
    Scope,
    Generator,
    Menu,
    Settings,
    /// What the external flash holds; reached from the settings.
    Storage,
    /// The factory user disk shown to a computer, read only.
    Usb,
    /// Asks before a running log is stopped for the USB disk.
    UsbConfirm,
    /// Files in DST210RS: USB transfer, open, delete.
    Files,
    /// A file of DST210RS opened.
    Viewer,
}

/// Files listed on the files screen.
pub const FILES_SHOWN: usize = 48;

#[derive(Clone, Copy, Debug)]
pub struct FileList {
    /// The newest `FILES_SHOWN` files, oldest first.
    pub files: [crate::fat::FileInfo; FILES_SHOWN],
    /// Files in the folder, all of them.
    pub total: usize,
    /// Free space on the disk, bytes.
    pub free: u32,
}

impl FileList {
    pub const EMPTY: FileList =
        FileList { files: [crate::fat::FileInfo { name: [b' '; 11], size: 0 }; FILES_SHOWN], total: 0, free: 0 };

    pub fn shown(&self) -> usize {
        self.total.min(FILES_SHOWN)
    }

    /// File on row `row` of the screen (row 1 is the newest).
    pub fn at_row(&self, row: usize) -> Option<&crate::fat::FileInfo> {
        let n = self.shown();
        (1..=n).contains(&row).then(|| &self.files[n - row])
    }
}

impl Screen {
    /// Next instrument for the MODE key.
    fn next(self) -> Screen {
        match self {
            Screen::Dmm => Screen::Scope,
            Screen::Scope => Screen::Generator,
            _ => Screen::Dmm,
        }
    }
}

/// Main menu entries.
pub const MENU: [(&str, Screen); 5] = [
    ("Multimeter", Screen::Dmm),
    ("Oscilloscope", Screen::Scope),
    ("Signal generator", Screen::Generator),
    ("Files", Screen::Files),
    ("Settings", Screen::Settings),
];

/// Rows of the generator screen.
pub const GEN_ROWS: [&str; 9] =
    ["Wave", "Frequency", "Amplitude", "Offset", "Duty", "Sweep", "Sweep to", "Sweep time", "Preset"];
pub const GEN_WAVE: usize = 0;
pub const GEN_FREQ: usize = 1;
pub const GEN_AMP: usize = 2;
pub const GEN_OFFSET: usize = 3;
pub const GEN_DUTY: usize = 4;
pub const GEN_SWEEP: usize = 5;
pub const GEN_SWEEP_TO: usize = 6;
pub const GEN_SWEEP_TIME: usize = 7;
pub const GEN_PRESET: usize = 8;
const FREQ_DIGITS: &[u32] = &[100_000, 10_000, 1000, 100, 10, 1];
/// Digit weights for editing, per row: frequency in 0.1 Hz, offset in
/// 0.01 V, duty in 0.1 %.
pub const GEN_DIGITS: [&[u32]; 9] = [&[], FREQ_DIGITS, &[], &[100, 10, 1], &[100, 10, 1], &[], FREQ_DIGITS, &[], &[]];
/// Digits after the point, per row with digits.
pub const GEN_DECIMALS: [u8; 9] = [0, 1, 0, 2, 1, 0, 1, 0, 0];

/// The next value of the 1-2-5 series above (or below) `v`.
fn step_125(v: u32, up: bool) -> u32 {
    let mut s = 1u32;
    let series = core::iter::from_fn(|| {
        let out = s;
        let lead = s / 10u32.pow(s.ilog10());
        s = if lead == 2 { s / 2 * 5 } else { s * 2 };
        Some(out)
    });
    if up {
        series.take(40).find(|&x| x > v).unwrap_or(v)
    } else {
        series.take_while(|&x| x < v).last().unwrap_or(v)
    }
}

/// Log interval choices, ms; 0 is every reading.
pub const LOG_INTERVAL_MS: [u32; 8] = [0, 500, 1000, 5000, 10_000, 60_000, 600_000, 3_600_000];
pub const LOG_INTERVAL_NAMES: [&str; 8] = ["every reading", "0.5 s", "1 s", "5 s", "10 s", "1 min", "10 min", "1 h"];
/// The log buffer is written out when this full, or after `LOG_FLUSH_MS`.
const LOG_FLUSH_AT: usize = 3072;
const LOG_FLUSH_MS: u32 = 30_000;

/// Auto power-off choices, minutes; 0 is never.
pub const AUTO_OFF_MIN: [u32; 4] = [0, 15, 30, 60];
/// Buzzer PWM duty for each volume step; 0 is silent.
pub const VOLUME_DUTY: [u32; 6] = [0, 2, 5, 10, 20, 40];
/// Warning before the automatic power-off, ms.
const AUTO_OFF_WARN_MS: u32 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    /// Backlight, percent, 10..=100.
    pub brightness: u8,
    /// Index into `VOLUME_DUTY`.
    pub volume: u8,
    pub key_click: bool,
    /// Index into `AUTO_OFF_MIN`.
    pub auto_off: u8,
    pub fahrenheit: bool,
    /// Index into `LOG_INTERVAL_MS`.
    pub log_interval: u8,
    /// Generator output, kept over power off (the output itself starts off).
    pub gen: crate::gen::Gen,
    /// Light theme: dark text on white, for daylight.
    pub light: bool,
    /// Instrument at power on: an index into `START_NAMES` (0: the last one).
    pub start: u8,
    /// The instrument in use at the last power off: 0 multimeter, 1 scope,
    /// 2 generator.
    pub last: u8,
    /// The scope as it was left, kept over power off.
    pub scope: crate::scope::Scope,
}

/// Rows of the settings screen.
pub const SETTING_ROWS: [&str; 11] = [
    "Brightness",
    "Volume",
    "Key sound",
    "Auto power off",
    "Temperature",
    "Log interval",
    "Theme",
    "Power on in",
    "Storage info",
    "Factory reset",
    "Firmware",
];
/// Settings row that opens the storage screen.
pub const STORAGE_ROW: usize = 8;
/// Settings row that puts every setting back as it came (asks first).
pub const RESET_ROW: usize = 9;
/// Choices of `Settings::start`.
pub const START_NAMES: [&str; 4] = ["last used", "multimeter", "scope", "generator"];
/// The instruments by `Settings::last`.
const INSTRUMENTS: [Screen; 3] = [Screen::Dmm, Screen::Scope, Screen::Generator];

impl Settings {
    pub const DEFAULT: Settings = Settings {
        brightness: 80,
        volume: 4,
        key_click: true,
        auto_off: 2,
        fahrenheit: false,
        log_interval: 2,
        gen: crate::gen::Gen::DEFAULT,
        light: false,
        start: 0,
        last: 0,
        scope: crate::scope::Scope::DEFAULT,
    };

    /// The instrument to start in.
    pub fn start_screen(&self) -> Screen {
        match self.start {
            0 => INSTRUMENTS[(self.last as usize).min(2)],
            n => INSTRUMENTS[(n as usize - 1).min(2)],
        }
    }

    /// Steps the value in `row` by `delta`; true if it changed.
    fn step(&mut self, row: usize, delta: i8) -> bool {
        let before = *self;
        let bump = |v: u8, lo: u8, hi: u8, by: u8| {
            if delta < 0 { v.saturating_sub(by).max(lo) } else { (v + by).min(hi) }
        };
        match row {
            0 => self.brightness = bump(self.brightness, 10, 100, 10),
            1 => self.volume = bump(self.volume, 0, VOLUME_DUTY.len() as u8 - 1, 1),
            2 => self.key_click = !self.key_click,
            3 => self.auto_off = bump(self.auto_off, 0, AUTO_OFF_MIN.len() as u8 - 1, 1),
            4 => self.fahrenheit = !self.fahrenheit,
            5 => self.log_interval = bump(self.log_interval, 0, LOG_INTERVAL_MS.len() as u8 - 1, 1),
            6 => self.light = !self.light,
            7 => self.start = bump(self.start, 0, START_NAMES.len() as u8 - 1, 1),
            _ => {}
        }
        *self != before
    }

    pub fn buzzer_duty(&self) -> u32 {
        VOLUME_DUTY[self.volume as usize]
    }

    /// Stored form: magic, format, fields, checksum.
    pub fn encode(&self) -> [u8; SETTINGS_RECORD] {
        let mut r = [0u8; SETTINGS_RECORD];
        r[..3].copy_from_slice(&RECORD_MAGIC);
        r[3] = self.brightness;
        r[4] = self.volume;
        r[5] = self.key_click as u8;
        r[6] = self.auto_off;
        r[7] = self.fahrenheit as u8;
        r[8] = self.log_interval;
        r[9..15].copy_from_slice(&self.gen.pack());
        r[15] = self.light as u8;
        r[16] = self.start;
        r[17] = self.last;
        r[18..25].copy_from_slice(&self.scope.pack());
        r[SETTINGS_RECORD - 1] = checksum(&r[..SETTINGS_RECORD - 1]);
        r
    }

    /// Length of the record starting with `head`: formats 1 to 3 took 16
    /// bytes, 4 on 32.
    fn record_len(head: &[u8]) -> usize {
        if head.len() >= 3 && head[..2] == RECORD_MAGIC[..2] && head[2] >= 4 {
            SETTINGS_RECORD
        } else {
            OLD_RECORD
        }
    }

    pub fn decode(r: &[u8]) -> Option<Settings> {
        if r.len() < 3
            || r[..2] != RECORD_MAGIC[..2]
            || !(1..=RECORD_MAGIC[2]).contains(&r[2])
            || r.len() != Settings::record_len(r)
            || r[r.len() - 1] != checksum(&r[..r.len() - 1])
        {
            return None;
        }
        // Format 1 had no log settings; format 2 kept a CSV layout choice in
        // byte 9, where format 3 starts the generator.
        let log_interval = if r[2] >= 2 { r[8] } else { 2 };
        let gen = if r[2] >= 3 { crate::gen::Gen::unpack(&r[9..15])? } else { crate::gen::Gen::DEFAULT };
        // Format 4 added the theme, the start and the scope.
        let new = r[2] >= 4;
        let scope = if new { crate::scope::Scope::unpack(&r[18..25])? } else { crate::scope::Scope::DEFAULT };
        let s = Settings {
            brightness: r[3],
            volume: r[4],
            key_click: r[5] == 1,
            auto_off: r[6],
            fahrenheit: r[7] == 1,
            log_interval,
            gen,
            light: new && r[15] == 1,
            start: if new { r[16] } else { 0 },
            last: if new { r[17] } else { 0 },
            scope,
        };
        let valid = (10..=100).contains(&s.brightness)
            && s.brightness % 10 == 0
            && (s.volume as usize) < VOLUME_DUTY.len()
            && (s.auto_off as usize) < AUTO_OFF_MIN.len()
            && (s.log_interval as usize) < LOG_INTERVAL_MS.len()
            && r[5] <= 1
            && r[7] <= 1
            && (!new || (r[15] <= 1 && (s.start as usize) < START_NAMES.len() && s.last < 3));
        valid.then_some(s)
    }

    /// Newest valid record in a page of appended records, and where the next
    /// one goes (the page length when it is full).
    pub fn latest(page: &[u8]) -> (Option<Settings>, usize) {
        // Records of either length one after another; the first blank
        // 16 bytes end them.
        let mut found = None;
        let mut at = 0;
        while at + OLD_RECORD <= page.len() {
            let head = &page[at..at + OLD_RECORD];
            if head.iter().all(|&b| b == 0xFF) {
                return (found, at);
            }
            let len = Settings::record_len(head);
            if let Some(r) = page.get(at..at + len) {
                found = Settings::decode(r).or(found);
            }
            at += len;
        }
        (found, page.len())
    }
}

/// Checks of the converter clock phase at 48 MSa/s (`scope::glitches`,
/// `scope::skews`), summed over captures.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ScopeTest {
    pub glitches: u32,
    pub skews: [(f32, f32); 4],
    pub captures: u32,
}

impl ScopeTest {
    pub const NEW: ScopeTest = ScopeTest { glitches: 0, skews: [(0.0, 0.0); 4], captures: 0 };

    /// Skew of each ring, hundredths of a sample.
    pub fn skew(&self) -> [i32; 4] {
        self.skews.map(|(rs, ss)| if ss > 0.0 { libm::roundf(rs / ss * 100.0) as i32 } else { 0 })
    }
}

/// File work the main loop does for the app.
#[derive(Clone, Copy, Debug)]
pub enum Job {
    /// Append a line to SAVED.TXT; reports the line number.
    Save(Snapshot),
    /// Create the next LOGnnnn.CSV with its header; reports nnnn.
    StartLog,
    /// Append the buffered rows.
    Flush,
    /// Append the buffered rows and close the log.
    StopLog,
    /// Repair the FAT of disk 2.
    Repair,
    /// Delete one file of DST210RS.
    Delete([u8; 11]),
    /// Delete every file of DST210RS; reports how many.
    DeleteAll,
    /// Write the factory settings page (with the scope calibration) to
    /// STOCKCAL.TXT.
    SaveCal,
    /// The screen as SCRnnnn.BMP; reports nnnn.
    Screenshot,
    /// The held capture as WAVnnnn.CSV; reports nnnn.
    SaveWave(crate::scope::Held),
    /// Read the file of `opened`: its first page, graph or picture header.
    Open,
    /// Read the page of `opened` from its `top` row.
    Page,
}

/// Where a flash sector write stopped.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Stage {
    #[default]
    None,
    /// Outside the writable range: refused before touching the chip.
    Address,
    /// Write enable not reported before the erase: nothing changed.
    EraseEnable,
    EraseTimeout,
    /// Read back after the erase was not all FF.
    NotErased,
    ProgramEnable,
    ProgramTimeout,
    /// Read back after programming differs.
    Verify,
}

/// What the flash writes did, for the storage screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct WriteDiag {
    pub writes: u32,
    pub failed: u32,
    /// Of the last failure.
    pub stage: Stage,
    pub addr: u32,
    pub page: u8,
    pub got: u8,
    pub want: u8,
    /// Status register after the last write enable.
    pub status: u8,
    /// Last erase time, ms.
    pub erase_ms: u16,
}

impl WriteDiag {
    pub const NEW: WriteDiag =
        WriteDiag { writes: 0, failed: 0, stage: Stage::None, addr: 0, page: 0, got: 0, want: 0, status: 0, erase_ms: 0 };
}

pub struct Log {
    pub number: u32,
    pub started: u32,
    next: u32,
    last_flush: u32,
    pub rows: u32,
    /// Rows lost because the buffer was full.
    pub dropped: u32,
    pub buf: Line<4096>,
}

/// Bytes per stored settings record.
pub const SETTINGS_RECORD: usize = 32;
/// Records of formats 1 to 3, still read.
const OLD_RECORD: usize = 16;
const RECORD_MAGIC: [u8; 3] = *b"DS\x04";

fn checksum(b: &[u8]) -> u8 {
    // CRC-8, polynomial 0x07.
    b.iter().fold(0u8, |mut c, &x| {
        c ^= x;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { c << 1 ^ 0x07 } else { c << 1 };
        }
        c
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// Large digits, bar, statistics and a short graph.
    Digits,
    /// Graph of the whole history over the screen.
    Graph,
}

/// Continuity buzzer threshold, ohms.
const BEEP_BELOW: f32 = 50.0;
const DATA_TIMEOUT_MS: u32 = 1500;
const RESEND_MS: u32 = 400;
const NOTICE_MS: u32 = 2000;

pub struct App {
    parser: Parser,
    knob: Option<Mode>,
    live: bool,
    ac: bool,
    acked: Option<u8>,
    sent_at: Option<u32>,
    last_frame: Option<u32>,
    pub reading: Option<Reading>,
    pub hold: bool,
    /// Reference for relative readings, base units.
    pub rel: Option<f32>,
    pub stats: Stats,
    window: (u32, u16),
    /// Frames per second from the multimeter chip, times ten.
    pub rate_x10: u16,
    pub battery: u8,
    pub charging: bool,
    pub last_key: Option<(Key, bool)>,
    /// Generator output on.
    pub gen_on: bool,
    /// The generator output must be set up again.
    pub gen_changed: bool,
    /// Row on the generator screen, `GEN_ROWS`.
    pub gen_row: u8,
    /// Digit being edited on the frequency or duty row, from the left.
    pub gen_digit: Option<u8>,
    /// Preset shown on the preset row.
    pub gen_preset: u8,
    /// The output measured on PA4 while it runs.
    pub gen_measured: Option<crate::gen::Measured>,
    /// Frequency sweep; not kept over power off.
    pub gen_sweep: crate::gen::Sweep,
    /// Where a running sweep is, 0.1 Hz.
    pub gen_sweep_now: Option<u32>,
    pub scope: crate::scope::Scope,
    pub scope_focus: crate::scope::Focus,
    /// Capturing; a stopped scope keeps its trace.
    pub scope_run: bool,
    /// The front end or capture must be set up again.
    pub scope_changed: bool,
    pub scope_trace: Option<crate::scope::Trace>,
    /// The spectrum instead of the trace (long MODE), and the last one.
    pub scope_fft: bool,
    /// Factory reset chosen once: ENTER again does it.
    pub reset_ask: bool,
    pub scope_spectrum: Option<crate::scope::Spectrum>,
    pub scope_cursors: crate::scope::Cursors,
    /// The focus name shown big after ENTER: since when (None until the
    /// next tick).
    pub scope_banner: Option<Option<u32>>,
    /// Save the capture as WAVnnnn.CSV once it is held.
    pub scope_save: bool,
    /// Normal or Single with no trigger in the last capture: its levels.
    pub scope_waiting: Option<crate::scope::Meas>,
    /// The file open on the viewer screen.
    pub opened: Option<crate::view::View>,
    /// The factory calibration was found (from the main loop).
    pub scope_cal: bool,
    pub view: View,
    pub screen: Screen,
    /// Last instrument shown, where the menu returns to.
    pub instrument: Screen,
    pub menu_row: u8,
    pub settings_row: u8,
    pub settings: Settings,
    touched: bool,
    last_activity: u32,
    off_warned: bool,
    /// Set when the device should switch itself off.
    pub power_off_due: bool,
    /// Asks the main loop to read the external flash into `storage`.
    pub storage_request: bool,
    pub storage: Option<crate::storage::Info>,
    /// FAT state of disk 2, read with `storage`.
    pub disk2: Option<crate::fat::Health>,
    pub write_diag: WriteDiag,
    /// Asks the main loop to read the file list into `files`.
    pub files_request: bool,
    pub files: Option<Result<FileList, crate::fat::Error>>,
    /// Row on the files screen: 0 USB transfer, then files, then delete all.
    pub files_row: u16,
    /// The files screen asks to confirm a delete.
    pub delete_ask: bool,
    /// Whether settings survive power off on this unit.
    pub can_save: bool,
    /// USB disk: configured by a host, blocks read, writes refused.
    pub usb: (bool, u32, u32),
    /// USB diagnostics: device state, DADDR, FNR, CNTR, ISTR, EP0R, ACC STS, ACC CTRL2, slowest loop in us.
    pub usb_diag: [u32; 9],
    /// File work for the main loop; it reports back through `job_done`.
    pub job: Option<Job>,
    save_wanted: bool,
    log_toggle: bool,
    usb_after_stop: bool,
    pub log: Option<Log>,
    /// Graph cursor, screen column 0..HISTORY.
    pub cursor: Option<u16>,
    /// Short message over the footer, with the time it was first shown.
    pub notice: Option<(Line<40>, Option<u32>)>,
    pub dirty: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub const fn new() -> Self {
        App {
            parser: Parser::new(),
            knob: None,
            live: false,
            ac: false,
            acked: None,
            sent_at: None,
            last_frame: None,
            reading: None,
            hold: false,
            rel: None,
            stats: Stats::new(),
            window: (0, 0),
            rate_x10: 0,
            battery: 0,
            charging: false,
            last_key: None,
            gen_on: false,
            gen_changed: true,
            gen_row: 0,
            gen_digit: None,
            gen_preset: 0,
            gen_measured: None,
            gen_sweep: crate::gen::Sweep::DEFAULT,
            gen_sweep_now: None,
            scope: crate::scope::Scope::DEFAULT,
            scope_focus: crate::scope::Focus::Scale,
            scope_run: true,
            scope_changed: true,
            scope_trace: None,
            scope_fft: false,
            reset_ask: false,
            scope_spectrum: None,
            scope_waiting: None,
            scope_cursors: crate::scope::Cursors::DEFAULT,
            scope_save: false,
            scope_banner: None,
            opened: None,
            scope_cal: false,
            view: View::Digits,
            screen: Screen::Dmm,
            instrument: Screen::Dmm,
            menu_row: 0,
            settings_row: 0,
            settings: Settings::DEFAULT,
            touched: false,
            last_activity: 0,
            off_warned: false,
            power_off_due: false,
            storage_request: false,
            storage: None,
            disk2: None,
            write_diag: WriteDiag::NEW,
            files_request: false,
            files: None,
            files_row: 0,
            delete_ask: false,
            can_save: false,
            usb: (false, 0, 0),
            usb_diag: [0; 9],
            job: None,
            save_wanted: false,
            log_toggle: false,
            usb_after_stop: false,
            log: None,
            cursor: None,
            notice: None,
            dirty: true,
        }
    }

    /// Mode requested by the user.
    pub fn mode(&self) -> Option<Mode> {
        if self.live { Some(Mode::Live) } else { self.knob }
    }

    fn mode_changed(&mut self) {
        self.reading = None;
        self.acked = None;
        self.sent_at = None;
        self.hold = false;
        self.clear_series();
    }

    fn clear_series(&mut self) {
        self.rel = None;
        self.stats.reset();
        self.dirty = true;
    }

    /// Knob position 1..=10; 0 (between positions) is ignored.
    pub fn on_knob(&mut self, pos: u8) {
        let mode = Mode::from_knob(pos);
        if mode.is_some() && mode != self.knob {
            self.touched = self.knob.is_some();
            self.knob = mode;
            self.live = false;
            self.ac = false;
            self.mode_changed();
        }
    }

    pub fn on_key(&mut self, key: Key, long: bool) {
        self.last_key = Some((key, long));
        self.dirty = true;
        self.touched = true;
        match (key, long) {
            (Key::Mode, false) => {
                self.instrument = self.instrument.next();
                self.screen = self.instrument;
                return;
            }
            (Key::Power, false) if self.screen == Screen::Generator && self.gen_digit.is_some() => {
                self.gen_digit = None;
                return;
            }
            // The screen as a picture, from anywhere.
            (Key::Live, true) if self.job.is_none() => {
                self.job = Some(Job::Screenshot);
                return;
            }
            (Key::Power, false) if self.screen == Screen::Files && self.delete_ask => {
                self.delete_ask = false;
                return;
            }
            (Key::Power, false) => {
                if matches!(self.screen, Screen::Usb | Screen::UsbConfirm) {
                    self.open_files();
                    return;
                }
                self.screen = match self.screen {
                    Screen::Menu => self.instrument,
                    Screen::Settings => Screen::Menu,
                    Screen::Storage => Screen::Settings,
                    Screen::Files => Screen::Menu,
                    Screen::Viewer => {
                        self.opened = None;
                        Screen::Files
                    }
                    _ => {
                        self.menu_row = MENU.iter().position(|m| m.1 == self.instrument).unwrap_or(0) as u8;
                        Screen::Menu
                    }
                };
                return;
            }
            _ => {}
        }
        match self.screen {
            Screen::Dmm => self.dmm_key(key, long),
            Screen::Menu => self.menu_key(key),
            Screen::Settings => self.settings_key(key),
            Screen::UsbConfirm if key == Key::Enter && !long => {
                self.usb_after_stop = true;
                self.log_toggle = self.log.is_some();
                if self.log.is_none() {
                    self.screen = Screen::Usb;
                }
            }
            Screen::Storage if key == Key::Enter && !long => {
                if self.repairable() && self.job.is_none() && self.log.is_none() {
                    self.job = Some(Job::Repair);
                }
            }
            Screen::Files => self.files_key(key, long),
            Screen::Viewer => self.viewer_key(key, long),
            Screen::Generator => self.gen_key(key, long),
            Screen::Scope => self.scope_key(key, long),
            Screen::Storage | Screen::Usb | Screen::UsbConfirm => {}
        }
    }

    fn scope_key(&mut self, key: Key, long: bool) {
        use crate::scope::{Edge, Focus, Scope, TrigMode, DIV, LEVEL_MAX, POS_MAX, TIMEBASES, VRANGES};
        let s = &mut self.scope;
        let before = (*s, self.scope_run);
        let step = |v: i16, by: i16| (v + by).clamp(-POS_MAX, POS_MAX);
        let level = |v: i16, by: i16| (v + by).clamp(-LEVEL_MAX, LEVEL_MAX);
        match (key, long, self.scope_focus) {
            (Key::Hold, false, _) => self.scope_run = !self.scope_run,
            // Held: stop and keep the capture as WAVnnnn.CSV (the main loop
            // saves it once the capture under way is in).
            (Key::Hold, true, _) => {
                self.scope_save = true;
                self.scope_run = false;
            }
            (Key::Live, false, _) => s.dc = !s.dc,
            // The spectrum, worked out again from the capture in hand.
            (Key::Mode, true, _) => {
                self.scope_fft = !self.scope_fft;
                self.scope_spectrum = None;
                self.scope_changed = true;
            }
            (Key::Enter, true, _) => s.x10 = !s.x10,
            (Key::Enter, false, f) => {
                self.scope_focus = f.next();
                self.scope_banner = Some(None);
            }
            // Up makes the trace bigger; right shows more time.
            (Key::Up, false, Focus::Scale) => s.range = s.range.saturating_sub(1),
            (Key::Down, false, Focus::Scale) => s.range = (s.range + 1).min(VRANGES.len() as u8 - 1),
            (Key::Left, _, Focus::Scale) => s.tb = s.tb.saturating_sub(1),
            (Key::Right, _, Focus::Scale) => s.tb = (s.tb + 1).min(TIMEBASES.len() as u8 - 1),
            // Held keys repeat every 50 ms.
            (Key::Up, _, Focus::Position) => s.pos = step(s.pos, if long { 3 } else { 1 }),
            (Key::Down, _, Focus::Position) => s.pos = step(s.pos, if long { -3 } else { -1 }),
            // Time shift: right shows later; held keys a division at a time.
            (Key::Right | Key::Left, _, Focus::Position) => {
                let by = if long { DIV as i16 } else { 5 } * if key == Key::Right { 1 } else { -1 };
                s.hpos = (s.hpos + by).clamp(-Scope::HPOS_MAX, Scope::HPOS_MAX);
            }
            // Cursors: held keys move faster.
            (Key::Left | Key::Right | Key::Up | Key::Down, _, Focus::CursorA | Focus::CursorB) => {
                let k = &mut self.scope_cursors;
                let i = (self.scope_focus == Focus::CursorB) as usize;
                let (lo, hi) = crate::scope::Cursors::CODES;
                match key {
                    Key::Left => k.x[i] = (k.x[i] - if long { 4 } else { 1 }).max(0),
                    Key::Right => k.x[i] = (k.x[i] + if long { 4 } else { 1 }).min(crate::scope::WIDTH as i16 - 1),
                    Key::Up => k.code[i] = (k.code[i] + if long { 3 } else { 1 }).min(hi),
                    _ => k.code[i] = (k.code[i] - if long { 3 } else { 1 }).max(lo),
                }
            }
            (Key::Up, _, Focus::Trigger) => s.level = level(s.level, 2),
            (Key::Down, _, Focus::Trigger) => s.level = level(s.level, -2),
            (Key::Left, false, Focus::Trigger) => {
                s.edge = if s.edge == Edge::Rising { Edge::Falling } else { Edge::Rising }
            }
            (Key::Right, false, Focus::Trigger) => {
                // Leaving Auto keeps the level it found, so Normal triggers
                // where Auto did.
                let found = self.scope_trace.as_ref().and_then(|t| t.auto_level);
                if let (TrigMode::Auto, Some(l)) = (s.mode, found) {
                    s.level = (libm::roundf(l) as i16).clamp(-LEVEL_MAX, LEVEL_MAX);
                }
                s.mode = match s.mode {
                    TrigMode::Auto => TrigMode::Normal,
                    TrigMode::Normal => TrigMode::Single,
                    TrigMode::Single => TrigMode::Auto,
                };
                self.scope_run = true;
            }
            _ => {}
        }
        if (*s, self.scope_run) != before {
            self.scope_changed = true;
        }
        // A kept picture no longer fits another scale or coupling.
        let b = before.0;
        if (s.tb, s.range, s.dc, s.x10) != (b.tb, b.range, b.dc, b.x10) {
            self.scope_trace = None;
            self.scope_spectrum = None;
            self.scope_waiting = None;
            self.dirty = true;
        }
    }

    /// The chart recorder's screen from the main loop.
    pub fn scope_rolled(&mut self, t: crate::scope::Trace) {
        self.scope_trace = Some(t);
        self.scope_waiting = None;
        self.dirty = true;
    }

    /// The spectrum of the last capture, from the main loop.
    pub fn scope_spectrum_done(&mut self, sp: crate::scope::Spectrum) {
        self.scope_spectrum = Some(sp);
        self.dirty = true;
    }

    /// What power off keeps: the scope as it is and the instrument in use.
    pub fn before_off(&mut self) {
        self.settings.scope = crate::scope::Scope { hpos: 0, ..self.scope };
        self.settings.last = INSTRUMENTS.iter().position(|&i| i == self.instrument).unwrap_or(0) as u8;
    }

    /// Settings just loaded: the scope as kept, the instrument chosen.
    pub fn after_load(&mut self) {
        self.scope = self.settings.scope;
        self.instrument = self.settings.start_screen();
        self.screen = self.instrument;
    }

    /// A new capture from the main loop.
    pub fn scope_captured(&mut self, t: Result<crate::scope::Trace, crate::scope::Meas>) {
        match t {
            Ok(t) => {
                if t.triggered && self.scope.mode == crate::scope::TrigMode::Single {
                    self.scope_run = false;
                }
                self.scope_trace = Some(t);
                self.scope_waiting = None;
            }
            Err(m) => self.scope_waiting = Some(m),
        }
        self.dirty = true;
    }

    fn menu_key(&mut self, key: Key) {
        let n = MENU.len() as u8;
        match key {
            Key::Up | Key::Left => self.menu_row = (self.menu_row + n - 1) % n,
            Key::Down | Key::Right => self.menu_row = (self.menu_row + 1) % n,
            Key::Enter => {
                let to = MENU[self.menu_row as usize].1;
                if to == Screen::Files {
                    self.open_files();
                    return;
                }
                if to == Screen::Settings {
                    self.settings_row = 0;
                }
                if matches!(to, Screen::Dmm | Screen::Scope | Screen::Generator) {
                    self.instrument = to;
                }
                self.screen = to;
            }
            _ => {}
        }
    }

    fn gen_key(&mut self, key: Key, long: bool) {
        use crate::gen::{Sweep, SweepMode, MAX_DHZ, MAX_DV, MIN_DHZ, PRESETS, WAVES};
        let g = &mut self.settings.gen;
        let sw = &mut self.gen_sweep;
        let before = (*g, self.gen_on, *sw);
        let row = self.gen_row as usize;
        let has_duty = g.wave.duty_name().is_some();
        let has_offset = g.wave != crate::gen::Wave::Dc;
        let freq = |v: u32, by: i32| (v as i32 + by).clamp(MIN_DHZ as i32, MAX_DHZ as i32) as u32;
        match (key, self.gen_digit) {
            (Key::Hold, _) if !long => self.gen_on = !self.gen_on,
            // Digit editing: left/right pick the digit, up/down change it.
            (Key::Left, Some(d)) if !long => self.gen_digit = Some(d.saturating_sub(1)),
            (Key::Right, Some(d)) if !long => self.gen_digit = Some((d + 1).min(GEN_DIGITS[row].len() as u8 - 1)),
            (Key::Up | Key::Down, Some(d)) => {
                let w = GEN_DIGITS[row][d as usize] as i32;
                let by = if key == Key::Up { w } else { -w };
                match row {
                    GEN_FREQ => g.dhz = freq(g.dhz, by),
                    GEN_SWEEP_TO => sw.to_dhz = freq(sw.to_dhz, by),
                    GEN_OFFSET => g.offset = (g.offset as i32 + by).clamp(0, 300) as u16,
                    _ => g.duty = (g.duty as i32 + by).clamp(1, 999) as u16,
                }
            }
            (Key::Enter, Some(_)) if !long => self.gen_digit = None,
            (_, Some(_)) => {}
            (Key::Up, None) => self.gen_row = (self.gen_row + GEN_ROWS.len() as u8 - 1) % GEN_ROWS.len() as u8,
            (Key::Down, None) => self.gen_row = (self.gen_row + 1) % GEN_ROWS.len() as u8,
            (Key::Enter, None)
                if !long
                    && (row == GEN_FREQ
                        || row == GEN_SWEEP_TO
                        || row == GEN_DUTY && has_duty
                        || row == GEN_OFFSET && has_offset) =>
            {
                // Starts on 1 Hz, 1 % or 0.1 V.
                self.gen_digit = Some(GEN_DIGITS[row].len() as u8 - 2);
            }
            (Key::Enter, None) if !long && row == GEN_PRESET => {
                *g = PRESETS[self.gen_preset as usize].1;
                sw.mode = SweepMode::Off;
            }
            (Key::Left | Key::Right, None) => {
                let up = key == Key::Right;
                match row {
                    GEN_WAVE => {
                        let i = g.wave.index() as usize + if up { 1 } else { WAVES.len() - 1 };
                        g.wave = WAVES[i % WAVES.len()];
                    }
                    GEN_FREQ => g.dhz = step_125(g.dhz, up).clamp(MIN_DHZ, MAX_DHZ),
                    GEN_AMP => g.dv = if up { (g.dv + 1).min(MAX_DV) } else { g.dv.saturating_sub(1).max(1) },
                    GEN_OFFSET if has_offset => g.offset = (g.offset as i32 + if up { 10 } else { -10 }).clamp(0, 300) as u16,
                    GEN_DUTY if has_duty => g.duty = (g.duty as i32 + if up { 10 } else { -10 }).clamp(1, 999) as u16,
                    GEN_SWEEP => {
                        let modes = [SweepMode::Off, SweepMode::Linear, SweepMode::Log];
                        let i = modes.iter().position(|&m| m == sw.mode).unwrap_or(0) + if up { 1 } else { 2 };
                        sw.mode = modes[i % 3];
                    }
                    GEN_SWEEP_TO => sw.to_dhz = step_125(sw.to_dhz, up).clamp(MIN_DHZ, MAX_DHZ),
                    GEN_SWEEP_TIME => sw.ds = step_125(sw.ds as u32, up).clamp(1, Sweep::MAX_DS as u32) as u16,
                    GEN_PRESET => {
                        let n = PRESETS.len() as u8;
                        self.gen_preset = (self.gen_preset + if up { 1 } else { n - 1 }) % n;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        g.fit();
        if (*g, self.gen_on, *sw) != before {
            self.gen_changed = true;
        }
    }

    fn open_files(&mut self) {
        self.screen = Screen::Files;
        self.files = None;
        self.files_request = true;
        self.files_row = 0;
        self.delete_ask = false;
    }

    /// A new file list from the main loop; the cursor stays on the list.
    pub fn files_loaded(&mut self, list: Result<FileList, crate::fat::Error>) {
        self.files = Some(list);
        self.files_row = self.files_row.min(self.files_rows() - 1);
        self.dirty = true;
    }

    /// Rows of the files screen: USB transfer, the files, delete all.
    pub fn files_rows(&self) -> u16 {
        match &self.files {
            Some(Ok(l)) if l.total > 0 => l.shown() as u16 + 2,
            _ => 1,
        }
    }

    fn files_key(&mut self, key: Key, long: bool) {
        let n = self.files_rows();
        let row = self.files_row as usize;
        if key != Key::Enter {
            self.delete_ask = false;
        }
        match key {
            Key::Up | Key::Left => self.files_row = (self.files_row + n - 1) % n,
            Key::Down | Key::Right => self.files_row = (self.files_row + 1) % n,
            Key::Enter if row == 0 => {
                if !long {
                    self.screen = if self.log.is_some() { Screen::UsbConfirm } else { Screen::Usb };
                }
            }
            Key::Enter if self.job.is_some() => {}
            Key::Enter => {
                let Some(Ok(list)) = &self.files else { return };
                let target = list.at_row(row).map(|f| (f.name, f.size));
                let recording = self.log.as_ref().map(|l| crate::record::log_name(l.number));
                if self.delete_ask && !long {
                    self.delete_ask = false;
                    self.job = Some(target.map_or(Job::DeleteAll, |(name, _)| Job::Delete(name)));
                } else if let (Some((name, size)), false) = (target, long) {
                    // ENTER opens a file; held it deletes.
                    self.opened = Some(crate::view::View::new(name, size));
                    self.job = Some(Job::Open);
                } else if self.log.is_some() && (target.is_none() || target.map(|t| t.0) == recording) {
                    self.notice = Some((Line::from("STOP THE RECORDING FIRST"), None));
                } else {
                    self.delete_ask = true;
                    self.notice = None;
                }
            }
            _ => {}
        }
    }

    fn viewer_key(&mut self, key: Key, long: bool) {
        use crate::view::{Kind, ROWS};
        let Some(v) = &mut self.opened else { return };
        if self.job.is_some() {
            return;
        }
        let text = v.kind == Kind::Text || (v.kind == Kind::Log && !v.graph_on);
        let top = v.top;
        match key {
            Key::Enter if v.kind == Kind::Log && !long => {
                v.graph_on = !v.graph_on;
                if !v.graph_on && v.rows == 0 {
                    self.job = Some(Job::Page);
                }
            }
            Key::Enter if v.kind == Kind::Picture => {
                self.opened = None;
                self.screen = Screen::Files;
                return;
            }
            Key::Up if text => v.top = v.top.saturating_sub(1),
            Key::Down if text => v.top = (v.top + 1).min(v.last_top()),
            Key::Left if text => v.top = v.top.saturating_sub(ROWS as u32 - 1),
            Key::Right if text => v.top = (v.top + ROWS as u32 - 1).min(v.last_top()),
            _ => {}
        }
        if v.top != top {
            self.job = Some(Job::Page);
        }
    }

    fn settings_key(&mut self, key: Key) {
        let n = SETTING_ROWS.len() as u8;
        let row = self.settings_row as usize;
        let asked = core::mem::take(&mut self.reset_ask);
        let changed = match key {
            Key::Enter if row == RESET_ROW && asked => {
                // Everything back as it came; the instrument in use stays.
                self.settings = Settings::DEFAULT;
                self.scope = crate::scope::Scope::DEFAULT;
                self.scope_changed = true;
                self.gen_changed = true;
                self.reading = None;
                self.clear_series();
                self.notify("SETTINGS RESET");
                true
            }
            Key::Enter if row == RESET_ROW => {
                self.reset_ask = true;
                false
            }
            Key::Up => {
                self.settings_row = (self.settings_row + n - 1) % n;
                false
            }
            Key::Down => {
                self.settings_row = (self.settings_row + 1) % n;
                false
            }
            Key::Enter if row == STORAGE_ROW => {
                self.screen = Screen::Storage;
                self.storage = None;
                self.storage_request = true;
                false
            }
            Key::Left => self.settings.step(row, -1),
            Key::Right | Key::Enter => self.settings.step(row, 1),
            _ => false,
        };
        if changed {
            self.off_warned = false;
            if row == 4 {
                // Readings and statistics are kept in one scale.
                self.reading = None;
                self.clear_series();
            }
        }
    }

    fn dmm_key(&mut self, key: Key, long: bool) {
        match (key, long) {
            (Key::Hold, false) => self.hold = !self.hold,
            (Key::Hold, true) => self.save_wanted = true,
            (Key::Live, false) => {
                self.live = !self.live;
                self.mode_changed();
            }
            (Key::Enter, false) if self.mode().is_some_and(Mode::has_ac) => {
                self.ac = !self.ac;
                self.mode_changed();
            }
            // Relative reading; in continuity this zeroes the test leads.
            (Key::Enter, true) => {
                self.rel = match self.rel {
                    Some(_) => None,
                    None => self.reading.and_then(|r| r.base()),
                };
                self.stats.reset();
            }
            (Key::Mode, true) => {
                self.stats.reset();
                self.cursor = None;
                self.notify("MIN/AVG/MAX RESET");
            }
            (Key::Up | Key::Down, false) => {
                self.cursor = None;
                self.view = match self.view {
                    View::Digits => View::Graph,
                    View::Graph => View::Digits,
                };
            }
            // Cursor; a held key repeats as long presses.
            (Key::Left | Key::Right, _) if self.view == View::Graph => {
                let last = HISTORY as u16 - 1;
                let step = if long { 5 } else { 1 };
                let c = self.cursor.unwrap_or(last + (key == Key::Left) as u16);
                self.cursor = Some(if key == Key::Left {
                    c.saturating_sub(step)
                } else {
                    (c + step).min(last)
                });
            }
            (Key::Up, true) => self.log_toggle = true,
            _ => {}
        }
    }

    fn notify(&mut self, text: &str) {
        let mut l = Line::new();
        l.push(text.as_bytes());
        self.notice = Some((l, None));
        self.dirty = true;
    }

    /// Result of the main loop's file work.
    /// Disk 2 has a FAT this firmware can repair.
    pub fn repairable(&self) -> bool {
        matches!(self.disk2, Some(crate::fat::Health::FromCopy | crate::fat::Health::Blank))
    }

    pub fn job_done(&mut self, job: Job, result: Result<u32, crate::fat::Error>, now: u32) {
        use core::fmt::Write;
        self.job = None;
        let mut text = Line::<40>::new();
        match (job, result) {
            (Job::Save(_), Ok(n)) => {
                let _ = write!(text, "SAVED #{n} TO DST210RS/SAVED.TXT");
            }
            (Job::StartLog, Ok(n)) => {
                self.log = Some(Log { number: n, started: now, next: now, last_flush: now, rows: 0, dropped: 0, buf: Line::new() });
                let _ = write!(text, "RECORDING LOG{n:04}.CSV");
            }
            (Job::Flush, Ok(_)) => {
                if let Some(log) = &mut self.log {
                    log.buf.clear();
                    log.last_flush = now;
                }
            }
            (Job::Repair, Ok(_)) => {
                let _ = write!(text, "DISK 2 REPAIRED");
            }
            (Job::Delete(name), Ok(_)) => {
                let _ = write!(text, "DELETED {}", crate::record::Name83(&name));
            }
            (Job::Open, Ok(_)) => self.screen = Screen::Viewer,
            (Job::SaveWave(_), Ok(n)) => {
                let _ = write!(text, "SAVED WAV{n:04}.CSV");
            }
            (Job::Page, Ok(_)) => {}
            (Job::Screenshot, Ok(n)) => {
                let _ = write!(text, "SAVED SCR{n:04}.BMP");
            }
            (Job::SaveCal, Ok(_)) => {
                let _ = write!(text, "SAVED DST210RS/STOCKCAL.TXT");
            }
            (Job::DeleteAll, Ok(n)) => {
                let _ = write!(text, "DELETED {n} FILES");
            }
            (Job::StopLog, Ok(_)) => {
                if let Some(log) = self.log.take() {
                    let _ = write!(text, "LOG{:04}.CSV SAVED, {} ROWS", log.number, log.rows);
                }
            }
            (_, Err(e)) => {
                let what = match e {
                    crate::fat::Error::NoVolume => "NO DISK",
                    crate::fat::Error::Io => "WRITE ERROR",
                    crate::fat::Error::Full => "DISK FULL",
                    crate::fat::Error::DirFull => "FOLDER FULL",
                    crate::fat::Error::Corrupt => "DISK DAMAGED",
                };
                let stopped = matches!(job, Job::Flush | Job::StopLog) && self.log.take().is_some();
                let _ = write!(text, "{}{what}{}", if matches!(job, Job::Repair) { "REPAIR FAILED: " } else { "" },
                    if stopped { ": LOG STOPPED" } else { "" });
            }
        }
        if matches!(job, Job::StopLog | Job::Flush) && self.log.is_none() && self.usb_after_stop {
            self.usb_after_stop = false;
            self.screen = Screen::Usb;
        }
        if matches!(job, Job::Delete(_) | Job::DeleteAll)
            || (self.screen == Screen::Files && matches!(job, Job::Screenshot | Job::Save(_)))
        {
            self.files_request = true;
        }
        if matches!(job, Job::Repair) {
            self.storage = None;
            self.storage_request = true;
        }
        if text.len > 0 {
            self.notice = Some((text, None));
        }
        self.dirty = true;
    }

    fn snapshot(&self, now: u32) -> Option<Snapshot> {
        let r = self.shown()?;
        let s = &self.stats;
        let stats = (s.count > 0).then(|| (s.min, s.avg(), s.max));
        Some(Snapshot { ms: now, mode: crate::ui::mode_name(r.mode), reading: r, stats })
    }

    fn with_rel(&self, mut r: Reading) -> Reading {
        if let (Some(rel), Value::Number { counts, decimals }) = (self.rel, r.value) {
            let zero = rel / r.unit.scale() * POW10[decimals as usize] as f32;
            let zero = (zero + if zero < 0.0 { -0.5 } else { 0.5 }) as i32;
            r.value = Value::Number { counts: counts - zero, decimals };
        }
        r
    }

    fn log_reading(&mut self, r: Reading, now: u32) {
        let interval = LOG_INTERVAL_MS[self.settings.log_interval as usize];
        let r = self.with_rel(r);
        let Some(log) = &mut self.log else { return };
        if now.wrapping_sub(log.next) as i32 >= 0 {
            if record::csv_line(&mut log.buf, now.wrapping_sub(log.started), &r) {
                log.rows += 1;
            } else if !matches!(r.value, Value::Blank | Value::AutoIdle | Value::Other) {
                log.dropped += 1;
            }
            log.next = if interval == 0 || now.wrapping_sub(log.next) > interval { now + interval } else { log.next + interval };
        }
    }

    pub fn on_power(&mut self, battery: u8, charging: bool) {
        if (battery, charging) != (self.battery, self.charging) {
            (self.battery, self.charging) = (battery, charging);
            self.dirty = true;
        }
    }

    pub fn on_uart(&mut self, byte: u8, now: u32) {
        match self.parser.push(byte) {
            Some(Packet::Ack(code)) => self.acked = Some(code),
            Some(Packet::Data(frame)) => {
                self.last_frame = Some(now);
                self.window.1 += 1;
                // Until the chip confirms the mode, frames belong to the old one.
                let Some(mode) = self.mode() else { return };
                if self.acked != Some(mode.command(self.ac)[3]) {
                    return;
                }
                let mut r = frame.decode(mode);
                if self.settings.fahrenheit {
                    to_fahrenheit(&mut r);
                }
                if mode.has_ac() && r.coupling == Coupling::None {
                    r.coupling = if self.ac { Coupling::Ac } else { Coupling::Dc };
                }
                // The log keeps measuring while the screen holds.
                self.log_reading(r, now);
                if self.hold {
                    return;
                }
                let kind = |r: &Reading| (r.mode, r.coupling);
                if self.reading.as_ref().map(kind) != Some(kind(&r)) {
                    self.clear_series();
                }
                self.reading = Some(r);
                if let Some(v) = r.base() {
                    self.stats.push(v - self.rel.unwrap_or(0.0));
                }
                self.dirty |= self.screen == Screen::Dmm;
            }
            None => {}
        }
    }

    /// Periodic work. Returns a command for the multimeter chip, if one is due.
    pub fn tick(&mut self, now: u32) -> Option<[u8; 10]> {
        // A running log keeps the device on.
        self.touched |= self.log.is_some();
        if self.job.is_none() {
            if core::mem::take(&mut self.save_wanted) {
                match self.snapshot(now) {
                    Some(s) => self.job = Some(Job::Save(s)),
                    None => self.notify("NOTHING TO SAVE"),
                }
            } else if core::mem::take(&mut self.log_toggle) {
                self.job = Some(if self.log.is_some() { Job::StopLog } else { Job::StartLog });
            } else if let Some(log) = &self.log {
                let due = log.buf.len >= LOG_FLUSH_AT
                    || (log.buf.len > 0 && now.wrapping_sub(log.last_flush) >= LOG_FLUSH_MS);
                if due {
                    self.job = Some(Job::Flush);
                }
            }
        }
        if self.touched {
            self.touched = false;
            self.last_activity = now;
            self.off_warned = false;
        }
        let limit = AUTO_OFF_MIN[self.settings.auto_off as usize] * 60_000;
        let idle = now.wrapping_sub(self.last_activity);
        if limit > 0 && idle + AUTO_OFF_WARN_MS >= limit && !self.off_warned {
            self.off_warned = true;
            self.notify("AUTO POWER OFF IN 10 S");
            if let Some((_, t)) = &mut self.notice {
                *t = Some(now + AUTO_OFF_WARN_MS - 2000);
            }
        }
        self.power_off_due = limit > 0 && idle >= limit;
        match self.scope_banner {
            Some(None) => self.scope_banner = Some(Some(now)),
            Some(Some(t)) if now.wrapping_sub(t) >= 1000 => {
                self.scope_banner = None;
                self.dirty = true;
            }
            _ => {}
        }
        match self.notice {
            Some((text, None)) => self.notice = Some((text, Some(now))),
            Some((_, Some(t))) if now.wrapping_sub(t) as i32 >= NOTICE_MS as i32 => {
                self.notice = None;
                self.dirty = true;
            }
            _ => {}
        }
        let elapsed = now.wrapping_sub(self.window.0);
        if elapsed >= 2000 {
            self.rate_x10 = (self.window.1 as u32 * 10_000 / elapsed) as u16;
            self.window = (now, 0);
            self.dirty |= self.screen == Screen::Dmm;
        }
        let stale = |t: u32| now.wrapping_sub(t) > DATA_TIMEOUT_MS;
        if self.reading.is_some() && !self.hold && self.last_frame.is_none_or(stale) {
            self.reading = None;
            self.dirty |= self.screen == Screen::Dmm;
        }
        // The chip must be up and talking before it is given a mode.
        self.last_frame?;
        let cmd = self.mode()?.command(self.ac);
        let due = self.sent_at.is_none_or(|t| now.wrapping_sub(t) >= RESEND_MS);
        if self.acked == Some(cmd[3]) || !due {
            return None;
        }
        self.sent_at = Some(now);
        Some(cmd)
    }

    /// Reading with the relative reference subtracted.
    pub fn shown(&self) -> Option<Reading> {
        Some(self.with_rel(self.reading?))
    }

    /// Buzzer from readings; used only while the chip gives no beep signal.
    pub fn buzzer(&self) -> bool {
        if self.screen != Screen::Dmm {
            return false;
        }
        self.shown().is_some_and(|r| {
            r.mode == Mode::Continuity && !self.hold && r.base().is_some_and(|v| v < BEEP_BELOW)
        })
    }
}

/// Celsius reading to Fahrenheit, keeping the digits after the point.
fn to_fahrenheit(r: &mut Reading) {
    if r.unit != crate::dmm::Unit::Celsius {
        return;
    }
    r.unit = crate::dmm::Unit::Fahrenheit;
    if let Value::Number { counts, decimals } = r.value {
        let f = counts * 9 + 32 * 5 * POW10[decimals as usize] as i32;
        let f = (f + if f < 0 { -2 } else { 2 }) / 5;
        r.value = Value::Number { counts: f, decimals };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dmm::{encode, Frame};

    fn send(app: &mut App, f: Frame, now: u32) {
        f.0.iter().for_each(|&b| app.on_uart(b, now));
    }

    fn ack(app: &mut App, cmd: [u8; 10], now: u32) {
        [0xAA, 0x55, 5, cmd[3], 0, 0, 0, 0xAA, 0, 0].iter().for_each(|&b| app.on_uart(b, now));
    }

    /// App with the knob at `pos` and the mode confirmed by the chip.
    fn ready(pos: u8) -> App {
        let mut app = App::new();
        app.on_knob(pos);
        assert_eq!(app.tick(0), None, "must stay silent until the chip talks");
        send(&mut app, encode(0, 0, [0; 3], Coupling::None), 1);
        let cmd = app.tick(2).expect("mode command");
        assert!(app.reading.is_none(), "frames before the ack are ignored");
        assert_eq!(app.tick(3), None);
        assert_eq!(app.tick(2 + RESEND_MS), Some(cmd), "repeated without an ack");
        ack(&mut app, cmd, 500);
        assert_eq!(app.tick(5000), None);
        app
    }

    #[test]
    fn lead_resistance_is_zeroed() {
        let mut app = ready(4);
        send(&mut app, encode(35, 2, [0; 3], Coupling::None), 5000);
        app.on_key(Key::Enter, false);
        assert!(app.rel.is_none(), "short ENTER does not zero");
        app.on_key(Key::Enter, true);
        assert_eq!(app.shown().unwrap().value, Value::Number { counts: 0, decimals: 2 });
        // Same leads, coarser range.
        send(&mut app, encode(15, 1, [0; 3], Coupling::None), 5100);
        assert_eq!(app.shown().unwrap().value, Value::Number { counts: 11, decimals: 1 });
        assert!(app.buzzer());
        app.on_knob(3);
        assert!(app.rel.is_none() && !app.buzzer());
    }

    #[test]
    fn overload_does_not_beep_or_count() {
        let mut app = ready(4);
        // " 0L " as segments.
        let f = Frame([0x5A, 0xA5, 0, 0xE0, 0x6B, 1, 0, 0, 0, 0, 0, 0]);
        send(&mut app, f, 5000);
        assert_eq!(app.reading.unwrap().value, Value::Overload);
        assert!(!app.buzzer());
        assert_eq!(app.stats.count, 0);
    }

    #[test]
    fn menu_and_mode_key() {
        let mut app = ready(2);
        app.on_key(Key::Mode, false);
        assert_eq!(app.screen, Screen::Scope);
        app.on_key(Key::Power, false);
        assert_eq!((app.screen, app.menu_row), (Screen::Menu, 1));
        app.on_key(Key::Up, false);
        app.on_key(Key::Up, false);
        assert_eq!(app.menu_row, 4, "wraps around");
        app.on_key(Key::Enter, false);
        assert_eq!(app.screen, Screen::Settings);
        app.on_key(Key::Left, false);
        assert_eq!(app.settings.brightness, 70);
        for _ in 0..20 {
            app.on_key(Key::Right, true);
        }
        assert_eq!(app.settings.brightness, 100);
        app.on_key(Key::Power, false);
        app.on_key(Key::Power, false);
        assert_eq!(app.screen, Screen::Scope, "back to the last instrument");
        app.on_key(Key::Mode, false);
        app.on_key(Key::Mode, false);
        assert_eq!(app.screen, Screen::Dmm);
    }

    #[test]
    fn fahrenheit() {
        let mut app = ready(7);
        app.settings.fahrenheit = true;
        send(&mut app, encode(1000, 1, [0; 3], Coupling::None), 5000);
        let r = app.shown().unwrap();
        assert_eq!((r.value, r.unit), (Value::Number { counts: 2120, decimals: 1 }, crate::dmm::Unit::Fahrenheit));
        send(&mut app, encode(-400, 1, [0; 3], Coupling::None), 5100);
        assert_eq!(app.shown().unwrap().value, Value::Number { counts: -400, decimals: 1 });
    }

    #[test]
    fn auto_power_off() {
        let mut app = App::new();
        app.settings.auto_off = 1;
        app.tick(0);
        app.tick(14 * 60_000);
        assert!(app.notice.is_none() && !app.power_off_due);
        app.tick(15 * 60_000 - 10_000);
        assert!(app.notice.is_some() && !app.power_off_due);
        app.on_key(Key::Live, false);
        app.tick(15 * 60_000);
        assert!(!app.power_off_due, "a key restarts the timer");
        app.tick(30 * 60_000);
        assert!(app.power_off_due);
    }

    #[test]
    fn settings_records() {
        let mut page = [0xFFu8; 128];
        assert_eq!(Settings::latest(&page), (None, 0));
        let a = Settings { brightness: 50, light: true, start: 2, ..Settings::DEFAULT };
        let b = Settings { fahrenheit: true, volume: 0, last: 1, ..Settings::DEFAULT };
        page[..32].copy_from_slice(&a.encode());
        page[32..64].copy_from_slice(&b.encode());
        assert_eq!(Settings::latest(&page), (Some(b), 64));
        // Power lost while writing the third record: the second still counts.
        page[64..72].copy_from_slice(&a.encode()[..8]);
        assert_eq!(Settings::latest(&page), (Some(b), 96));
        page[96..].copy_from_slice(&a.encode());
        assert_eq!(Settings::latest(&page), (Some(a), 128), "full page");
        let mut bad = a.encode();
        bad[3] = 55;
        assert_eq!(Settings::decode(&bad), None);
    }

    /// A record of format 3: 16 bytes, no theme, start or scope.
    fn old_record(s: &Settings) -> [u8; OLD_RECORD] {
        let mut r = [0u8; OLD_RECORD];
        r.copy_from_slice(&s.encode()[..OLD_RECORD]);
        r[2] = 3;
        r[OLD_RECORD - 1] = checksum(&r[..OLD_RECORD - 1]);
        r
    }

    #[test]
    fn settings_carry_over_from_the_old_format() {
        // A page written by 0.0.35 and before, then new records after them.
        let mut page = [0xFFu8; 96];
        let old = Settings { brightness: 30, volume: 2, ..Settings::DEFAULT };
        page[..16].copy_from_slice(&old_record(&old));
        page[16..32].copy_from_slice(&old_record(&Settings { brightness: 40, ..old }));
        assert_eq!(Settings::latest(&page), (Some(Settings { brightness: 40, ..old }), 32));
        let new = Settings { light: true, scope: crate::scope::Scope { tb: 20, ..crate::scope::Scope::DEFAULT }, ..old };
        page[32..64].copy_from_slice(&new.encode());
        assert_eq!(Settings::latest(&page), (Some(new), 64));
    }

    #[test]
    fn start_theme_scope_and_reset() {
        let mut app = App::new();
        app.settings = Settings { start: 0, last: 2, ..Settings::DEFAULT };
        app.after_load();
        assert_eq!(app.screen, Screen::Generator, "the last one");
        app.settings.start = 2;
        app.after_load();
        assert_eq!(app.screen, Screen::Scope);
        // The scope as it was left comes back after power off, unshifted.
        app.scope.tb = 15;
        app.scope.hpos = 30;
        app.before_off();
        let back = Settings::decode(&app.settings.encode()).unwrap();
        assert_eq!((back.scope.tb, back.scope.hpos, back.last), (15, 0, 1));
        // Settings screen: theme and start step; reset asks first.
        app.screen = Screen::Settings;
        app.settings_row = 6;
        app.on_key(Key::Right, false);
        assert!(app.settings.light);
        app.settings_row = RESET_ROW as u8;
        app.on_key(Key::Enter, false);
        assert!(app.reset_ask && app.settings.light, "asks first");
        app.on_key(Key::Enter, false);
        assert!(!app.reset_ask && app.settings == Settings::DEFAULT && app.scope == crate::scope::Scope::DEFAULT);
        // Anything else between the two ENTERs: no reset.
        app.settings.light = true;
        app.on_key(Key::Enter, false);
        app.on_key(Key::Down, false);
        app.settings_row = RESET_ROW as u8;
        app.on_key(Key::Enter, false);
        assert!(app.settings.light && app.reset_ask);
    }

    #[test]
    fn save_and_log_jobs() {
        let mut app = ready(2);
        send(&mut app, encode(12345, 3, [0; 3], Coupling::Dc), 5000);
        app.on_key(Key::Hold, true);
        app.tick(5001);
        let Some(Job::Save(s)) = app.job else { panic!("save job") };
        assert_eq!(s.reading.value, Value::Number { counts: 12345, decimals: 3 });
        app.job_done(Job::Save(s), Ok(1), 5002);
        app.on_key(Key::Up, true);
        app.tick(5003);
        assert!(matches!(app.job, Some(Job::StartLog)));
        app.job_done(Job::StartLog, Ok(7), 6000);
        assert_eq!(app.log.as_ref().unwrap().number, 7);
        // 1 s interval: frames every 170 ms give one row a second.
        for i in 0..60 {
            send(&mut app, encode(12000 + i, 3, [0; 3], Coupling::Dc), 6000 + i as u32 * 170);
            app.tick(6000 + i as u32 * 170);
            assert!(app.job.is_none(), "nothing due yet");
        }
        let log = app.log.as_ref().unwrap();
        assert_eq!(log.rows, 11);
        assert!(log.buf.as_str().starts_with("0.0,12.000,V,DC\r\n1.0,12.006,V,DC\r\n"), "{}", log.buf.as_str());
        app.tick(6000 + 30_000);
        assert!(matches!(app.job, Some(Job::Flush)));
        app.job_done(Job::Flush, Ok(0), 36_000);
        assert_eq!(app.log.as_ref().unwrap().buf.len, 0);
        // USB transfer while logging: confirm, then the log stops first.
        app.screen = Screen::Menu;
        app.menu_row = 3;
        app.on_key(Key::Enter, false);
        assert_eq!((app.screen, app.files_request), (Screen::Files, true));
        // The file being recorded cannot be deleted, nor everything.
        let mut list = FileList::EMPTY;
        list.total = 2;
        list.files[0].name = *b"SAVED   TXT";
        list.files[1].name = crate::record::log_name(app.log.as_ref().unwrap().number);
        app.files = Some(Ok(list));
        app.on_key(Key::Down, false);
        app.on_key(Key::Enter, true);
        assert!(!app.delete_ask && app.notice.is_some(), "recording file refused");
        // ENTER opens it all the same; POWER goes back to the list.
        let recording = list.files[1].name;
        app.on_key(Key::Enter, false);
        assert!(matches!(app.job, Some(Job::Open)) && app.opened.unwrap().name == recording);
        app.job_done(Job::Open, Ok(0), 36_000);
        assert_eq!(app.screen, Screen::Viewer);
        app.on_key(Key::Power, false);
        assert!(app.screen == Screen::Files && app.opened.is_none());
        app.on_key(Key::Down, false);
        app.on_key(Key::Enter, true);
        assert!(app.delete_ask);
        app.on_key(Key::Power, false);
        assert!(!app.delete_ask && app.screen == Screen::Files, "POWER only cancels");
        app.on_key(Key::Enter, true);
        app.on_key(Key::Enter, false);
        assert!(matches!(app.job, Some(Job::Delete(n)) if &n == b"SAVED   TXT"));
        app.job_done(Job::Delete(*b"SAVED   TXT"), Ok(1), 36_000);
        assert!(app.files_request);
        assert_eq!(app.files_row, 2);
        app.files_loaded(Ok(FileList::EMPTY));
        assert_eq!(app.files_row, 0, "cursor back on the list");
        app.on_key(Key::Up, false);
        app.on_key(Key::Up, false);
        assert_eq!(app.files_row, 0);
        app.on_key(Key::Enter, false);
        assert_eq!(app.screen, Screen::UsbConfirm);
        app.on_key(Key::Enter, false);
        app.tick(36_001);
        assert!(matches!(app.job, Some(Job::StopLog)));
        app.job_done(Job::StopLog, Ok(0), 36_100);
        assert!(app.log.is_none());
        assert_eq!(app.screen, Screen::Usb);
    }

    #[test]
    fn normal_keeps_the_auto_level() {
        use crate::scope::{Focus, Trace, TrigMode};
        let mut app = ready(2);
        app.screen = Screen::Scope;
        app.scope_focus = Focus::Trigger;
        app.scope_trace = Some(Trace { triggered: true, auto_level: Some(37.4), ..Trace::EMPTY });
        app.on_key(Key::Right, false);
        assert_eq!((app.scope.mode, app.scope.level), (TrigMode::Normal, 37));
        // Further on the level stays the user's.
        app.scope_trace = Some(Trace { triggered: true, auto_level: Some(-80.0), ..Trace::EMPTY });
        app.on_key(Key::Right, false);
        assert_eq!((app.scope.mode, app.scope.level), (TrigMode::Single, 37));
    }

    #[test]
    fn generator_keys() {
        use crate::gen::{Gen, Wave};
        let mut app = ready(2);
        app.on_key(Key::Mode, false);
        app.on_key(Key::Mode, false);
        assert_eq!(app.screen, Screen::Generator);
        app.gen_changed = false;
        app.on_key(Key::Hold, false);
        assert!(app.gen_on && app.gen_changed, "RUN switches the output on");
        app.on_key(Key::Right, false);
        assert_eq!(app.settings.gen.wave, Wave::Square);
        app.on_key(Key::Down, false);
        app.on_key(Key::Right, false);
        assert_eq!(app.settings.gen.dhz, 20_000, "1 kHz -> 2 kHz");
        app.on_key(Key::Left, false);
        app.on_key(Key::Left, false);
        assert_eq!(app.settings.gen.dhz, 5_000);
        // Digit editing: start on 1 Hz, move to 100 Hz, up twice.
        app.on_key(Key::Enter, false);
        app.on_key(Key::Left, false);
        app.on_key(Key::Left, false);
        app.on_key(Key::Up, false);
        app.on_key(Key::Up, false);
        app.on_key(Key::Down, false);
        assert_eq!((app.gen_digit, app.settings.gen.dhz), (Some(2), 6_000));
        app.on_key(Key::Power, false);
        assert_eq!((app.gen_digit, app.screen), (None, Screen::Generator), "POWER leaves the digits first");
        app.on_key(Key::Down, false);
        for _ in 0..10 {
            app.on_key(Key::Left, false);
        }
        assert_eq!((app.settings.gen.dv, app.settings.gen.levels()), (20, (50, 250)), "2 Vpp around 1.5 V");
        app.on_key(Key::Down, false);
        for _ in 0..8 {
            app.on_key(Key::Right, false);
        }
        assert_eq!(app.settings.gen.levels(), (100, 300), "offset stops at the top");
        app.on_key(Key::Enter, false);
        app.on_key(Key::Right, false);
        app.on_key(Key::Down, false);
        app.on_key(Key::Down, false);
        app.on_key(Key::Enter, false);
        assert_eq!(app.settings.gen.offset, 198, "digits: 0.01 V steps");
        app.on_key(Key::Down, false);
        app.on_key(Key::Left, false);
        assert_eq!(app.settings.gen.duty, 490);
        app.on_key(Key::Down, false);
        app.on_key(Key::Right, false);
        app.on_key(Key::Right, false);
        assert_eq!(app.gen_sweep.mode, crate::gen::SweepMode::Log);
        for _ in 0..3 {
            app.on_key(Key::Down, false);
        }
        for _ in 0..3 {
            app.on_key(Key::Right, false);
        }
        app.on_key(Key::Enter, false);
        assert_eq!(app.settings.gen, Gen { wave: Wave::Square, dhz: 500, dv: 30, duty: 75, offset: 150 }, "servo preset");
        assert_eq!(app.gen_sweep.mode, crate::gen::SweepMode::Off, "a preset stops the sweep");
        let back = Settings::decode(&app.settings.encode()).unwrap();
        assert_eq!(back.gen, app.settings.gen, "kept over power off");
        assert_eq!(step_125(200_000, true), 500_000);
        assert_eq!(step_125(7, true), 10);
        assert_eq!(step_125(1, false), 1);
    }

    #[test]
    fn old_settings_format_still_loads() {
        let mut r = old_record(&Settings { brightness: 40, ..Settings::DEFAULT });
        r[2] = 1;
        r[8] = 0;
        r[9] = 0;
        r[OLD_RECORD - 1] = checksum(&r[..OLD_RECORD - 1]);
        assert_eq!(Settings::decode(&r), Some(Settings { brightness: 40, ..Settings::DEFAULT }));
    }

    #[test]
    fn hold_freezes_and_silence_clears() {
        let mut app = ready(2);
        send(&mut app, encode(15000, 3, [0; 3], Coupling::Dc), 5000);
        app.on_key(Key::Hold, false);
        send(&mut app, encode(100, 3, [0; 3], Coupling::Dc), 5100);
        assert_eq!(app.shown().unwrap().base(), Some(15.0));
        app.tick(9000);
        assert!(app.reading.is_some());
        app.on_key(Key::Hold, false);
        app.tick(9100);
        assert!(app.reading.is_none());
    }
}
