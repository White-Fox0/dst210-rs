# dst210-rs

<p align="center"><img src="assets/logo_source.png" alt="White Fox logo" width="360"></p>

Open-source replacement firmware for the **FNIRSI DST-210**, the handheld 3-in-1 multimeter, oscilloscope and
signal generator. Written in Rust from scratch.

This project is not affiliated with or endorsed by FNIRSI. It was tested on one unit. Flashing it is at your own
risk, but the factory boot loader and calibration are never touched, so you can always flash the stock firmware back
(see [Back to the stock firmware](#back-to-the-stock-firmware)).

| | | |
|---|---|---|
| ![Multimeter](docs/screenshots/voltage.png) | ![Measurements](docs/screenshots/scope_measure.png) | ![Generator](docs/screenshots/gen_servo.png) |
| ![Graph](docs/screenshots/graph_view.png) | ![Cursors](docs/screenshots/scope_cursors.png) | ![Files](docs/screenshots/files.png) |
| ![Log viewer](docs/screenshots/viewer_graph.png) | ![Spectrum](docs/screenshots/scope_fft.png) | ![Light theme](docs/screenshots/scope_light.png) |

## Features

### Multimeter
- All modes of the selector knob: voltage, resistance, continuity, diode, capacitance, temperature, frequency,
  current (mA and 10 A), auto, live-wire detection.
- Min / average / max, a bar graph, and a full-screen graph of recent readings with a cursor.
- HOLD, and REL (relative reading). In continuity mode REL zeroes the resistance of the test leads.
- Readings saved to `SAVED.TXT`, and logging to `LOGnnnn.CSV` at a chosen interval (every reading up to once an
  hour).
- Temperature in °C or °F.

### Oscilloscope
- 48 MSa/s on 100 ns/div – 10 µs/div, down to 20 s/div. From 200 ms/div the display rolls like a chart recorder.
- 10 mV/div – 10 V/div, DC/AC coupling, ×1/×10 probe.
- Trigger: Auto, Normal, Single; rising or falling edge; adjustable level. In Auto mode, a level that misses the signal
  falls back to the middle of the signal ("AUTO 50%").
- Measurements: max, min, Vpp, average, RMS, frequency, period, duty cycle.
- Two cursors for time and voltage, with ΔT, 1/ΔT and ΔV.
- Horizontal shift. A stopped capture can be zoomed and scrolled.
- Spectrum (FFT): 2048 points with a Hann window, 10 dB/div, peak frequency and level; the cursors read frequency
  and level.
- A stopped capture can be saved as `WAVnnnn.CSV`: all 16384 samples, time and volts.
- The 48 MSa/s converter clock is set so that no reads are torn; on the stock firmware a few torn reads per capture
  showed as spikes on edges.

### Signal generator
- 13 waveforms: sine, square, triangle, ramp up, ramp down, half sine, full sine, staircase, exponential rise,
  exponential fall, sinc, noise, DC.
- 0.1 Hz – 50 kHz in 0.1 Hz steps, amplitude 0.1–3.0 V, offset, duty cycle 0.1–99.9 %. PWM periods are exact.
- Linear or logarithmic frequency sweep.
- Presets: 1 kHz sine, 50 Hz sine, 1 kHz square, servo 50 Hz 1.5 ms, 10 kHz test square.
- The output is measured back while it runs.

### Files, screenshots, USB
- Files go to the `DST210RS` folder on the device's internal disk.
- Screenshot of any screen: hold **AUTO/LIVE** → `SCRnnnn.BMP`.
- File browser: open text files, CSV files as aligned columns or as a graph (logs and waveforms), and screenshots.
  Files can be deleted from it.
- **USB transfer**: the internal disk shows up on a computer, read only, so files can be copied off.

### System
- A boot logo for about three seconds (any key skips it): a white fox asleep on the moon, drawn for this project.
- Brightness, volume, key sound, auto power off (never / 15 / 30 / 60 min).
- Dark and light themes.
- Power-on instrument: last used, multimeter, oscilloscope or generator.
- Oscilloscope and generator settings are kept over power off.
- Storage information, and a repair of the internal disk's file system.
- Factory reset (asks first; files and the factory calibration stay).

## Installing

1. Download `APP_DST-210_V1.0.0_*.bin` from the [Releases](../../releases) page. Keep the file name: the boot loader
   expects names like the stock ones.
2. Unplug USB (with USB connected the device does not switch off). Switch the device off.
3. Hold **MODE** and press **power**. The stock boot loader opens its *Firmware Upgrade* screen.
4. Connect USB. A disk appears on the computer. Copy the `.bin` file to it.
5. Wait until the loader has written the file, then restart the device.

### Back to the stock firmware

Do the same with FNIRSI's own `APP_DST-210_V*.bin` from the FNIRSI website. This firmware does not change the boot
loader or the factory settings page.

## Buttons

*Short* is a press under 0.7 s, *hold* is longer. Held arrows repeat after 0.3 s.

| Key | Multimeter | Oscilloscope | Generator |
|---|---|---|---|
| MODE | next instrument; hold: reset min/avg/max | next instrument; hold: spectrum on/off | next instrument |
| RUN/SAVE | HOLD; hold: save the reading to `SAVED.TXT` | run/stop; hold: stop and save `WAVnnnn.CSV` | output on/off |
| AUTO/LIVE | live-wire detection; hold: screenshot | DC/AC; hold: screenshot | hold: screenshot |
| ENTER | DC/AC; hold: REL (zero the leads in continuity) | next focus; hold: ×1/×10 probe | edit digits / apply |
| ↑ ↓ | digits ↔ graph; hold ↑: start/stop logging | depends on the focus | choose a row |
| ← → | cursor on the graph | depends on the focus | change the value |
| power | menu; hold: switch off | menu; hold: switch off | menu; hold: switch off |

Oscilloscope focus (ENTER cycles through it; its name shows at the top left):

| Focus | ↑ ↓ | ← → |
|---|---|---|
| SCALE | V/div (spectrum: top level) | time/div (spectrum: span) |
| POSITION | vertical position | horizontal shift |
| TRIGGER | level | ←: edge; →: Auto / Normal / Single |
| MEASURE | – | – (all measurements shown) |
| CURSOR A / B | cursor level | cursor time |

## Known limitations

- The converter has 8 bits. On coarse ranges (2–5 V/div) noise makes Vpp read a step or two high. The average is more
  accurate. The gain uses the factory calibration and is not checked per range.
- The generator goes up to 50 kHz; that is the hardware.
- There is no anti-aliasing filter in front of the converter. On slow time bases, signals above half the sample rate
  fold back, which shows as extra lines in the spectrum.
- At 48 MSa/s four DMA channels take turns. A small spur at 24 MHz (about −45 dB) remains from the slight
  mismatch between them.
- From a computer the internal disk is read only (no boot logo change).
- USB uses the pid.codes test VID/PID 1209:0001.
- Only one unit was tested; other hardware revisions may differ.

## Building

Needs Rust (stable) with the `thumbv7em-none-eabihf` target, and Python 3.

```sh
rustup target add thumbv7em-none-eabihf
cd fw
cargo build --release
cd ..
python build.py fw/target/thumbv7em-none-eabihf/release/dst210-fw APP_DST-210_V1.0.0.bin
```

`build.py` turns the ELF into the flat image the boot loader takes (from 0x08007000). It refuses an image that would
reach the settings page.

Development tools:

- `cargo test -p dst-core`: unit tests of everything that does not touch the hardware (decoding the multimeter chip,
  FAT, triggers, measurements, spectrum, settings records, user interface logic).
- `cargo run -p dst-sim -- <dir>`: renders the screens to PNG files.
- `emu.py`: runs the real firmware image on an emulated DST-210 (Unicorn) with checks of the peripherals it drives:
  `uv run --no-project --with unicorn python emu.py <image.bin> <scenario> <dir>`. Scenarios are listed at the top
  of the file.

Layout: `core/` is the hardware-independent part (`no_std`), `fw/` the firmware for the device, `sim/` the screen
renderer.

## Hardware notes

What this firmware found out and uses:

- MCU: Artery AT32F403A (Cortex-M4F, 240 MHz), 224 KB SRAM mode.
- Display: 320×240 over the parallel memory bus (EXMC).
- Multimeter: a separate meter chip, connected over UART.
- Oscilloscope: an 8-bit parallel converter on PB0–PB7, clocked from PB8 (TMR4 CH3). Samples go to RAM over DMA: one
  channel at lower rates; at 48 MSa/s four channels in turn, each paced by its own timer gated by TMR4.
- Generator: the MCU's DAC, timed by DMA; the output is read back on PA4.
- External SPI flash W25Q64 (SPI3) with FAT volumes; the user disk is volume 2.
- Flash layout: 0x08000000–0x08005FFF boot loader, 0x08006000 factory settings and calibration (read only here),
  0x08007000 application, 0x0807F800 this firmware's settings (2 KB page).

The firmware writes internal flash only in its settings page, and the external flash only inside the user disk
(0x1000–0x500000).

## Clean-room note

The stock firmware was only studied to learn how the hardware is wired and driven. No code or data from it is in this
repository.

The boot logo ("White Fox", a white fox asleep on a crescent moon) was made for this project by its author:
`assets/logo_source.png`, scaled to the screen as `assets/logo.png`, which `core/build.rs` codes into the firmware.
To use another picture, replace `assets/logo.png` with a 320x240 RGB PNG and rebuild.

## License

GPL-3.0-or-later; see [LICENSE](LICENSE).
