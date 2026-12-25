//! USB mass storage, bulk-only transport with SCSI commands, read only.
//!
//! The device side of the protocol without any USB hardware: packets from the
//! host go to `on_out`, packets for the host come from `pending_in`.

pub const BLOCK: usize = 4096;
pub const PACKET: usize = 64;

pub trait Disk {
    fn blocks(&self) -> u32;
    fn read(&mut self, lba: u32, buf: &mut [u8; BLOCK]);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    DataIn,
    DataOut,
    Status,
}

// Sense keys and additional sense codes.
const NO_SENSE: (u8, u8) = (0, 0);
const ILLEGAL_REQUEST: (u8, u8) = (0x05, 0x20);
const OUT_OF_RANGE: (u8, u8) = (0x05, 0x21);
const WRITE_PROTECTED: (u8, u8) = (0x07, 0x27);

pub struct Msc {
    phase: Phase,
    tag: u32,
    expected: u32,
    done: u32,
    failed: bool,
    /// A zero-length packet ends the data stage early.
    zlp: bool,
    buf: [u8; BLOCK],
    len: usize,
    pos: usize,
    lba: u32,
    left: u32,
    sense: (u8, u8),
    csw: [u8; 13],
    /// Blocks sent to the host since start.
    pub blocks_read: u32,
    /// Write attempts refused.
    pub writes_refused: u32,
}

impl Default for Msc {
    fn default() -> Self {
        Self::new()
    }
}

impl Msc {
    pub const fn new() -> Self {
        Msc {
            phase: Phase::Idle,
            tag: 0,
            expected: 0,
            done: 0,
            failed: false,
            zlp: false,
            buf: [0; BLOCK],
            len: 0,
            pos: 0,
            lba: 0,
            left: 0,
            sense: NO_SENSE,
            csw: [0; 13],
            blocks_read: 0,
            writes_refused: 0,
        }
    }

    /// Bulk-only mass storage reset from the host, or a bus reset.
    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.left = 0;
        self.len = 0;
        self.pos = 0;
    }

    /// A packet the host sent on the bulk OUT endpoint.
    pub fn on_out(&mut self, p: &[u8], disk: &mut impl Disk) {
        match self.phase {
            Phase::DataOut => {
                self.done = (self.done + p.len() as u32).min(self.expected);
                if self.done >= self.expected {
                    self.finish();
                }
            }
            Phase::Idle => self.command(p, disk),
            // The host should not send now; drop it.
            Phase::DataIn | Phase::Status => {}
        }
    }

    fn command(&mut self, cbw: &[u8], disk: &mut impl Disk) {
        if cbw.len() != 31 || cbw[..4] != *b"USBC" {
            return;
        }
        let le32 = |i: usize| u32::from_le_bytes([cbw[i], cbw[i + 1], cbw[i + 2], cbw[i + 3]]);
        self.tag = le32(4);
        self.expected = le32(8);
        let to_host = cbw[12] & 0x80 != 0;
        let cb = &cbw[15..31];
        let be32 = |i: usize| u32::from_be_bytes([cb[i], cb[i + 1], cb[i + 2], cb[i + 3]]);
        self.done = 0;
        self.failed = false;
        self.zlp = false;
        self.len = 0;
        self.pos = 0;
        self.left = 0;
        let blocks = disk.blocks();
        let mut r = [0u8; 36];
        match cb[0] {
            // TEST UNIT READY, PREVENT/ALLOW REMOVAL, START STOP UNIT, VERIFY, SYNCHRONIZE CACHE
            0x00 | 0x1E | 0x1B | 0x2F | 0x35 => self.reply(&[]),
            // REQUEST SENSE
            0x03 => {
                let mut s = [0u8; 18];
                s[0] = 0x70;
                s[2] = self.sense.0;
                s[7] = 10;
                s[12] = self.sense.1;
                self.sense = NO_SENSE;
                self.reply(&s);
            }
            // INQUIRY (standard data only)
            0x12 if cb[1] & 1 == 0 => {
                r[1] = 0x80; // removable
                r[2] = 0x04;
                r[3] = 0x02;
                r[4] = 31;
                r[8..16].copy_from_slice(b"dst210rs");
                r[16..32].copy_from_slice(b"Disk 2 read only");
                r[32..36].copy_from_slice(b"0001");
                self.reply(&r);
            }
            // MODE SENSE (6), write protected
            0x1A => self.reply(&[3, 0, 0x80, 0]),
            // MODE SENSE (10), write protected
            0x5A => self.reply(&[0, 6, 0, 0x80, 0, 0, 0, 0]),
            // READ FORMAT CAPACITIES
            0x23 => {
                let mut c = [0u8; 12];
                c[3] = 8;
                c[4..8].copy_from_slice(&blocks.to_be_bytes());
                c[8] = 0x02;
                c[9..12].copy_from_slice(&(BLOCK as u32).to_be_bytes()[1..]);
                self.reply(&c);
            }
            // READ CAPACITY (10)
            0x25 => {
                let mut c = [0u8; 8];
                c[..4].copy_from_slice(&blocks.saturating_sub(1).to_be_bytes());
                c[4..].copy_from_slice(&(BLOCK as u32).to_be_bytes());
                self.reply(&c);
            }
            // READ (10)
            0x28 => {
                let (lba, count) = (be32(2), u16::from_be_bytes([cb[7], cb[8]]) as u32);
                if lba.checked_add(count).is_none_or(|end| end > blocks) {
                    self.fail(OUT_OF_RANGE, to_host);
                } else {
                    self.lba = lba;
                    self.left = count;
                    self.phase = if self.expected > 0 { Phase::DataIn } else { Phase::Status };
                    if self.phase == Phase::Status {
                        self.finish();
                    }
                }
            }
            // WRITE (10), WRITE (12)
            0x2A | 0xAA => {
                self.writes_refused += 1;
                self.fail(WRITE_PROTECTED, to_host);
            }
            _ => self.fail(ILLEGAL_REQUEST, to_host),
        }
    }

    fn reply(&mut self, data: &[u8]) {
        let n = data.len().min(self.expected as usize);
        self.buf[..n].copy_from_slice(&data[..n]);
        self.len = n;
        self.pos = 0;
        if n > 0 {
            self.phase = Phase::DataIn;
        } else {
            self.finish();
        }
    }

    /// Fails the command; any data stage the host expects is padded or drained.
    fn fail(&mut self, sense: (u8, u8), to_host: bool) {
        self.sense = sense;
        self.failed = true;
        if self.expected == 0 {
            self.finish();
        } else if to_host {
            // No data: a zero-length packet, then the failed status.
            self.len = 0;
            self.phase = Phase::DataIn;
            self.zlp = true;
        } else {
            self.phase = Phase::DataOut;
        }
    }

    fn finish(&mut self) {
        let residue = self.expected - self.done;
        self.csw[..4].copy_from_slice(b"USBS");
        self.csw[4..8].copy_from_slice(&self.tag.to_le_bytes());
        self.csw[8..12].copy_from_slice(&residue.to_le_bytes());
        self.csw[12] = self.failed as u8;
        self.phase = Phase::Status;
    }

    /// The next packet for the bulk IN endpoint, if any.
    pub fn pending_in(&mut self, disk: &mut impl Disk) -> Option<&[u8]> {
        match self.phase {
            Phase::DataIn if self.zlp => Some(&[]),
            Phase::DataIn => {
                if self.pos == self.len && self.left > 0 && self.done < self.expected {
                    disk.read(self.lba, &mut self.buf);
                    self.blocks_read += 1;
                    self.lba += 1;
                    self.left -= 1;
                    self.len = BLOCK;
                    self.pos = 0;
                }
                let room = (self.expected - self.done) as usize;
                let n = (self.len - self.pos).min(PACKET).min(room);
                if n == 0 {
                    self.finish();
                    return Some(&self.csw);
                }
                Some(&self.buf[self.pos..self.pos + n])
            }
            Phase::Status => Some(&self.csw),
            Phase::Idle | Phase::DataOut => None,
        }
    }

    /// The packet from `pending_in` was handed to the hardware.
    pub fn in_sent(&mut self) {
        match self.phase {
            Phase::DataIn if self.zlp => {
                self.zlp = false;
                self.finish();
            }
            Phase::DataIn => {
                let room = (self.expected - self.done) as usize;
                let n = (self.len - self.pos).min(PACKET).min(room);
                self.pos += n;
                self.done += n as u32;
                let more_blocks = self.left > 0 && self.done < self.expected;
                if self.pos == self.len && !more_blocks {
                    // Less than the host asked for, ending on a full packet.
                    if self.done < self.expected && self.done % PACKET as u32 == 0 {
                        self.zlp = true;
                    } else {
                        self.finish();
                    }
                }
            }
            Phase::Status => self.phase = Phase::Idle,
            Phase::Idle | Phase::DataOut => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    struct Fake(u32);
    impl Disk for Fake {
        fn blocks(&self) -> u32 {
            self.0
        }
        fn read(&mut self, lba: u32, buf: &mut [u8; BLOCK]) {
            buf.fill(lba as u8);
        }
    }

    fn cbw(tag: u32, len: u32, to_host: bool, cb: &[u8]) -> [u8; 31] {
        let mut c = [0u8; 31];
        c[..4].copy_from_slice(b"USBC");
        c[4..8].copy_from_slice(&tag.to_le_bytes());
        c[8..12].copy_from_slice(&len.to_le_bytes());
        c[12] = if to_host { 0x80 } else { 0 };
        c[14] = cb.len() as u8;
        c[15..15 + cb.len()].copy_from_slice(cb);
        c
    }

    /// Runs one command; returns the data and the status (residue, failed).
    fn run(m: &mut Msc, d: &mut Fake, c: [u8; 31], out: usize) -> (Vec<u8>, u32, u8) {
        m.on_out(&c, d);
        for _ in 0..out / PACKET {
            m.on_out(&[0; PACKET], d);
        }
        let mut data = Vec::new();
        loop {
            let p = m.pending_in(d).expect("device must answer").to_vec();
            m.in_sent();
            if p.len() == 13 && p[..4] == *b"USBS" && m.phase == Phase::Idle {
                assert_eq!(p[4..8], c[4..8], "tag");
                let residue = u32::from_le_bytes([p[8], p[9], p[10], p[11]]);
                return (data, residue, p[12]);
            }
            assert!(p.len() <= PACKET);
            data.extend_from_slice(&p);
        }
    }

    #[test]
    fn enumeration_commands() {
        let (mut m, mut d) = (Msc::new(), Fake(1280));
        let (inq, res, st) = run(&mut m, &mut d, cbw(1, 36, true, &[0x12, 0, 0, 0, 36, 0]), 0);
        assert_eq!((inq.len(), res, st, &inq[8..16]), (36, 0, 0, &b"dst210rs"[..]));
        let (cap, _, st) = run(&mut m, &mut d, cbw(2, 8, true, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]), 0);
        assert_eq!((cap, st), ([0, 0, 4, 0xFF, 0, 0, 0x10, 0].to_vec(), 0));
        let (ms, _, _) = run(&mut m, &mut d, cbw(3, 192, true, &[0x1A, 0, 0x3F, 0, 192, 0]), 0);
        assert_eq!(ms[2] & 0x80, 0x80, "write protected");
        let (_, res, st) = run(&mut m, &mut d, cbw(4, 0, false, &[0; 6]), 0);
        assert_eq!((res, st), (0, 0));
    }

    #[test]
    fn reads_blocks() {
        let (mut m, mut d) = (Msc::new(), Fake(1280));
        let c = cbw(7, 2 * BLOCK as u32, true, &[0x28, 0, 0, 0, 0, 5, 0, 0, 2, 0]);
        let (data, res, st) = run(&mut m, &mut d, c, 0);
        assert_eq!((data.len(), res, st), (2 * BLOCK, 0, 0));
        assert!(data[..BLOCK].iter().all(|&b| b == 5) && data[BLOCK..].iter().all(|&b| b == 6));
        assert_eq!(m.blocks_read, 2);
    }

    #[test]
    fn refuses_writes_and_bad_ranges() {
        let (mut m, mut d) = (Msc::new(), Fake(1280));
        let c = cbw(8, BLOCK as u32, false, &[0x2A, 0, 0, 0, 0, 1, 0, 0, 1, 0]);
        let (_, res, st) = run(&mut m, &mut d, c, BLOCK);
        assert_eq!((res, st, m.writes_refused), (0, 1, 1));
        let (sense, _, _) = run(&mut m, &mut d, cbw(9, 18, true, &[0x03, 0, 0, 0, 18, 0]), 0);
        assert_eq!((sense[2], sense[12]), (0x07, 0x27));
        let c = cbw(10, BLOCK as u32, true, &[0x28, 0, 0, 0, 0x05, 0, 0, 0, 1, 0]);
        let (data, res, st) = run(&mut m, &mut d, c, 0);
        assert_eq!((data.len(), res, st), (0, BLOCK as u32, 1), "LBA 1280 is past the end");
        let (_, res, st) = run(&mut m, &mut d, cbw(11, 8, true, &[0x99]), 0);
        assert_eq!((res, st), (8, 1));
        assert_eq!(m.blocks_read, 0);
    }
}
