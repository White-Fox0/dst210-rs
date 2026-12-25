# Changelog

## 1.0.0

First public release. Multimeter, oscilloscope, signal generator, files, screenshots, USB transfer and system
settings, as described in the [README](README.md).

Compared with the stock firmware (V0.2.0):

- Oscilloscope: no torn reads at 48 MSa/s (the converter clock edge moved from tick 3 to tick 1 of 5); spectrum
  (FFT); chart-recorder roll down to 20 s/div; saving a capture as CSV; zoom and scroll of a stopped capture; "AUTO
  50%" trigger fallback, and a hint when a Normal or Single trigger level misses the signal.
- Multimeter: logging to CSV at a chosen interval, a full-screen graph with a cursor, zeroing of the test leads in
  continuity mode.
- Generator: frequency in 0.1 Hz steps, exact PWM, linear and logarithmic sweep, presets, the output measured back.
- Files: a browser for text, CSV (as columns or a graph) and screenshots.
- Keys keep their timing however busy the device is; held arrows repeat.
- A boot logo: a white fox asleep on the moon.

## Development versions (0.0.1 – 0.0.40, December 2026)

Each version was flashed and checked on a unit; the details are in the project history. In outline:

- 0.0.1 – 0.0.6: display, keys, power, the multimeter chip, the multimeter screen and graph, continuity buzzer,
  reading the external flash.
- 0.0.7 – 0.0.10: settings kept in flash, USB disk (read only).
- 0.0.11 – 0.0.16: writing files (FAT on the external flash), `SAVED.TXT`, CSV logging, disk repair, the file list
  and deleting files.
- 0.0.17 – 0.0.22: signal generator: waveforms, frequency, amplitude, offset, duty cycle, sweep, presets, output
  measurement.
- 0.0.23 – 0.0.27: oscilloscope: capture at all rates up to 48 MSa/s, factory calibration, triggers, screenshots.
- 0.0.28 – 0.0.29: file viewer.
- 0.0.30 – 0.0.32: measurements, cursors, horizontal shift, zoom of a stopped capture, saving captures, chart
  recorder, focus names on screen.
- 0.0.33 – 0.0.35: arrow repeat, spectrum, keys timed in milliseconds, a faster capture pipeline.
- 0.0.36: themes, power-on instrument, factory reset, oscilloscope settings kept over power off.
- 0.0.37 – 0.0.40: the 48 MSa/s converter clock phase, measured on the unit; spectrum over the full 24 MHz at
  48 MSa/s.
