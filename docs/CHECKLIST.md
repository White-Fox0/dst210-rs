# Release check

One pass over a unit before a release. Key names are the ones printed on the case. *Short*: press and release;
*hold*: about one second.

Set-up: generator output to the oscilloscope input; test leads in the multimeter sockets.

## Start
- [ ] The image flashes through the stock boot loader (MODE + power, copy the file).
- [ ] At power on the logo shows for about three seconds, with the version under it.
- [ ] Settings → Firmware shows the version.
- [ ] Settings kept from the version before (brightness, generator).

## Multimeter (selector knob)
- [ ] DC voltage reads right; ENTER switches DC/AC.
- [ ] Resistance; continuity beeps below 50 Ω; hold ENTER zeroes the leads (REL).
- [ ] Diode, capacitance, frequency, temperature (°C/°F from Settings).
- [ ] mA (and 10 A if a source is at hand).
- [ ] AUTO/LIVE: live-wire detection on and off.
- [ ] RUN/SAVE: HOLD on and off. Hold RUN/SAVE: "SAVED #n" in `SAVED.TXT`.
- [ ] ↑: graph; ← →: cursor; ↓: back. Hold MODE: min/avg/max reset.
- [ ] Hold ↑: logging starts (REC); hold ↑ again: `LOGnnnn.CSV` closed.

## Generator
- [ ] RUN/SAVE switches the output on and off (GEN badge).
- [ ] Every waveform shows on the oscilloscope as drawn on the generator screen.
- [ ] Frequency: ← → in steps; ENTER, then ↑ ↓ ← → by digit; 50 kHz at the top.
- [ ] Amplitude, offset, duty cycle change the output as shown.
- [ ] Sweep (linear and log) runs; a preset applies with ENTER.

## Oscilloscope
- [ ] A 1 kHz square stands still in AUTO; the level off the signal gives "AUTO 50%".
- [ ] NORM and SNGL trigger; SNGL stops after one capture; the edge switches.
- [ ] V/div 10 mV – 10 V; hold ENTER: ×10 (values ten times larger); AUTO/LIVE: AC/DC.
- [ ] Time/div 100 ns – 100 ms: the picture follows; 50 kHz square on 1 µs: clean edges, no spikes.
- [ ] 200 ms – 20 s: ROLL, the trace moves from the right.
- [ ] MEASURE: the eight values are plausible (frequency, Vpp, duty of the generator signal).
- [ ] CURSOR A/B: ΔT, 1/ΔT, ΔV.
- [ ] POSITION: vertical position and horizontal shift.
- [ ] RUN/SAVE stops; then ← → on SCALE zoom the kept capture.
- [ ] Hold RUN/SAVE: "SAVED WAVnnnn.CSV".
- [ ] Hold MODE: spectrum; the peak at the generator frequency; hold MODE again: back.
- [ ] Hold AUTO/LIVE: "SAVED SCRnnnn.BMP".

## Files
- [ ] The list shows the new files with sizes.
- [ ] `SAVED.TXT` opens as text, `LOGnnnn.CSV` and `WAVnnnn.CSV` as graphs (ENTER: columns), `SCRnnnn.BMP` as the
      picture.
- [ ] Hold ENTER on a file, then ENTER: deleted; POWER instead: kept.
- [ ] USB transfer: the disk shows on a computer; a file copies off and opens there.

## Settings and power
- [ ] Brightness, volume, key sound change at once.
- [ ] Theme light: every screen readable; back to dark.
- [ ] Power on in "scope": starts in the oscilloscope; "last used": where it was switched off.
- [ ] Oscilloscope settings (V/div, time/div, trigger) come back after power off.
- [ ] Factory reset: ENTER, "ENTER again", ENTER: settings back as they came; files still there.
- [ ] Storage info opens.
- [ ] Hold power: off. With USB connected while off: the charging screen.
- [ ] Auto power off after the set time (15 min).

## Optional
- [ ] Flash the stock firmware, check it starts, flash this one back: settings and files still there.
