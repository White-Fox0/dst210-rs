"""Runs the real firmware image on an emulated DST-210.
Usage: uv run --no-project --with unicorn python -I emu.py <image.bin> <scenario> <output dir>
Scenarios: use (then restore, which reads the settings page use left), scope, files, gen, usb,
charge, nosram, loader, logo, repair, profile (time follows the code run: how long the main loop takes)."""
import struct, sys, zlib
from unicorn import *
from unicorn.arm_const import *

IMAGE, SCENARIO, OUT = sys.argv[1:4]
STEP = 12000                      # cycles per clock read: 50 us
# 'profile': time follows the code run (about 0.6 cycles a byte of code, a
# panel write 10 cycles), to see how long the main loop takes.
PROFILE = SCENARIO == 'profile'
MS = 240_000
GPIO = {0x40010800: 'A', 0x40010C00: 'B', 0x40011000: 'C', 0x40011400: 'D', 0x40011800: 'E'}
KNOB = {2: ('B13', 'C15'), 3: ('D3', 'C15'), 4: ('A1', 'C15'), 5: ('B13', 'C14'), 6: ('D3', 'C14'),
        7: ('A1', 'C13'), 8: ('A1', 'C14'), 9: ('D3', 'C13'), 10: ('B13', 'C13')}
SEG = [0xEB, 0x0A, 0xAD, 0x8F, 0x4E, 0xC7, 0xE7, 0x8A, 0xEF, 0xCF]


def frame(counts, dec, unit=(0, 0, 0), kind=0):
    b = [0x5A, 0xA5] + [0] * 10
    for i, p in enumerate((1000, 100, 10, 1)):
        s = SEG[abs(counts) // p % 10]
        b[2 + i] |= s & 0xE0
        b[3 + i] |= s & 0x0F
    b[2] |= kind | (8 if abs(counts) >= 10000 else 0) | (16 if counts < 0 else 0)
    b[6] |= unit[0]; b[7] |= unit[1]; b[8] |= unit[2] | (0x80 if dec == 4 else 0)
    if 1 <= dec <= 3:
        b[6 - dec] |= 0x10
    return bytes(b)


class Board:
    def __init__(self):
        self.cyc = 0; self.regs = {}; self.low = set(); self.knob = 2; self.charger = False
        self.fed = None; self.gap = 0; self.commands = []; self.mode = None; self.rx = []
        self.next_frame = 200; self.lcd = [0] * 76800; self.pos = 0; self.cmd = 0; self.frames = 0
        self.pulse = False
        # Internal flash settings page 0x0807F800..0x08080000; the rest of the
        # 4 KB block must never be written or erased.
        self.page = bytearray(b'\xFF' * 0x1000); self.flash_ops = []
        # External SPI flash: 8 MB with two FAT12 volumes laid out like the
        # factory ones (1 reserved sector, 2 FATs, 512 root entries, 4 KB sectors).
        self.flash = bytearray(b'\xFF' * (8 << 20)); self.spi = None; self.spi_cmds = []
        self.wel = False; self.spi_writes = []; self.merged = 0; self.held = None; self.cs_up = 0
        self.dma_size = {}; self.scope_t0 = 0; self.captures = 0
        for base, sectors, label, names in ((0, 1280, b'DST-210    ', [b'LOGO       ']),
                                            (0x500000, 768, b'SYSTEM     ', [b'FONT    BIN'])):
            img = bytearray(6 * 4096 + 4096)
            bs = img; bs[0:3] = b'\xEB\x3C\x90'; bs[11:13] = (4096).to_bytes(2, 'little'); bs[13] = 1
            bs[14:16] = (1).to_bytes(2, 'little'); bs[16] = 2; bs[17:19] = (512).to_bytes(2, 'little')
            bs[19:21] = sectors.to_bytes(2, 'little'); bs[21] = 0xF8; bs[22:24] = (1).to_bytes(2, 'little')
            bs[510:512] = b'\x55\xAA'
            for k in (1, 2):
                img[k * 4096:k * 4096 + 6] = b'\xF8\xFF\xFF\xFF\x0F\x00'   # cluster 2 taken
            root = 3 * 4096
            e = bytearray(32); e[:11] = label; e[11] = 8; img[root:root + 32] = e
            for i, n in enumerate(names):
                e = bytearray(32); e[:11] = n; e[11] = 0x10 if base == 0 else 0x20; e[26:28] = (2).to_bytes(2, 'little')
                if base: e[28:32] = (4321).to_bytes(4, 'little')
                img[root + 32 * (i + 1):root + 32 * (i + 2)] = e
            if base == 0:
                # LOGO/ at cluster 2 holds LOGO.BMP: clusters 3..6, 3 x 4 KB + 10 bytes.
                img += bytes(4096 * 5)
                d = 7 * 4096; img[d:d + 11] = b'.          '; img[d + 11] = 0x10
                img[d + 26:d + 28] = (2).to_bytes(2, 'little'); img[d + 32:d + 43] = b'..         '; img[d + 43] = 0x10
                e = bytearray(32); e[:11] = b'LOGO    BMP'; e[11] = 0x20; e[26:28] = (3).to_bytes(2, 'little')
                e[28:32] = (3 * 4096 + 10).to_bytes(4, 'little'); img[d + 64:d + 96] = e
                for k in range(4): img[(8 + k) * 4096:(9 + k) * 4096] = bytes([0x40 + k]) * 4096
                for fat in (4096, 8192):
                    img[fat:fat + 9] = b'\xF8\xFF\xFF\xFF\x4F\x00\x05\x60\x00'; img[fat + 9:fat + 11] = b'\xFF\x0F'
                    # entries: 2=FFF 3=4 4=5 5=6 6=FFF
            for o in range(4096 * 3, 4096 * 6): pass
            # Free sectors of a freshly formatted disk read as zeros only where written.
            self.flash[base:base + len(img)] = img
        self.boot = bytes(self.flash[:4096])
        self.log = []; self.power = []; self.beep = 0; self.mv = 3900; self.reset = False
        self.next_byte = 0; self.end = 0

    def ms(self): return self.cyc / MS

    # --- pins
    def output(self, pin):
        port = next(k for k, v in GPIO.items() if v == pin[0]); n = int(pin[1:])
        cfg = self.regs.get(port + n // 8 * 4, 0x44444444) >> (n % 8 * 4) & 0xF
        return (self.regs.get(port + 0xC, 0) >> n & 1) if cfg in (1, 2, 3) else None

    def level(self, pin):
        out = self.output(pin)
        if out is not None: return out
        if pin in self.low: return 0
        if pin == 'E2': return 0 if self.charger else 1
        if pin == 'A15' and self.knob == 1: return 0
        for a, b in [KNOB[self.knob]] if self.knob in KNOB else []:
            other = b if pin == a else a if pin == b else None
            if other and self.output(other) == 0: return 0
        return 1

    def advance(self):
        self.cyc += STEP; self.chip()
        if self.ms() >= self.end: uc.emu_stop()

    # --- multimeter chip
    def chip(self):
        t = self.ms()
        # Continuity: the chip pulses PA8; EXINT line 8 must catch rising edges.
        r = self.regs.get
        if (self.pulse and r(0x40010010, 0) & 0xF == 0 and r(0x40010400, 0) & 0x100
                and r(0x40010408, 0) & 0x100 and r(0x40010804, 0) & 0xF == 8):
            self.regs[0x40010414] = r(0x40010414, 0) | 0x100
        if t >= self.next_frame:
            self.next_frame += 330
            self.rx += {0x0C: frame(12345, 3, kind=2), 0x17: frame(27, 2),
                        0x0D: frame(2301, 1, kind=1)}.get(self.mode, frame(0, 0))
        # Receive DMA: DMA1 channel 6, routed by flexible mapping (USART1_RX = 25).
        sel = r(0x400200A4, 0)
        if self.rx and t >= self.next_byte and r(0x4002006C, 0) & 1 and sel >> 24 & 1 and sel >> 8 & 0xFF == 25:
            self.next_byte = t + 1.04
            # Circular DMA: the count runs down from the length set at start.
            size = self.dma_len = getattr(self, 'dma_len', 0) or self.regs[0x40020070]
            left = self.regs[0x40020070]
            uc.mem_write(self.regs[0x40020078] + size - left, bytes([self.rx.pop(0)]))
            self.regs[0x40020070] = left - 1 or size

    # --- bus
    def read(self, a):
        if a in (0xE0001004,):
            if PROFILE:
                self.cyc += 1; self.chip()
                if self.ms() >= self.end: uc.emu_stop()
            else:
                self.advance()
            return int(self.cyc) & 0xFFFFFFFF
        base = a & ~0x3FF
        if base in GPIO and a - base == 8:
            if base == 0x40011400: self.dreads = getattr(self, 'dreads', 0) + 1
            return sum(self.level(GPIO[base] + str(n)) << n for n in range(16))
        v = self.regs.get(a, 0)
        if a == 0x40021000: v |= (v & 1) << 1 | (v & 1 << 16) << 1 | (v & 1 << 24) << 1
        if a == 0x40021004: v = v & ~0xC | (v & 3) << 2
        if a == 0x40012400: v = 2
        # The ADC converts without pause: the first result after a channel
        # change is still the old channel's.
        ch = 0
        if a == 0x4001244C:
            ch = getattr(self, 'adc_stale', None)
            ch, self.adc_stale = self.regs.get(0x40012434, 0) & 0x1F if ch is None else ch, None
        if a == 0x4001244C and ch != 4: v = self.mv * 4096 // 6600
        if a == 0x4001244C and ch == 4:
            v = self.dac_at(self.cyc)
        if a == 0x40020084 and self.regs.get(0x40000800, 0) & 1 and self.regs.get(0x40020080, 0) & 1:
            # The single DMA while TMR4 runs (chart recorder reads it live):
            # the samples so far written, the count left as it stands.
            r = self.regs.get
            tick = (r(0x40000828, 0) + 1) * (r(0x4000082C, 0) + 1)
            n = int((self.cyc - self.scope_t0) // tick)
            size = self.dma_size.get(0x40020080) or r(0x40020084)
            t0, done = getattr(self, 'live', (None, 0))
            done = done if t0 == self.scope_t0 else 0
            base = r(0x4002008C)
            for m in range(max(done, n - size), n):
                uc.mem_write(base + m % size, bytes([self.scope_code(self.scope_t0 + (m + 1) * tick)]))
            self.live = (self.scope_t0, n)
            v = size - n % size if n % size else size
        if a == 0x40012408: v &= ~0xC
        if a == 0x40013800: v = 0xC0
        if a == 0x40003C08: v = 3
        if a == 0x40005C44 and any(self.regs.get(0x40005C00 + 4 * i, 0) & 0x8080 for i in range(8)): v |= 0x8000
        return v

    def dac_at(self, cyc):
        """PA4: the DAC output at a time, stepped through the table by TMR6."""
        r = self.regs.get
        if r(0x40001000, 0) & 1 and r(0x40020430, 0) & 1 and r(0x4000100C, 0) & 0x100 and r(0x40020444, 0) & 1:
            # Exact square: DMA2 ch4 reloads the timer with each level's length.
            psc = r(0x40001028, 0) + 1
            segs = [psc * (a + 1) for a in memoryview(bytes(uc.mem_read(r(0x40020450), 4))).cast('H')]
            i = 0 if cyc % sum(segs) < segs[0] else 1
            return int.from_bytes(uc.mem_read(r(0x4002043C) + 2 * i, 2), 'little')
        if r(0x40001000, 0) & 1 and r(0x40020430, 0) & 1:
            n = r(0x40020434); rate = 240e6 / ((r(0x40001028, 0) + 1) * (r(0x4000102C, 0) + 1))
            i = int(cyc / 240e6 * rate) % n
            return int.from_bytes(uc.mem_read(r(0x4002043C) + 2 * i, 2), 'little')
        return r(0x40007408, 0) & 0xFFF

    # --- oscilloscope: the generator's output looped into the input
    RELAYS = [(1,0,0,0), (1,1,0,0), (1,1,1,0), (1,0,0,1), (1,1,0,1), (0,0,0,0), (0,1,0,0), (0,0,1,0), (0,0,0,1), (0,1,0,1)]
    MV_DIV = [10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000]

    def scope_code(self, cyc):
        c, e = self.regs.get(0x4001100C, 0), self.regs.get(0x4001180C, 0)
        pins = (c >> 4 & 1, e >> 4 & 1, e >> 5 & 1, e >> 6 & 1)
        mv_div = self.MV_DIV[self.RELAYS.index(pins)] if pins in self.RELAYS else 1000
        volts = (self.dac_at(cyc) - 20) / 4075 * 3.0
        return max(0, min(255, round(128 + volts * 1000 * 25 / mv_div)))

    def scope_fill(self):
        """At TMR4's stop: what the DMA channels took since its start."""
        r = self.regs.get
        self.armed = dict(self.regs)
        tick = (r(0x40000828, 0) + 1) * (r(0x4000082C, 0) + 1)
        n = int((self.cyc - self.scope_t0) // tick)
        if r(0x40020080, 0) & 1:
            chans = [(0x40020080, 0, 1)]
        elif r(0x40020030, 0) & 1:
            # Ring s takes the turn after ring s-1; TMR8's ring 3 goes first.
            chans = [(0x40020030, 1, 4), (0x4002041C, 2, 4), (0x40020058, 3, 4), (0x40020408, 0, 4)]
        else:
            return
        for ccr, ph, step in chans:
            size = self.dma_size.get(ccr) or r(ccr + 4)
            count = len(range(ph, n, step))
            if not count: continue
            mem = bytearray(uc.mem_read(r(ccr + 0xC), size))
            for m in range(max(0, count - size), count):
                mem[m % size] = self.scope_code(self.scope_t0 + (ph + m * step + 1) * tick)
            uc.mem_write(r(ccr + 0xC), bytes(mem))
            self.regs[ccr + 4] = size - count % size if count % size else size
        self.captures += 1

    def write(self, a, v):
        base = a & ~0x3FF
        if base == 0x40022000:
            assert a in (0x40022004, 0x4002200C, 0x40022010, 0x40022014), f'flash register {a:#x}={v:#x}'
            if a == 0x40022010 and v & 0x40:
                at = self.regs.get(0x40022014, 0)
                assert v & 2 and at == 0x0807F800, f'erase outside the settings page: {at:#x}'
                self.page[0x800:] = b'\xFF' * 0x800; self.flash_ops.append('erase')
        if base in GPIO and a - base in (0x10, 0x14):
            o = base + 0xC; old = self.regs.get(o, 0)
            self.regs[o] = old | v if a - base == 0x10 else old & ~v
            if base == 0x40010800 and v & 8: self.power.append((round(self.ms()), a - base == 0x10))
            if base == 0x40011400 and v & 4:
                # The chip sees a deselect only when chip select stays high
                # long enough (50 ns); otherwise the next command merges into
                # this one, and a merged command does nothing.
                if a - base == 0x10:
                    self.held = self.spi; self.spi = None; self.cs_up = self.cyc
                else:
                    held = getattr(self, 'held', None)
                    if held and held[0] in (0x06, 0x20, 0x02) and self.cyc - self.cs_up < 12:
                        self.spi = held; self.merged += 1
                    else:
                        if held: self.spi = held; self.spi_done()
                        self.spi = []
                    self.held = None
            return
        if 0x40005C00 <= a < 0x40005C20:
            # Endpoint register: STAT/DTOG toggle on 1, CTR cleared by 0, SETUP read only.
            old = self.regs.get(a, 0); t = 0x7070
            self.regs[a] = (v & 0x070F) | ((old ^ v) & t) | (old & 0x0800) | (old & v & 0x8080); return
        if a == 0x40005C44:
            self.regs[a] = self.regs.get(a, 0) & v; return
        if a == 0x40003C0C:
            assert self.spi is not None, 'SPI byte without chip select'
            self.spi.append(v & 0xFF); i = len(self.spi) - 1; cmd = self.spi[0]
            if i == 0: self.spi_cmds.append(cmd)
            r = 0xFF
            if cmd == 0x9F and 1 <= i <= 3: r = (0xEF, 0x40, 0x17)[i - 1]
            if cmd == 0x03 and i >= 4:
                addr = self.spi[1] << 16 | self.spi[2] << 8 | self.spi[3]; r = self.flash[(addr + i - 4) % len(self.flash)]
            if cmd == 0x05 and i >= 1: r = 2 if self.wel else 0
            if cmd == 0x02 and i >= 4:
                addr = self.spi[1] << 16 | self.spi[2] << 8 | self.spi[3]; at = addr + i - 4
                assert self.wel, 'page program without write enable'
                assert 0x1000 <= addr < 0x500000, f'program outside disk 2 data: {addr:#x}'
                assert at // 256 == addr // 256, f'page program wraps: {addr:#x}+{i - 4}'
                self.flash[at] &= v & 0xFF
            self.regs[a] = r; return
        if a == 0x40010414:
            self.regs[a] = self.regs.get(a, 0) & ~v; return
        if a == 0x40012434 and (v ^ self.regs.get(a, 0)) & 0x1F:
            self.adc_stale = self.regs.get(a, 0) & 0x1F
        if a == 0x40000800:
            old = self.regs.get(a, 0)
            if v & 1 and not old & 1: self.scope_t0 = self.cyc
            if old & 1 and not v & 1: self.scope_fill()
        if a in (0x40020030, 0x40020058, 0x40020080, 0x40020408, 0x4002041C) and v & 1:
            self.dma_size[a] = self.regs.get(a + 4, 0)
        self.regs[a] = v
        if a == 0x40003000 and v == 0xAAAA:
            if self.fed is not None: self.gap = max(self.gap, self.ms() - self.fed)
            self.fed = self.ms(); self.advance()
        if a == 0x40020044 and v & 1:
            c = bytes(uc.mem_read(self.regs[0x40020050], self.regs[0x40020048]))
            self.commands.append((round(self.ms()), c.hex()))
            assert c[0] == 0xAA and c[1] == 0x55 and c[2] == 5 and c[9] == c[2] + c[3], c.hex()
            self.mode = c[3]
            self.rx += bytes([0xAA, 0x55, 5, c[3], 0, 0, 0, 0xAA, 0, 0])
        if a == 0x40015434 and v: self.beep += 1
        if a == 0xE000ED0C and v & 4: self.reset = True; uc.emu_stop()

    def spi_done(self):
        """Chip select released: commands take effect."""
        cmd = self.spi[0]; n = len(self.spi)
        if cmd == 0x06:
            if n == 1: self.wel = True
        elif cmd == 0x20 and n != 4: pass
        elif cmd == 0x20:
            addr = self.spi[1] << 16 | self.spi[2] << 8 | self.spi[3]
            assert self.wel, 'erase without write enable'
            assert addr % 4096 == 0 and 0x1000 <= addr < 0x500000, f'erase outside disk 2 data: {addr:#x}'
            self.flash[addr:addr + 4096] = b'\xFF' * 4096; self.wel = False; self.spi_writes.append(('erase', addr))
        elif cmd == 0x02:
            self.wel = False; self.spi_writes.append(('program', self.spi[1] << 16 | self.spi[2] << 8 | self.spi[3]))
        elif cmd not in (0x03, 0x05, 0x9F):
            raise AssertionError(f'unexpected flash command {cmd:#x}')

    def page_read(self, o, size):
        return int.from_bytes(self.page[o:o + size], 'little')

    def page_write(self, o, size, v):
        a = 0x0807F000 + o
        assert 0x0807F800 <= a and a + size <= 0x08080000, f'flash write outside the settings page: {a:#x}'
        assert size == 2 and self.regs.get(0x40022010, 0) & 1, 'flash write without half-word programming'
        assert self.page[o:o + 2] == b'\xFF\xFF', f'flash write over unerased data at {a:#x}'
        self.page[o:o + 2] = v.to_bytes(2, 'little'); self.flash_ops.append('write')

    def bus(self, a, v):
        if a == 0x6001FFFE:
            if self.cmd == 0x2C and self.pos: self.frames += 1
            self.cmd = v; self.pos = 0
        elif a == 0x60020000 and self.cmd == 0x2C:
            assert self.pos < 76800, 'too many pixels'
            self.lcd[self.pos] = v; self.pos += 1

    def pwm_high(self, t):
        """Share of time the timer's channel 1 pin is high."""
        arr = self.regs.get(t + 0x2C, 0) + 1; ccr = min(self.regs.get(t + 0x34, 0), arr)
        assert self.regs.get(t + 0x18, 0) & 0x70 == 0x70, 'expected PWM mode B'
        high = (arr - ccr) / arr
        return 1 - high if self.regs.get(t + 0x20, 0) & 2 else high

    def shot(self, name):
        raw = b''.join(b'\0' + b''.join(bytes((p >> 11 << 3, (p >> 5 & 63) << 2, (p & 31) << 3))
                       for p in self.lcd[y * 320:y * 320 + 320]) for y in range(240))
        chunk = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
        open(f'{OUT}/{name}.png', 'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack(
            '>2I5B', 320, 240, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))


uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M4)
img = open(IMAGE, 'rb').read()
uc.mem_map(0x08000000, 0x7F000, UC_PROT_READ | UC_PROT_EXEC)   # any write faults
uc.mem_map(0x08080000, 0x80000, UC_PROT_READ | UC_PROT_EXEC)
uc.mem_write(0x08007000, img)
RAM = 0x18000 if SCENARIO == 'nosram' else 0x38000
uc.mem_map(0x20000000, RAM)
# Paint the 64 KB of data and stack, to find how deep the stack went.
uc.mem_write(0x20000000, b'\xA5' * 0x10000)
uc.mem_write(0x20000000, b'\xA5' * RAM)
uc.mem_map(0x1FFFF000, 0x1000)
uc.mem_write(0x1FFFF810, b'\xFF' if SCENARIO == 'nosram' else b'\xFE')
uc.mem_write(0x1FFFF7E0, (1024).to_bytes(2, 'little'))
b = Board()
PAGE_FILE = f'{OUT}/emu_settings_page.bin'
if SCENARIO == 'restore':
    b.page[:] = open(PAGE_FILE, 'rb').read()
uc.mmio_map(0x0807F000, 0x1000, lambda u, o, s, d: b.page_read(o, s), None,
            lambda u, o, s, v, d: b.page_write(o, s, v), None)
for base, size in ((0x40000000, 0x30000), (0xA0000000, 0x1000), (0xE0000000, 0x10000)):
    uc.mmio_map(base, size, lambda u, o, s, d: b.read(d + o), base, lambda u, o, s, v, d: b.write(d + o, v), base)
uc.mmio_map(0x6001F000, 0x2000, lambda *a: 0, None, lambda u, o, s, v, d: b.bus(0x6001F000 + o, v), None)
if PROFILE:
    HEAT = {}
    def on_block(u, addr, size, d):
        b.cyc += size * 0.6
        if getattr(b, 'heat', False): HEAT[addr] = HEAT.get(addr, 0) + size * 0.6
        if b.ms() >= b.end: u.emu_stop()
    uc.hook_add(UC_HOOK_BLOCK, on_block)
    import os
    COPIES = {}
    if os.environ.get('DST_MEMCPY'):
        def on_copy(u, addr, size, d):
            if getattr(b, 'heat', False):
                k = (u.reg_read(UC_ARM_REG_LR) & ~1, u.reg_read(UC_ARM_REG_R2))
                COPIES[k] = COPIES.get(k, 0) + 1
        at = int(os.environ['DST_MEMCPY'], 16)
        uc.hook_add(UC_HOOK_CODE, on_copy, begin=at, end=at)
    bus = b.bus
    def bus_cost(a, v):
        b.cyc += 10; bus(a, v)
    b.bus = bus_cost
uc.reg_write(UC_ARM_REG_C1_C0_2, 0xF << 20)
uc.reg_write(UC_ARM_REG_FPEXC, 1 << 30)
sp, pc = struct.unpack_from('<2I', img)
uc.reg_write(UC_ARM_REG_SP, sp)
state = [pc]


def run(ms):
    """Runs for `ms` of device time."""
    b.end = b.ms() + ms
    while b.ms() < b.end and not b.reset:
        try:
            uc.emu_start(state[0] | 1, 0xFFFFFFFF)
        except UcError as e:
            sys.exit(f'FAULT {e} at pc={uc.reg_read(UC_ARM_REG_PC):#x} lr={uc.reg_read(UC_ARM_REG_LR):#x} t={b.ms():.0f} ms')
        state[0] = uc.reg_read(UC_ARM_REG_PC)


def key(pin, ms):
    b.low.add(pin); run(ms); b.low.discard(pin); run(60)


def power_on():
    """Power key, then RUN/SAVE to skip the logo (that press does nothing else)."""
    b.low.add('A6'); run(400); b.low.discard('A6'); run(300); key('B15', 80)


def press(*pins):
    for p in pins: key(p, 80)


def to_settings(row):
    """Menu (power), down to Settings, ENTER, down to `row`."""
    key('A6', 100); press('C9', 'C9', 'C9', 'C9', 'D13', *['C9'] * row)


def to_usb():
    """Menu (power), down to Files, ENTER, ENTER on its first row: USB transfer."""
    key('A6', 100); press('C9', 'C9', 'C9', 'D13'); run(200); press('D13')


def fat_free():
    """Free clusters of disk 2 by FAT copy 1."""
    f = b.flash; fat = f[4096:8192]; n = int.from_bytes(f[19:21], 'little') - 7
    def ent(c):
        w = int.from_bytes(fat[c + c // 2:c + c // 2 + 2], 'little'); return w >> 4 if c & 1 else w & 0xFFF
    return sum(ent(c) == 0 for c in range(2, n + 2))


def fat_file(path):
    """Independent FAT12 reader for disk 2: bytes of DIR/NAME, or None."""
    f = b.flash; bps = int.from_bytes(f[11:13], 'little'); res = int.from_bytes(f[14:16], 'little')
    nf = f[16]; fs = int.from_bytes(f[22:24], 'little'); roots = int.from_bytes(f[17:19], 'little')
    fat = f[res * bps:(res + fs) * bps]; assert fat == f[(res + fs) * bps:(res + 2 * fs) * bps], 'FAT copies differ'
    root = (res + nf * fs) * bps; data = root + roots * 32
    def nxt(c):
        w = int.from_bytes(fat[c + c // 2:c + c // 2 + 2], 'little'); return w >> 4 if c & 1 else w & 0xFFF
    def chain(c):
        out = b''; seen = 0
        while 2 <= c < 0xFF8:
            out += bytes(f[data + (c - 2) * bps:data + (c - 1) * bps]); c = nxt(c); seen += 1; assert seen < 2000
        return out
    def find(blob, name):
        for i in range(0, len(blob), 32):
            e = blob[i:i + 32]
            if e[0] == 0: return None
            if e[:11] == name: return int.from_bytes(e[26:28], 'little'), int.from_bytes(e[28:32], 'little'), e[11]
    d = find(bytes(f[root:data]), path[0])
    if not d: return None
    sub = find(chain(d[0]), path[1])
    if not sub: return None
    return chain(sub[0])[:sub[1]]


def check(what, ok):
    print('ok  ' if ok else 'FAIL', what); results.append(ok)


results = []
codes = lambda: [c[6:8] for _, c in b.commands]
if SCENARIO == 'use':
    power_on(); run(1300)
    check('power latched before anything else', b.power and b.power[0] == (0, True))
    check('knob 2 selects DC voltage once', codes() == ['0c'])
    check('backlight on at 80 %', abs(b.pwm_high(0x40014C00) - 0.8) < 0.02)
    check('buzzer quiet', b.pwm_high(0x40015400) == 0)
    b.shot('emu_voltage')
    key('D13', 80); run(900)
    check('ENTER selects AC voltage', codes()[-1] == '0d')
    key('D13', 900); run(300)
    check('long ENTER sends nothing', len(b.commands) == 2)
    b.knob = 4; run(1200)
    check('knob 4 selects continuity', codes()[-1] == '17')
    check('buzzer sounds below 50 ohm', b.beep > 0 and 0 < b.pwm_high(0x40015400) < 0.5)
    key('D13', 900); run(500); b.shot('emu_continuity')
    b.pulse = True; run(200)
    check('chip beep signal sounds the buzzer', 0 < b.pwm_high(0x40015400) < 0.5)
    b.pulse = False; run(200)
    check('buzzer stops with the chip signal', b.pwm_high(0x40015400) == 0)
    b.knob = 2; run(900)
    pullup_off = lambda: b.regs.get(0x40005C60, 0) & 2 != 0
    check('USB invisible to the host by default', pullup_off())
    to_usb(); run(300); b.shot('emu_usb')
    check('USB transfer connects (D+ pull-up on)', not pullup_off())
    key('A6', 100); run(100)
    check('leaving the USB screen disconnects', pullup_off())
    key('A6', 100); key('A6', 100); run(100)
    to_settings(0)
    key('C7', 80); key('C7', 80); run(200); b.shot('emu_settings')
    check('settings: brightness down to 60 %', abs(b.pwm_high(0x40014C00) - 0.6) < 0.02)
    check('settings not written while still on the screen', not b.flash_ops)
    # Theme light; power on in the scope; down to the storage screen.
    for _ in range(6): key('C9', 80)
    key('C8', 80); key('C9', 80); key('C8', 80); key('C8', 80); key('C9', 80); run(200)
    b.shot('emu_settings_light')
    check('light theme: the background turns white-ish', b.lcd[320 * 120 + 5] == 0xFFDE)
    key('D13', 80); run(300); b.shot('emu_storage')
    check('storage: flash read, only read commands (9F, 03)',
          0x03 in b.spi_cmds and set(b.spi_cmds) <= {0x9F, 0x03})
    print('     flash commands:', sorted(set(b.spi_cmds)), len(b.spi_cmds))
    key('A6', 100); key('A6', 100); key('A6', 100); run(200)
    check('settings saved once on leaving: 16 half-words, no erase', b.flash_ops == ['write'] * 16)
    open(PAGE_FILE, 'wb').write(b.page)
    check('frames reach the panel', b.frames > 8)
    check('watchdog never waits over 500 ms', b.gap < 500)
    print('     longest watchdog gap, ms:', round(b.gap, 1), ' commands:', b.commands)
    check('still powered', len(b.power) == 1)
    b.low.add('A6'); run(1000)
    check('long power key releases the latch', b.power[-1][1] is False)
elif SCENARIO == 'usb':
    # Host: bus reset, then GET_DESCRIPTOR(device) as a SETUP packet in the
    # chip's packet memory (16-bit half-words, one per 32-bit word).
    pma = lambda off: 0x40006000 + off * 2
    power_on(); run(1300)
    to_usb(); run(100)
    check('USB disk screen connects', b.regs.get(0x40005C60, 0) & 2 == 0)
    b.regs[0x40005C44] = b.regs.get(0x40005C44, 0) | 0x400; run(30)
    ep0 = b.regs.get(0x40005C00, 0); table = b.regs.get(0x40005C50, 0)
    check('bus reset: EP0 control, ready to receive', ep0 >> 9 & 3 == 1 and ep0 >> 12 & 3 == 3)
    rx = b.regs.get(pma(table + 4), 0)
    for i, w in enumerate((0x0680, 0x0100, 0x0000, 0x0040)):
        b.regs[pma(rx + 2 * i)] = w
    b.regs[pma(table + 6)] = (b.regs.get(pma(table + 6), 0) & 0xFC00) | 8
    b.regs[0x40005C00] |= 0x8800; run(30)
    ep0 = b.regs.get(0x40005C00, 0)
    tx, n = b.regs.get(pma(table), 0), b.regs.get(pma(table + 2), 0) & 0x3FF
    data = b''.join(b.regs.get(pma(tx + 2 * i), 0).to_bytes(2, 'little') for i in range((n + 1) // 2))[:n]
    print('     EP0R', hex(ep0), 'reply', data.hex())
    check('device descriptor sent (18 bytes, 12 01, VID 1209)', ep0 >> 4 & 3 == 3 and n == 18
          and data[:2] == b'\x12\x01' and data[8:10] == b'\x09\x12')
elif SCENARIO == 'files':
    power_on(); run(1300)
    free0 = fat_free()
    D = b'DST210RS   '
    key('B15', 900); run(300)
    saved = fat_file((D, b'SAVED   TXT')) or b''
    print('     SAVED.TXT:', saved[:100])
    check('long RUN: SAVED.TXT line #1 with the reading', len(saved) == 102 and saved.startswith(b'0001  ')
          and b'VOLTAGE DC' in saved and b'12.345 V' in saved and saved.endswith(b'\r\n'))
    key('C6', 900); run(4200); b.shot('emu_recording'); key('C6', 900); run(300)
    log = fat_file((D, b'LOG0001 CSV')) or b''
    rows = log.split(b'\r\n')
    print('     LOG0001.CSV:', log[:120])
    check('long UP twice: LOG0001.CSV, header and rows each second', rows[0] == b'time_s,value,unit,mode'
          and 4 <= len(rows) - 2 <= 7 and rows[1].startswith(b'0.') and rows[1].endswith(b',12.345,V,DC') and rows[2].startswith(b'1.'))
    key('B15', 900); run(300)
    saved = fat_file((D, b'SAVED   TXT')) or b''
    check('second save is line #2', len(saved) == 204 and saved[102:106] == b'0002')
    check('boot sector untouched, other files intact', bytes(b.flash[:4096]) == b.boot
          and fat_file((b'LOGO       ', b'LOGO    BMP')) == bytes([0x40]) * 4096 + bytes([0x41]) * 4096 + bytes([0x42]) * 4096 + bytes([0x43]) * 10)
    key('C6', 900); run(1500)
    to_usb(); run(300); b.shot('emu_usb_confirm')
    check('USB transfer while recording asks first', b.regs.get(0x40005C60, 0) & 2 != 0)
    key('D13', 80); run(500)
    log2 = fat_file((D, b'LOG0002 CSV')) or b''
    check('ENTER stops the log, then connects', b.regs.get(0x40005C60, 0) & 2 == 0 and log2.count(b'\r\n') >= 2)
    print('     flash writes:', len(b.spi_writes), 'erases:', sum(1 for w in b.spi_writes if w[0] == 'erase'))
    key('A6', 100); run(400); b.shot('emu_files')
    check('POWER from USB: files screen, disconnected', b.regs.get(0x40005C60, 0) & 2 != 0)
    key('D12', 900); run(4000)
    check('long LIVE on the files screen: SCR0001.BMP', len(fat_file((D, b'SCR0001 BMP')) or b'') == 153666)
    # Newest first: SCR0001, LOG0002, LOG0001, SAVED.TXT, then "delete all".
    writes = len(b.spi_writes)
    press('C9', 'D13'); run(1500); b.shot('emu_view_picture')
    press('A6'); run(300)
    press('C9', 'D13'); run(800); b.shot('emu_view_graph')
    press('D13'); run(800); b.shot('emu_view_log_text')
    press('A6'); run(300)
    check('opening files writes nothing', len(b.spi_writes) == writes)
    press('C9'); key('D13', 900); run(100); b.shot('emu_files_ask')
    check('held ENTER only asks', fat_file((D, b'LOG0001 CSV')) is not None)
    press('D13'); run(600)
    check('ENTER then deletes LOG0001.CSV, others stay', fat_file((D, b'LOG0001 CSV')) is None
          and fat_file((D, b'LOG0002 CSV')) and len(fat_file((D, b'SAVED   TXT')) or b'') == 204)
    # The cursor stays on the row: now SAVED.TXT.
    press('D13'); run(800); b.shot('emu_view_text')
    press('A6'); run(300)
    press('C9', 'D13', 'D13'); run(1500); b.shot('emu_files_empty')
    check('delete all: no files left, space given back (folder stays)',
          all(fat_file((D, n)) is None for n in (b'LOG0002 CSV', b'SAVED   TXT', b'SCR0001 BMP')) and fat_free() == free0 - 1)
    check('chip select high long enough after every write command', b.merged == 0)
elif SCENARIO == 'repair':
    power_on(); run(1300)
    good = bytes(b.flash[0x1000:0x3000]); logo = fat_file((b'LOGO       ', b'LOGO    BMP'))
    check('emulator image: LOGO.BMP readable through the FAT', logo is not None and len(logo) == 3 * 4096 + 10)
    b.flash[0x1000:0x3000] = b'\xFF' * 0x2000
    key('B15', 900); run(300)
    check('blank FAT: save refused, nothing written', not b.spi_writes)
    to_settings(8); key('D13', 80); run(300); b.shot('emu_storage_blank')
    key('D13', 80); run(500)
    check('ENTER rebuilds the blank FAT from the folders', bytes(b.flash[0x1000:0x3000]) == good)
    b.flash[0x1000:0x2000] = b'\xFF' * 0x1000
    key('A6', 100); key('D13', 80); run(300); b.shot('emu_storage_copy')
    key('D13', 80); run(500)
    check('ENTER restores FAT copy 1 from copy 2', bytes(b.flash[0x1000:0x3000]) == good)
    key('A6', 100); key('A6', 100); key('A6', 100); run(200)
    key('B15', 900); run(300)
    saved = fat_file((b'DST210RS   ', b'SAVED   TXT')) or b''
    check('after the repair: save works, LOGO.BMP intact', saved.startswith(b'0001  ')
          and fat_file((b'LOGO       ', b'LOGO    BMP')) == logo)
elif SCENARIO == 'gen':
    power_on(); run(1300)
    r = lambda a: b.regs.get(a, 0)
    def out():
        n = r(0x40020434); psc, arr = r(0x40001028), r(0x4000102C)
        f = 240e6 / ((psc + 1) * (arr + 1) * n) if n else 0
        t = list(memoryview(bytes(uc.mem_read(r(0x4002043C), 2 * n))).cast('H')) if n else []
        return f, t
    key('B14', 80); key('B14', 80); run(300); b.shot('emu_gen_off')
    check('DAC2 (PA5) at the factory reference level 0xF46 from the start',
          r(0x40007414) == 0xF46 and r(0x40007400) >> 16 == 0x3F and r(0x40010800) >> 20 & 0xF == 0)
    check('generator screen: output held at 0 V, timer off',
          r(0x40007408) & 0xFFF == 0 and r(0x40007400) & 0xFFFF == 0x3B and r(0x40001000) & 1 == 0)
    key('B15', 80); run(200); b.shot('emu_gen_on')
    f, t = out()
    check('RUN: DMA2 ch3 circular to the DAC, request 5, DAC on TMR6', r(0x40020430) == 0x6B1
          and r(0x40020438) == 0x40007408 and r(0x400204A0) >> 16 & 0xFF == 5 and r(0x400204A4) >> 24 & 1
          and r(0x40007400) == 0x3F1007 and r(0x40001004) == 0x20 and r(0x40001000) & 0x81 == 0x81)
    print(f'     {f:.4f} Hz, {len(t)} points, {min(t)}..{max(t)}')
    check('1 kHz sine, 20..4095', abs(f - 1000) < 0.01 and min(t) == 20 and max(t) == 4095)
    run(2500); b.shot('emu_gen_measured')
    def pwm():
        psc = r(0x40001028) + 1
        hi, lo = memoryview(bytes(uc.mem_read(r(0x40020450), 4))).cast('H')
        return 240e6 / (psc * (hi + lo + 2)), psc * (hi + 1) / 240e6
    key('C8', 80); run(200)
    f, t = out(); fp, high = pwm()
    check('RIGHT: square by exact PWM: DMA2 ch4 reloads TMR6 (request 95), levels 3.0/0 V',
          r(0x40020444) == 0x6B1 and r(0x4002044C) == 0x4000102C and r(0x40020448) == 2
          and r(0x400204A0) >> 24 == 95 and r(0x4000100C) & 0x100 and t == [4095, 20])
    print(f'     square: {fp:.4f} Hz, high {high * 1e3:.6f} ms')
    check('square 1 kHz, 50 %', abs(fp - 1000) < 1e-6 and abs(high - 0.5e-3) < 1e-9)
    for _ in range(8): key('C9', 80)
    for _ in range(3): key('C8', 80)
    key('D13', 80); run(3500); b.shot('emu_gen_servo')
    fp, high = pwm()
    print(f'     servo: {fp:.6f} Hz, high {high * 1e3:.6f} ms')
    check('servo preset: 50 Hz, 1.5 ms high, exact', abs(fp - 50) < 1e-6 and abs(high - 1.5e-3) < 1e-9)
    for _ in range(3): key('C6', 80)
    key('C8', 80); run(200)
    n = r(0x40020434); f0 = out()[0]
    run(2500); f1 = out()[0]; b.shot('emu_gen_sweep')
    print(f'     sweep: {n} points, {f0:.1f} Hz then {f1:.1f} Hz')
    check('sweep 50 Hz -> 10 kHz linear in 5 s: PWM off, 500 points, timer moves',
          r(0x4000100C) & 0x100 == 0 and r(0x40020444) & 1 == 0 and n == 500 and f0 < 1000 and 4000 < f1 < 7000)
    key('C7', 80); run(200)
    check('sweep off: back to the exact square', r(0x40020444) & 1 and abs(pwm()[0] - 50) < 1e-6)
    check('settings not written while on the generator', not b.flash_ops)
    key('B15', 80); run(200)
    check('RUN again: off, 0 V', r(0x40001000) & 1 == 0 and r(0x40020430) & 1 == 0 and r(0x40020444) & 1 == 0
          and r(0x40007408) & 0xFFF == 0)
    key('A6', 100); run(300)
    check('leaving the generator keeps its settings once', b.flash_ops == ['write'] * 16)
elif SCENARIO == 'profile':
    def polls(what, ms=1500):
        n0, t0 = getattr(b, 'dreads', 0), b.ms(); run(ms)
        # Each poll reads port D for its two keys.
        n = (getattr(b, 'dreads', 0) - n0) / 2
        print(f'     {what}: {n / (b.ms() - t0) * 1000:.0f} key polls a second, {(b.ms() - t0) / max(n, 1):.1f} ms each')
    power_on(); run(1300)
    polls('multimeter')
    key('B14', 80); key('B14', 80); run(300); key('B15', 80); run(200)
    key('B14', 80); key('B14', 80); run(400)
    polls('scope 1 ms/div')
    for _ in range(9): key('C7', 80)
    polls('scope 1 us/div')
    b.heat = True; polls('scope 1 us/div (heat)'); b.heat = False
    import json; json.dump(HEAT, open(f'{OUT}/heat_fast.json', 'w')); HEAT.clear()
    for (lr, n), c in sorted(COPIES.items(), key=lambda x: -x[0][1] * x[1])[:8]: print(f'     copy from {lr:#x}: {n} bytes x{c}')
    key('B14', 900); polls('scope 1 us/div, spectrum')
    b.heat = True; polls('scope 1 us/div, spectrum (heat)'); b.heat = False
    json.dump(HEAT, open(f'{OUT}/heat_fft.json', 'w')); HEAT.clear()
    for _ in range(9): key('C8', 80)
    polls('scope 1 ms/div, spectrum')
    b.shot('emu_profile')
    r = lambda a: b.regs.get(a, 0)
    check('with the loop busy every short press counts: nine steps back to 1 ms/div',
          r(0x40000828) == 3 and r(0x4000082C) == 99)
elif SCENARIO == 'scope':
    power_on(); run(1300)
    r = lambda a: b.regs.get(a, 0)
    # The generator's 1 kHz sine (0..3 V) into the input.
    key('B14', 80); key('B14', 80); run(300); key('B15', 80); run(200)
    key('B14', 80); key('B14', 80); run(400); b.shot('emu_scope_low_level')
    check('scope 1 ms/div: TMR4 at 600 kHz clocks the ADC on PB8, DMA1 ch7 takes GPIOB (request 79)',
          r(0x40000828) == 3 and r(0x4000082C) == 99 and r(0x4000083C) == 49 and r(0x40000800) & 1
          and r(0x40020080) == 0x30A1 and r(0x40020088) == 0x40010C08 and r(0x40020084) == 16384
          and r(0x400200A4) >> 16 & 0xFF == 79 and r(0x400200A4) >> 24 & 1 and r(0x40010C04) & 0xF == 9)
    check('1 V/div: relays PC4 0, PE4 1, PE5 0, PE6 0; DC: PC5 1; offset PWM in the middle (defaults)',
          r(0x4001100C) >> 4 & 3 == 2 and r(0x4001180C) >> 4 & 7 == 1 and r(0x40002034) == 2036
          and r(0x4000202C) == 0xFFE and r(0x40002000) & 1)
    check('multimeter: receive on DMA1 ch6 (request 25), transmit on ch4 (26), both controllers flexible',
          r(0x4002006C) & 1 and r(0x400200A4) >> 8 & 0xFF == 25 and r(0x400200A0) >> 24 == 26
          and r(0x400204A4) >> 24 & 1)
    caps = b.captures
    key('D13', 80); key('D13', 80)
    for _ in range(19): key('C6', 80)
    run(800); b.shot('emu_scope_sine')
    print(f'     captures: {b.captures - caps} in {19 * 0.08 + 0.8 + 0.16:.1f} s')
    check('captures keep coming', b.captures - caps > 10)
    key('D12', 900); run(300); b.shot('emu_scope_screenshot'); run(3700)
    pic = fat_file((b'DST210RS   ', b'SCR0001 BMP')) or b''
    import struct
    w, h, bpp, comp = struct.unpack_from('<iixxHI', pic, 18) if len(pic) > 34 else (0, 0, 0, 0)
    check('long LIVE: screenshot SCR0001.BMP, 320x240 5-6-5 from the top',
          len(pic) == 66 + 320 * 240 * 2 and pic[:2] == b'BM' and (w, h, bpp, comp) == (320, -240, 16, 3))
    key('B15', 900); run(8000); b.shot('emu_scope_saved')
    wav = (fat_file((b'DST210RS   ', b'WAV0001 CSV')) or b'').split(b'\r\n')
    print('     WAV0001.CSV:', wav[:4], len(wav))
    check('held HOLD: stops and saves the capture as WAV0001.CSV, a row a sample',
          wav[0].startswith(b'# dst210-rs waveform: 1000 mV/div DC, 1ms/div, 600000 Sa/s') and wav[1] == b'time_s,volts'
          and len(wav) == 16384 + 3 and b'e-' in wav[2])
    # Trigger, measurements, cursor A, cursor B, back to the scale.
    for _ in range(4): key('D13', 80)
    caps = b.captures
    key('C7', 80); run(300); b.shot('emu_scope_zoom')
    check('stopped: a faster time base shows the kept capture again, nothing captured',
          b.captures == caps and r(0x40000800) & 1 == 0)
    key('B15', 80); run(300)
    # Chart recorder: 200 ms/div, eight steps slower than 500 us/div. The
    # generator's 1 kHz shows as a band.
    for _ in range(8): key('C8', 80)
    run(3000); b.shot('emu_scope_roll')
    check('200 ms/div: chart recorder, 6 kSa/s into the ring, read while it runs',
          r(0x40000800) & 1 and r(0x40000828) == 399 and r(0x4000082C) == 99 and r(0x40020080) & 0x21 == 0x21
          and getattr(b, 'live', (0, 0))[1] > 6000 * 2)
    for _ in range(8): key('C7', 80)
    run(300)
    for _ in range(8): key('C7', 80)
    run(400); b.shot('emu_scope_fast')
    # As the last capture was set up (between captures the channels are off).
    r = lambda a: b.armed.get(a, 0)
    check('1 us/div: 48 MHz clock (edge at CCR3 1), four timers gated by TMR4 a quarter apart, four DMA rings',
          r(0x40000828) == 0 and r(0x4000082C) == 4 and r(0x4000083C) == 1
          and all(r(c) == 0x20A1 and r(c + 4) and r(c + 8) == 0x40010C08 for c in (0x40020030, 0x40020058, 0x40020408, 0x4002041C))
          and r(0x400200A0) >> 16 & 0xFF == 71 and r(0x400200A4) & 0xFF == 55
          and r(0x400204A0) & 0xFF == 111 and r(0x400204A0) >> 8 & 0xFF == 87
          and [r(t + 8) for t in (0x40000400, 0x40000C00, 0x40012C00, 0x40013400)] == [0x35, 0x25, 0x35, 0x25]
          and all(r(t) & 1 for t in (0x40000400, 0x40000C00, 0x40012C00, 0x40013400)))
    # Held MODE: the spectrum, worked out between captures; captures go on.
    key('B14', 900); caps = b.captures; run(600); b.shot('emu_scope_fft')
    check('held MODE: spectrum at 48 MSa/s, captures keep coming', b.captures > caps + 3)
    key('B14', 900); run(300)
    key('B14', 80); run(300)
    r = lambda a: b.regs.get(a, 0)
    check('leaving the scope stops the capture', r(0x40000800) & 1 == 0 and r(0x40020080) & 1 == 0
          and r(0x40020030) & 1 == 0 and r(0x40020408) & 1 == 0)
elif SCENARIO == 'restore':
    power_on(); run(1300)
    check('saved brightness 60 % restored at power on', abs(b.pwm_high(0x40014C00) - 0.6) < 0.02)
    check('saved choice: powers on in the scope, capturing', b.regs.get(0x40000800, 0) & 1 == 1)
    b.shot('emu_restore_scope')
    check('nothing written when nothing changed', not b.flash_ops)
    b.page[0x800:] = b'\x00' * 0x800   # full page of foreign data: next save must erase first
    # From the scope: MODE twice to the multimeter, where the menu starts.
    key('B14', 80); key('B14', 80); run(200)
    to_settings(0); key('C8', 80)
    key('A6', 100); run(300)
    check('full page: erased, then one record', b.flash_ops == ['erase'] + ['write'] * 16)
    check('record lands at the page start', b.page[0x800:0x803] == b'DS\x04')
elif SCENARIO == 'loader':
    b.low.add('A6'); run(400); b.low.discard('A6'); run(500)
    b.low |= {'A6', 'B14'}; run(650)
    check('MODE + power restarts into the boot loader', b.reset and b.low >= {'A6', 'B14'})
elif SCENARIO == 'logo':
    b.low.add('A6'); run(400); b.low.discard('A6'); run(2200)
    check('logo: lit, the instrument not started yet', b.pwm_high(0x40014C00) > 0.5 and not b.commands)
    b.shot('emu_logo')
    run(1200)
    check('logo ends by itself after about 3 s', codes() == ['0c'])
elif SCENARIO == 'charge':
    b.charger = True; run(900); b.shot('emu_charging')
    check('stays off on the charger', not b.power)
    check('charging screen lit', b.pwm_high(0x40014C00) > 0.3)
    check('chip gets no commands', not b.commands)
    b.low.add('A6'); run(300); b.low.discard('A6'); run(300); key('B15', 80); run(1000)
    check('power key turns it on', b.power and b.power[-1][1] and codes() == ['0c'])
elif SCENARIO == 'nosram':
    b.low.add('A6'); run(600)
    check('red screen, no access past 96 KB', all(p == 0xF800 for p in b.lcd))
    b.low.discard('A6'); run(100); b.low.add('A6'); run(100)
    check('power key switches it off', b.power[-1][1] is False)
if SCENARIO != 'nosram':
    ram = bytes(uc.mem_read(0x20000000, 0x10000))
    # Between .bss (zeroed at start) and the deepest stack the paint survives:
    # the longest painted run.
    import re
    gap = max((m.end() - m.start(), m.end()) for m in re.finditer(rb'\xA5+', ram))
    print(f'     stack: deepest {0x10000 - gap[1]} bytes, {gap[0]} bytes never used')
    check('stack keeps 16 KB clear of the data', gap[0] >= 16 * 1024)
sys.exit(0 if all(results) else 1)
