//! Renders firmware screens to PNG files: `dst-sim <output directory>`.

use dst_core::app::{App, Key};
use dst_core::dmm::{encode, Coupling, Frame};
use dst_core::ui;
use embedded_graphics::{pixelcolor::Rgb565, prelude::*};

struct Screen(Vec<Rgb565>);

impl OriginDimensions for Screen {
    fn size(&self) -> Size {
        Size::new(ui::WIDTH, ui::HEIGHT)
    }
}

impl DrawTarget for Screen {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, px: I) -> Result<(), Self::Error> {
        for Pixel(p, c) in px {
            if (0..ui::WIDTH as i32).contains(&p.x) && (0..ui::HEIGHT as i32).contains(&p.y) {
                self.0[(p.y * ui::WIDTH as i32 + p.x) as usize] = c;
            }
        }
        Ok(())
    }
}

fn save(path: &std::path::Path, s: &Screen) {
    let mut e = png::Encoder::new(std::fs::File::create(path).unwrap(), ui::WIDTH, ui::HEIGHT);
    e.set_color(png::ColorType::Rgb);
    let data: Vec<u8> = s.0.iter().flat_map(|c| [c.r() << 3, c.g() << 2, c.b() << 3]).collect();
    e.write_header().unwrap().write_image_data(&data).unwrap();
}

struct Device {
    app: App,
    now: u32,
}

impl Device {
    fn new(knob: u8) -> Self {
        let mut d = Device { app: App::new(), now: 0 };
        // As on the unit: the settings page is there.
        d.app.can_save = true;
        d.app.on_power(80, false);
        d.app.on_knob(knob);
        d.frame(encode(0, 0, [0; 3], Coupling::None));
        d
    }

    /// One chip frame; commands are acknowledged at once.
    fn frame(&mut self, f: Frame) {
        self.now += 330;
        for b in f.0 {
            self.app.on_uart(b, self.now);
        }
        if let Some(c) = self.app.tick(self.now) {
            for b in [0xAA, 0x55, 5, c[3], 0, 0, 0, 0xAA, 0, 0] {
                self.app.on_uart(b, self.now);
            }
        }
    }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let shot = |name: &str, app: &App| {
        let mut s = Screen(vec![Rgb565::BLACK; (ui::WIDTH * ui::HEIGHT) as usize]);
        ui::draw(&mut s, app).unwrap();
        if app.settings.light {
            s.0.iter_mut().for_each(|c| *c = ui::light(*c));
        }
        save(&dir.join(name), &s);
    };
    let mut logo = Screen(vec![Rgb565::BLACK; (ui::WIDTH * ui::HEIGHT) as usize]);
    ui::draw_logo(&mut logo).unwrap();
    save(&dir.join("logo.png"), &logo);

    let mut d = Device::new(2);
    for i in 0..220 {
        let v = 12_000.0 + 600.0 * (i as f32 / 18.0).sin() + (i * 7919 % 41) as f32;
        d.frame(encode(v as i32, 3, [0; 3], Coupling::Dc));
    }
    shot("voltage.png", &d.app);
    d.app.settings.light = true;
    shot("voltage_light.png", &d.app);
    d.app.settings.light = false;

    // Long UP starts a log; the device reports LOG0001.CSV made, then a save.
    d.app.on_key(Key::Up, true);
    d.frame(encode(12_000, 3, [0; 3], Coupling::Dc));
    if let Some(job) = d.app.job {
        d.app.job_done(job, Ok(1), d.now);
    }
    for _ in 0..20 {
        d.frame(encode(12_000, 3, [0; 3], Coupling::Dc));
    }
    d.app.on_key(Key::Hold, true);
    d.frame(encode(12_000, 3, [0; 3], Coupling::Dc));
    if let Some(job) = d.app.job {
        d.app.job_done(job, Ok(3), d.now);
    }
    shot("recording_saved.png", &d.app);
    d.app.on_key(Key::Power, false);
    for k in [Key::Down, Key::Down, Key::Down] {
        d.app.on_key(k, false);
    }
    shot("menu_files.png", &d.app);
    d.app.on_key(Key::Enter, false);
    let mut list = dst_core::app::FileList::EMPTY;
    for (i, (n, size)) in [(b"SAVED   TXT", 306u32), (b"LOG0001 CSV", 18_734)].iter().enumerate() {
        list.files[i] = dst_core::fat::FileInfo { name: **n, size: *size };
    }
    list.files[2] = dst_core::fat::FileInfo { name: dst_core::record::log_name(1), size: 0 };
    list.files[1].name = *b"LOG0000 CSV";
    list.total = 3;
    list.free = 4_980_736;
    d.app.files_loaded(Ok(list));
    shot("files.png", &d.app);
    d.app.files_row = 0;
    shot("usb_confirm.png", &d.app);

    let mut d = Device::new(4);
    d.frame(encode(31, 2, [0; 3], Coupling::None));
    d.app.on_key(Key::Enter, true);
    for i in 0..60 {
        d.frame(encode(if i % 20 < 10 { 31 } else { 250 + i }, 2, [0; 3], Coupling::None));
    }
    shot("continuity_zeroed.png", &d.app);

    let mut d = Device::new(9);
    d.app.on_key(Key::Enter, false);
    d.frame(encode(0, 0, [0; 3], Coupling::None));
    for i in 0..300 {
        d.frame(encode(-15_321 + i * 3, 2, [0, 1, 0], Coupling::Ac));
    }
    d.app.on_key(Key::Hold, false);
    shot("current_hold.png", &d.app);

    let mut d = Device::new(2);
    for i in 0..300 {
        let v = 2_000.0 + 5_000.0 * (i as f32 / 40.0).sin();
        d.frame(encode(v as i32, 3, [0; 3], Coupling::Dc));
    }
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Left, false);
    for _ in 0..12 {
        d.app.on_key(Key::Left, true);
    }
    shot("graph_view.png", &d.app);

    d.app.on_key(Key::Power, false);
    d.app.on_key(Key::Down, false);
    shot("menu.png", &d.app);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Enter, false);
    d.app.on_key(Key::Down, false);
    d.app.on_key(Key::Down, false);
    d.app.on_key(Key::Down, false);
    shot("settings.png", &d.app);
    // Factory reset asked; then the light theme.
    for _ in 0..6 {
        d.app.on_key(Key::Down, false);
    }
    d.app.on_key(Key::Enter, false);
    shot("settings_reset.png", &d.app);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Right, false);
    shot("settings_light.png", &d.app);
    d.app.settings.light = false;
    d.app.settings_row = 3;
    d.app.on_key(Key::Power, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Up, false);
    d.app.on_key(Key::Enter, false);
    shot("scope_placeholder.png", &d.app);

    use dst_core::storage::{Entry, Gap, Info, Volume};
    let entry = |n: &[u8; 11], size, dir| Entry { name: *n, size, dir };
    let mut v2 = Volume {
        base: 0, fat: 12, sector: 4096, per_cluster: 1, sectors: 1270, label: *b"DST-210    ",
        entries: [Entry::default(); 8], count: 2, more: false,
        usage: Some(dst_core::storage::Usage { clusters: 1270, free: 1180, ends: 9, links: 81, copies_match: true,
            head: [0xF8, 0xFF, 0xFF, 0x00], ..Default::default() }),
    };
    v2.entries[0] = entry(b"LOGO       ", 0, true);
    v2.entries[1] = entry(b"SCREEN~1   ", 0, true);
    let mut v3 = Volume { base: 0x50_0000, sectors: 760, label: *b"SYSTEM     ", usage: None, ..v2 };
    v3.count = 3;
    v3.entries[0] = entry(b"FONT    BIN", 302_112, false);
    v3.entries[1] = entry(b"CONFIG  DAT", 512, false);
    v3.entries[2] = entry(b"WAVE       ", 0, true);
    d.app.screen = dst_core::app::Screen::Storage;
    d.app.storage = Some(Info {
        jedec: [0xEF, 0x40, 0x18],
        volumes: [Some(v2), Some(v3)],
        gaps: [
            Some(Gap { start: 1270 * 4096, len: 0x50_0000 - 1270 * 4096, erased: true }),
            Some(Gap { start: 0x50_0000 + 760 * 4096, len: 0x100_0000 - 0x50_0000 - 760 * 4096, erased: false }),
        ],
    });
    shot("storage.png", &d.app);
    d.app.screen = dst_core::app::Screen::Usb;
    d.app.usb = (true, 37, 1);
    shot("usb.png", &d.app);

    let mut d = Device::new(2);
    d.app.screen = dst_core::app::Screen::Generator;
    d.app.gen_on = true;
    d.app.gen_row = 1;
    d.app.on_key(Key::Enter, false);
    d.app.on_key(Key::Left, false);
    shot("gen_edit_freq.png", &d.app);
    d.app.on_key(Key::Enter, false);
    // 1 Vpp sine at 2.0 V, offset row being edited.
    d.app.on_key(Key::Down, false);
    for _ in 0..20 {
        d.app.on_key(Key::Left, false);
    }
    d.app.on_key(Key::Down, false);
    for _ in 0..5 {
        d.app.on_key(Key::Right, false);
    }
    d.app.on_key(Key::Enter, false);
    d.app.gen_measured = Some(dst_core::gen::Measured { mhz: Some(1_000_000), lo_mv: 1650, hi_mv: 2750, duty: None });
    shot("gen_offset.png", &d.app);
    d.app.on_key(Key::Enter, false);
    // Exact PWM: the servo preset.
    d.app.gen_row = dst_core::app::GEN_PRESET as u8;
    for _ in 0..3 {
        d.app.on_key(Key::Right, false);
    }
    d.app.on_key(Key::Enter, false);
    d.app.gen_measured = Some(dst_core::gen::Measured { mhz: Some(50_000), lo_mv: 10, hi_mv: 3300, duty: Some(75) });
    shot("gen_servo.png", &d.app);
    // A log sweep running.
    d.app.gen_row = dst_core::app::GEN_SWEEP as u8;
    d.app.on_key(Key::Right, false);
    d.app.on_key(Key::Right, false);
    d.app.gen_sweep_now = Some(1234);
    shot("gen_sweep.png", &d.app);
    let mut half = dst_core::gen::Gen { wave: dst_core::gen::Wave::HalfSine, offset: 0, ..dst_core::gen::Gen::DEFAULT };
    half.fit();
    d.app.settings.gen = half;
    d.app.gen_sweep.mode = dst_core::gen::SweepMode::Off;
    d.app.gen_row = 0;
    shot("gen_half.png", &d.app);

    // Oscilloscope: a 1 kHz sine of 3 V peak to peak at 1 V/div, 1 ms/div.
    let mut d = Device::new(2);
    d.app.screen = dst_core::app::Screen::Scope;
    d.app.gen_on = true;
    {
        use dst_core::scope::*;
        let rate = 600_000.0;
        let lin: Vec<u8> =
            (0..CAPTURE).map(|k| (128.0 + 37.5 * (k as f64 * 6.283185 * 1000.0 / rate).sin()).round() as u8).collect();
        let c = Capture::new(&lin, false, [0; 4], 0);
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        shot("scope.png", &d.app);
        // A 10 kHz square from 0 to 3 V with the level at 0 V: Auto takes
        // the middle of the signal.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if (k / 600) % 2 == 0 { 128 } else { 203 }).collect();
        let c = Capture::new(&sq, false, [0; 4], 0);
        d.app.scope.tb = 8;
        d.app.scope_focus = Focus::Trigger;
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        shot("scope_auto50.png", &d.app);
        // All the measurements; then the cursors on a period and the levels.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if k % 1200 < 300 { 203 } else { 128 }).collect();
        let c = Capture::new(&sq, false, [0; 4], 0);
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        d.app.scope_focus = Focus::Measure;
        shot("scope_measure.png", &d.app);
        d.app.settings.light = true;
        shot("scope_light.png", &d.app);
        d.app.settings.light = false;
        d.app.scope_focus = Focus::CursorB;
        d.app.scope_cursors = Cursors { x: [150, 200], code: [128, 203] };
        d.app.scope_banner = Some(Some(0));
        shot("scope_cursors.png", &d.app);
        d.app.scope_banner = None;
        // Shifted two divisions later, stopped: the trigger mark moves left.
        d.app.scope.hpos = 50;
        d.app.scope_run = false;
        d.app.scope_focus = Focus::Position;
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        shot("scope_shift.png", &d.app);
        d.app.scope.hpos = 0;
        d.app.scope_run = true;
        // The spectrum of a 1 kHz square at 25 % duty, 1 ms/div: every
        // fourth harmonic missing; then the cursors on two lines.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if k % 600 < 150 { 178 } else { 103 }).collect();
        let c = Capture::new(&sq, false, [0; 4], 0);
        d.app.scope.tb = 12;
        d.app.scope_fft = true;
        d.app.scope_focus = Focus::Scale;
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        let mut work = [0f32; dst_core::scope::FFT_N];
        d.app.scope_spectrum_done(dst_core::scope::spectrum(&c, &d.app.scope, &Cal::DEFAULT, &mut work));
        shot("scope_fft.png", &d.app);
        d.app.scope_focus = Focus::CursorB;
        d.app.scope_cursors = Cursors { x: [8, 24], code: [128, 203] };
        shot("scope_fft_cursors.png", &d.app);
        d.app.scope_fft = false;
        d.app.scope_spectrum = None;
        d.app.scope_focus = Focus::Position;
        // 48 MSa/s, 200 ns/div: a square edge drawn from interpolated points.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if (k / 24) % 2 == 0 { 78 } else { 178 }).collect();
        let mut buf = vec![0u8; CAPTURE];
        for (k, &v) in sq.iter().enumerate() {
            buf[(k & 3) * SEG + k / 4] = v;
        }
        d.app.scope = Scope { tb: 1, range: 6, ..Scope::DEFAULT };
        d.app.scope_focus = Focus::Scale;
        let c = Capture::new(&buf, true, [0; 4], 0);
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        shot("scope_fast.png", &d.app);
        // Normal with the level above a 0..3 V square: why nothing shows.
        let sq: Vec<u8> = (0..CAPTURE).map(|k| if (k / 600) % 2 == 0 { 128 } else { 203 }).collect();
        let c = Capture::new(&sq, false, [0; 4], 0);
        d.app.scope = Scope { tb: 8, mode: TrigMode::Normal, level: 100, ..Scope::DEFAULT };
        d.app.scope_trace = None;
        d.app.scope_focus = Focus::Trigger;
        d.app.scope_captured(analyze(&c, &d.app.scope, &d.app.scope, &Cal::DEFAULT, None));
        shot("scope_waiting.png", &d.app);
    }

    // Files opened: a log as a graph and as text, a text file.
    {
        use dst_core::view::{self, View};
        let mut d = Device::new(2);
        let mut log = String::from(dst_core::record::CSV_HEADER);
        for i in 0..900 {
            let t = i as f32;
            let v = 5.0 + 1.2 * (t / 120.0).sin() + if i % 97 == 0 { 0.8 } else { 0.0 };
            log.push_str(&format!("{t:.1},{v:.4},V,DC\r\n"));
        }
        let mut read = |f: &mut dyn FnMut(&[u8]) -> bool| {
            for piece in log.as_bytes().chunks(512) {
                if !f(piece) {
                    break;
                }
            }
        };
        let mut v = View::new(*b"LOG0003 CSV", log.len() as u32);
        v.graph = view::graph(&mut read);
        d.app.opened = Some(v);
        d.app.screen = dst_core::app::Screen::Viewer;
        shot("viewer_graph.png", &d.app);
        let v = d.app.opened.as_mut().unwrap();
        v.graph_on = false;
        v.top = 40;
        view::page(v, &mut read);
        shot("viewer_log_text.png", &d.app);
        let text = "0001  00:00:40  VOLTAGE DC        0.0000 V     min -0.0026 avg 0.0000 max 0.0071\r\n\
                    0002  00:01:12  RESISTANCE        1.0021 kOhm  min 1.0019 avg 1.0021 max 1.0024\r\n";
        let mut read = |f: &mut dyn FnMut(&[u8]) -> bool| {
            f(text.as_bytes());
        };
        let mut v = View::new(*b"SAVED   TXT", text.len() as u32);
        view::page(&mut v, &mut read);
        d.app.opened = Some(v);
        shot("viewer_text.png", &d.app);
        // A saved waveform: a 1 kHz sine with a little noise, as WaveCsv
        // writes it.
        use dst_core::scope::{Cal, Held, Scope, WaveCsv, CAPTURE};
        let buf: Vec<u8> = (0..CAPTURE)
            .map(|k| (128.0 + 37.5 * (k as f64 * 6.283185 / 600.0).sin() + ((k * 7919) % 5) as f64 - 2.0) as u8)
            .collect();
        let held = Held { next: [0; 4], first: 0, cap: Scope::DEFAULT, at: 8000.0 };
        let mut csv = WaveCsv::new(&buf, &held, &Cal::DEFAULT);
        let mut wav = Vec::new();
        let mut piece = [0u8; 4096];
        loop {
            let n = csv.fill(&mut piece);
            if n == 0 {
                break;
            }
            wav.extend_from_slice(&piece[..n]);
        }
        let mut read = |f: &mut dyn FnMut(&[u8]) -> bool| {
            for piece in wav.chunks(512) {
                if !f(piece) {
                    break;
                }
            }
        };
        let mut v = View::new(*b"WAV0001 CSV", wav.len() as u32);
        v.graph = view::graph(&mut read);
        d.app.opened = Some(v);
        shot("viewer_wave.png", &d.app);
    }

    let mut s = Screen(vec![Rgb565::BLACK; (ui::WIDTH * ui::HEIGHT) as usize]);
    ui::draw_charging(&mut s, 65).unwrap();
    save(&dir.join("charging.png"), &s);
}
