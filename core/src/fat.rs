//! Minimal FAT12/FAT16 writer for the factory user disk: one directory in the
//! root and files in it that only grow.
//!
//! Sectors are 4096 bytes, as the factory firmware formats the disk. Writes go
//! data first, then the FAT, then the directory entry, so a power loss can at
//! worst leave unused clusters marked as taken.

pub const SECTOR: usize = 4096;
/// A date the files carry: there is no clock.
const DATE: u16 = (2026 - 1980) << 9 | 1 << 5 | 1;

pub trait Sectors {
    /// Reads sector `lba` of the volume.
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]);
    /// Writes sector `lba` of the volume; false when it failed.
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No FAT12/16 volume with 4096-byte sectors.
    NoVolume,
    /// A sector could not be written.
    Io,
    /// No free cluster left.
    Full,
    /// No free directory entry left.
    DirFull,
    /// The FAT or a directory does not make sense.
    Corrupt,
}

pub type Result<T> = core::result::Result<T, Error>;

/// State of the FAT copies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Health {
    /// Copy 1 starts with the media byte: usable.
    Good,
    /// Copy 1 is unusable but copy 2 is sound: it can be copied back.
    FromCopy,
    /// Every copy reads as erased flash: it can be rebuilt from the folders.
    Blank,
    /// Damaged in a way this code does not repair.
    Odd,
}

#[derive(Clone, Copy, Debug)]
struct Volume {
    fat16: bool,
    per_cluster: u32,
    reserved: u32,
    fats: u32,
    fat_size: u32,
    root_start: u32,
    root_sectors: u32,
    data_start: u32,
    clusters: u32,
    media: u8,
}

fn le16(b: &[u8], i: usize) -> u32 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u32
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

impl Volume {
    fn mount(b: &[u8; SECTOR]) -> Result<Volume> {
        if b[510] != 0x55 || b[511] != 0xAA || le16(b, 11) != SECTOR as u32 {
            return Err(Error::NoVolume);
        }
        let per_cluster = b[13] as u32;
        let reserved = le16(b, 14);
        let fats = b[16] as u32;
        let root_entries = le16(b, 17);
        let sectors = match le16(b, 19) {
            0 => le32(b, 32),
            n => n,
        };
        let fat_size = le16(b, 22);
        if per_cluster == 0 || reserved == 0 || !(1..=2).contains(&fats) || root_entries == 0 || fat_size == 0 {
            return Err(Error::NoVolume);
        }
        let root_start = reserved + fats * fat_size;
        let root_sectors = (root_entries * 32).div_ceil(SECTOR as u32);
        let data_start = root_start + root_sectors;
        let clusters = sectors.checked_sub(data_start).ok_or(Error::NoVolume)? / per_cluster;
        if clusters == 0 || clusters >= 65525 {
            return Err(Error::NoVolume);
        }
        let fat16 = clusters >= 4085;
        // The FAT must hold an entry for every cluster.
        let need = if fat16 { (clusters + 2) * 2 } else { (clusters + 2) * 3 / 2 + 1 };
        if need > fat_size * SECTOR as u32 {
            return Err(Error::NoVolume);
        }
        let media = b[21];
        Ok(Volume { fat16, per_cluster, reserved, fats, fat_size, root_start, root_sectors, data_start, clusters, media })
    }

    fn first_sector(&self, cluster: u32) -> u32 {
        self.data_start + (cluster - 2) * self.per_cluster
    }

    fn cluster_bytes(&self) -> u32 {
        self.per_cluster * SECTOR as u32
    }

    fn end_mark(&self) -> u32 {
        if self.fat16 { 0xFFFF } else { 0xFFF }
    }

    fn is_end(&self, v: u32) -> bool {
        v >= if self.fat16 { 0xFFF8 } else { 0xFF8 }
    }

    fn valid(&self, c: u32) -> bool {
        (2..self.clusters + 2).contains(&c)
    }
}

/// A file as a folder lists it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FileInfo {
    /// 8.3 name as stored, space padded.
    pub name: [u8; 11],
    pub size: u32,
}

/// Where a directory lives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Root,
    /// First cluster of a subdirectory.
    Sub(u32),
}

/// A directory entry: sector and index of its 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Slot {
    lba: u32,
    index: usize,
}

/// Sector buffers for `Fs`, kept by the caller: 8 KB that need not sit on
/// the stack.
pub struct Scratch {
    buf: [u8; SECTOR],
    fat: [u8; SECTOR],
}

impl Scratch {
    pub const fn new() -> Self {
        Scratch { buf: [0; SECTOR], fat: [0; SECTOR] }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Fs<'s, D: Sectors> {
    dev: D,
    v: Volume,
    buf: &'s mut [u8; SECTOR],
    fat: &'s mut [u8; SECTOR],
    fat_lba: Option<u32>,
    fat_dirty: bool,
}

impl<'s, D: Sectors> Fs<'s, D> {
    fn open(mut dev: D, s: &'s mut Scratch) -> Result<Self> {
        dev.read(0, &mut s.buf);
        let v = Volume::mount(&s.buf)?;
        Ok(Fs { dev, v, buf: &mut s.buf, fat: &mut s.fat, fat_lba: None, fat_dirty: false })
    }

    /// Opens the volume for writing; refuses one whose FAT is not sound.
    pub fn mount(dev: D, s: &'s mut Scratch) -> Result<Self> {
        let mut fs = Self::open(dev, s)?;
        match fs.check() {
            Health::Good => Ok(fs),
            _ => Err(Error::Corrupt),
        }
    }

    /// Looks at the FAT copies of the volume on `dev`.
    pub fn health(dev: D, s: &'s mut Scratch) -> Result<Health> {
        Ok(Self::open(dev, s)?.check())
    }

    fn check(&mut self) -> Health {
        let (fats, size) = (self.v.fats, self.v.fat_size);
        let mut blank = [true; 2];
        let mut head = [false; 2];
        for k in 0..fats.min(2) {
            for s in 0..size {
                self.dev.read(self.v.reserved + k * size + s, &mut self.buf);
                if s == 0 {
                    head[k as usize] = self.buf[0] == self.v.media && self.buf[1] == 0xFF;
                }
                blank[k as usize] &= self.buf.iter().all(|&b| b == 0xFF);
            }
        }
        self.fat_lba = None;
        if head[0] {
            Health::Good
        } else if fats > 1 && head[1] {
            Health::FromCopy
        } else if blank[..fats.min(2) as usize].iter().all(|&b| b) {
            Health::Blank
        } else {
            Health::Odd
        }
    }

    /// Repairs the FAT of the volume on `dev`: copy 2 back over copy 1, or,
    /// when all copies are blank, a new FAT from the files the folders list
    /// (each file taken as one unbroken run of clusters). Returns the number
    /// of clusters in use; nothing is written when the folders do not add up.
    pub fn repair(dev: D, s: &'s mut Scratch) -> Result<u32> {
        let mut fs = Self::open(dev, s)?;
        match fs.check() {
            Health::Good => Ok(0),
            Health::FromCopy => {
                let (r, size) = (fs.v.reserved, fs.v.fat_size);
                for s in 0..size {
                    fs.dev.read(r + size + s, &mut fs.buf);
                    if !fs.dev.write(r + s, &fs.buf) {
                        return Err(Error::Io);
                    }
                }
                Ok(0)
            }
            Health::Blank => fs.rebuild(),
            Health::Odd => Err(Error::Corrupt),
        }
    }

    fn rebuild(&mut self) -> Result<u32> {
        let v = self.v;
        let need = if v.fat16 { (v.clusters + 2) * 2 } else { (v.clusters + 2) * 3 / 2 + 1 };
        if need > SECTOR as u32 {
            return Err(Error::Corrupt);
        }
        self.fat.fill(0);
        self.fat[..4].copy_from_slice(&[v.media, 0xFF, 0xFF, if v.fat16 { 0xFF } else { 0 }]);
        self.fat_lba = Some(0);
        let mut used = 0;
        // Folders still to read: the root first, then subfolders as found.
        let mut queue = [0u32; 64];
        let (mut len, mut at) = (1, 0);
        while at < len {
            let c = queue[at];
            at += 1;
            let (first, count) = if c == 0 { (v.root_start, v.root_sectors) } else { (v.first_sector(c), v.per_cluster) };
            let mut ended = false;
            'dir: for lba in first..first + count {
                self.dev.read(lba, &mut self.buf);
                for i in 0..SECTOR / 32 {
                    let mut e = [0u8; 32];
                    e.copy_from_slice(&self.buf[i * 32..][..32]);
                    match e[0] {
                        0 => {
                            ended = true;
                            break 'dir;
                        }
                        0xE5 | b'.' => continue,
                        _ if e[11] & 0x0F == 0x0F || e[11] & 0x08 != 0 => continue,
                        _ => {}
                    }
                    let (start, size) = (le16(&e, 26), le32(&e, 28));
                    let n = if e[11] & 0x10 != 0 {
                        if len == queue.len() {
                            return Err(Error::Corrupt);
                        }
                        queue[len] = start;
                        len += 1;
                        1
                    } else if start == 0 && size == 0 {
                        continue;
                    } else {
                        size.div_ceil(v.cluster_bytes()).max(1)
                    };
                    for k in 0..n {
                        let cc = start + k;
                        if !v.valid(cc) || self.entry(cc)? != 0 {
                            return Err(Error::Corrupt);
                        }
                        self.set_entry(cc, if k + 1 == n { v.end_mark() } else { cc + 1 })?;
                    }
                    used += n;
                }
            }
            // A full subfolder may have grown into clusters nobody can find now.
            if !ended && c != 0 {
                return Err(Error::Corrupt);
            }
        }
        self.fat_dirty = true;
        self.fat_flush()?;
        Ok(used)
    }

    pub fn into_inner(self) -> D {
        self.dev
    }

    // ---- FAT ------------------------------------------------------------

    fn fat_flush(&mut self) -> Result<()> {
        if let (true, Some(l)) = (self.fat_dirty, self.fat_lba) {
            for k in 0..self.v.fats {
                if !self.dev.write(self.v.reserved + k * self.v.fat_size + l, &self.fat) {
                    return Err(Error::Io);
                }
            }
            self.fat_dirty = false;
        }
        Ok(())
    }

    fn fat_byte(&mut self, off: u32) -> Result<&mut u8> {
        let l = off / SECTOR as u32;
        if self.fat_lba != Some(l) {
            self.fat_flush()?;
            self.dev.read(self.v.reserved + l, &mut self.fat);
            self.fat_lba = Some(l);
        }
        Ok(&mut self.fat[off as usize % SECTOR])
    }

    fn entry(&mut self, c: u32) -> Result<u32> {
        if self.v.fat16 {
            Ok(*self.fat_byte(2 * c)? as u32 | (*self.fat_byte(2 * c + 1)? as u32) << 8)
        } else {
            let off = c + c / 2;
            let w = *self.fat_byte(off)? as u32 | (*self.fat_byte(off + 1)? as u32) << 8;
            Ok(if c & 1 != 0 { w >> 4 } else { w & 0xFFF })
        }
    }

    fn set_entry(&mut self, c: u32, val: u32) -> Result<()> {
        let (off, lo, hi) = if self.v.fat16 {
            (2 * c, val as u8, (val >> 8) as u8)
        } else {
            let off = c + c / 2;
            if c & 1 != 0 {
                let lo = *self.fat_byte(off)? & 0x0F | (val << 4) as u8;
                (off, lo, (val >> 4) as u8)
            } else {
                let hi = *self.fat_byte(off + 1)? & 0xF0 | (val >> 8) as u8 & 0x0F;
                (off, val as u8, hi)
            }
        };
        *self.fat_byte(off)? = lo;
        self.fat_dirty = true;
        *self.fat_byte(off + 1)? = hi;
        self.fat_dirty = true;
        Ok(())
    }

    /// Takes a free cluster and marks it as the end of a chain.
    fn alloc(&mut self) -> Result<u32> {
        for c in 2..self.v.clusters + 2 {
            if self.entry(c)? == 0 {
                self.set_entry(c, self.v.end_mark())?;
                return Ok(c);
            }
        }
        Err(Error::Full)
    }

    /// The cluster after `c`, or None at the end of the chain.
    fn next(&mut self, c: u32) -> Result<Option<u32>> {
        let n = self.entry(c)?;
        if self.v.is_end(n) {
            Ok(None)
        } else if self.v.valid(n) {
            Ok(Some(n))
        } else {
            Err(Error::Corrupt)
        }
    }

    // ---- directories ----------------------------------------------------

    /// Sector `i` of a directory, or None past its end.
    fn dir_sector(&mut self, dir: Dir, i: u32) -> Result<Option<u32>> {
        match dir {
            Dir::Root => Ok((i < self.v.root_sectors).then_some(self.v.root_start + i)),
            Dir::Sub(first) => {
                let mut c = first;
                for _ in 0..i / self.v.per_cluster {
                    match self.next(c)? {
                        Some(n) => c = n,
                        None => return Ok(None),
                    }
                }
                Ok(Some(self.v.first_sector(c) + i % self.v.per_cluster))
            }
        }
    }

    /// Calls `f` with each used entry; stops when `f` returns Some.
    fn scan<T>(&mut self, dir: Dir, mut f: impl FnMut(&[u8]) -> Option<T>) -> Result<Option<(T, Slot)>> {
        for i in 0..=self.v.clusters * self.v.per_cluster {
            let Some(lba) = self.dir_sector(dir, i)? else { return Ok(None) };
            self.dev.read(lba, &mut self.buf);
            for (index, e) in self.buf.chunks_exact(32).enumerate() {
                match e[0] {
                    0 => return Ok(None),
                    0xE5 => {}
                    _ if e[11] & 0x0F == 0x0F => {}
                    _ => {
                        if let Some(t) = f(e) {
                            return Ok(Some((t, Slot { lba, index })));
                        }
                    }
                }
            }
        }
        Err(Error::Corrupt)
    }

    fn find(&mut self, dir: Dir, name: &[u8; 11]) -> Result<Option<(u32, u32, Slot)>> {
        let found = self.scan(dir, |e| (e[..11] == name[..]).then(|| (le16(e, 26), le32(e, 28))))?;
        Ok(found.map(|((c, size), slot)| (c, size, slot)))
    }

    /// A free entry, growing a subdirectory by a cluster when it is full.
    fn free_slot(&mut self, dir: Dir) -> Result<Slot> {
        let mut last = None;
        for i in 0..=self.v.clusters * self.v.per_cluster {
            let Some(lba) = self.dir_sector(dir, i)? else { break };
            last = Some(lba);
            self.dev.read(lba, &mut self.buf);
            if let Some(index) = self.buf.chunks_exact(32).position(|e| e[0] == 0 || e[0] == 0xE5) {
                return Ok(Slot { lba, index });
            }
        }
        let Dir::Sub(first) = dir else { return Err(Error::DirFull) };
        last.ok_or(Error::Corrupt)?;
        let mut tail = first;
        while let Some(n) = self.next(tail)? {
            tail = n;
        }
        let c = self.alloc()?;
        self.zero_cluster(c)?;
        self.set_entry(tail, c)?;
        self.fat_flush()?;
        Ok(Slot { lba: self.v.first_sector(c), index: 0 })
    }

    fn zero_cluster(&mut self, c: u32) -> Result<()> {
        self.buf.fill(0);
        for s in 0..self.v.per_cluster {
            if !self.dev.write(self.v.first_sector(c) + s, &self.buf) {
                return Err(Error::Io);
            }
        }
        Ok(())
    }

    fn write_entry(&mut self, slot: Slot, f: impl FnOnce(&mut [u8])) -> Result<()> {
        self.dev.read(slot.lba, &mut self.buf);
        f(&mut self.buf[slot.index * 32..][..32]);
        if self.dev.write(slot.lba, &self.buf) { Ok(()) } else { Err(Error::Io) }
    }

    fn fill_entry(e: &mut [u8], name: &[u8; 11], attr: u8, cluster: u32, size: u32) {
        e.fill(0);
        e[..11].copy_from_slice(name);
        e[11] = attr;
        for at in [16, 18, 24] {
            e[at..at + 2].copy_from_slice(&DATE.to_le_bytes());
        }
        e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
    }

    /// The subdirectory `name` in the root, if there is one.
    pub fn find_dir(&mut self, name: &[u8; 11]) -> Result<Option<Dir>> {
        match self.scan(Dir::Root, |e| (e[..11] == name[..]).then(|| (e[11], le16(e, 26))))? {
            None => Ok(None),
            Some(((attr, c), _)) if attr & 0x10 != 0 && self.v.valid(c) => Ok(Some(Dir::Sub(c))),
            Some(_) => Err(Error::Corrupt),
        }
    }

    /// Files of `dir` into `out`, in folder order; returns how many there are
    /// in all. With more than `out` holds, it keeps the last ones as a ring:
    /// file `i` lands at `i % out.len()`.
    pub fn list(&mut self, dir: Dir, out: &mut [FileInfo]) -> Result<usize> {
        let mut n = 0;
        let len = out.len().max(1);
        self.scan(dir, |e| {
            if e[11] & 0x18 == 0 {
                if let Some(f) = out.get_mut(n % len) {
                    f.name.copy_from_slice(&e[..11]);
                    f.size = le32(e, 28);
                }
                n += 1;
            }
            None::<()>
        })?;
        Ok(n)
    }

    /// Deletes a file of `dir`; false when there is none of that name. The
    /// entry goes first, then its clusters, so a power loss leaves at worst
    /// clusters marked as taken.
    pub fn delete(&mut self, dir: Dir, name: &[u8; 11]) -> Result<bool> {
        let Some((first, _, slot)) = self.find(dir, name)? else { return Ok(false) };
        self.write_entry(slot, |e| e[0] = 0xE5)?;
        let mut c = first;
        for _ in 0..self.v.clusters {
            if !self.v.valid(c) {
                break;
            }
            let next = self.entry(c)?;
            self.set_entry(c, 0)?;
            if self.v.is_end(next) {
                break;
            }
            c = next;
        }
        self.fat_flush()?;
        Ok(true)
    }

    /// Deletes every file of `dir` (folders stay); returns how many. Each
    /// folder sector is written once, then the FAT.
    pub fn delete_all(&mut self, dir: Dir) -> Result<u32> {
        let mut count = 0;
        for i in 0..=self.v.clusters * self.v.per_cluster {
            let Some(lba) = self.dir_sector(dir, i)? else { break };
            self.dev.read(lba, &mut self.buf);
            let mut chains = [0u32; SECTOR / 32];
            let (mut n, mut end) = (0, false);
            for e in self.buf.chunks_exact_mut(32) {
                if e[0] == 0 {
                    end = true;
                    break;
                }
                if e[0] != 0xE5 && e[11] & 0x0F != 0x0F && e[11] & 0x18 == 0 {
                    chains[n] = le16(e, 26);
                    n += 1;
                    e[0] = 0xE5;
                }
            }
            if n > 0 && !self.dev.write(lba, &self.buf) {
                return Err(Error::Io);
            }
            for &first in &chains[..n] {
                let mut c = first;
                for _ in 0..self.v.clusters {
                    if !self.v.valid(c) {
                        break;
                    }
                    let next = self.entry(c)?;
                    self.set_entry(c, 0)?;
                    if self.v.is_end(next) {
                        break;
                    }
                    c = next;
                }
            }
            count += n as u32;
            if end {
                break;
            }
        }
        self.fat_flush()?;
        Ok(count)
    }

    /// Free space, bytes.
    pub fn free(&mut self) -> Result<u32> {
        let mut n = 0;
        for c in 2..self.v.clusters + 2 {
            n += (self.entry(c)? == 0) as u32;
        }
        Ok(n * self.v.cluster_bytes())
    }

    /// The subdirectory `name` in the root, made if missing.
    pub fn dir(&mut self, name: &[u8; 11]) -> Result<Dir> {
        if let Some((e, _)) = self.scan(Dir::Root, |e| (e[..11] == name[..]).then(|| (e[11], le16(e, 26))))? {
            return match e {
                (attr, c) if attr & 0x10 != 0 && self.v.valid(c) => Ok(Dir::Sub(c)),
                _ => Err(Error::Corrupt),
            };
        }
        let slot = self.free_slot(Dir::Root)?;
        let c = self.alloc()?;
        self.fat_flush()?;
        self.zero_cluster(c)?;
        self.write_entry(Slot { lba: self.v.first_sector(c), index: 0 }, |e| {
            Self::fill_entry(e, b".          ", 0x10, c, 0)
        })?;
        self.write_entry(Slot { lba: self.v.first_sector(c), index: 1 }, |e| {
            Self::fill_entry(e, b"..         ", 0x10, 0, 0)
        })?;
        self.write_entry(slot, |e| Self::fill_entry(e, name, 0x10, c, 0))?;
        Ok(Dir::Sub(c))
    }

    /// Calls `f` with the bytes of a file from `from` on, at most a sector
    /// at a time, until it returns false or the file ends. False when there
    /// is no such file.
    pub fn read(&mut self, dir: Dir, name: &[u8; 11], from: u32, mut f: impl FnMut(&[u8]) -> bool) -> Result<bool> {
        let Some((first, size, _)) = self.find(dir, name)? else { return Ok(false) };
        let cb = self.v.cluster_bytes();
        let mut c = first;
        for _ in 0..from / cb {
            c = self.next(c)?.ok_or(Error::Corrupt)?;
        }
        let mut at = from;
        while at < size {
            if !self.v.valid(c) {
                return Err(Error::Corrupt);
            }
            self.dev.read(self.v.first_sector(c) + at % cb / SECTOR as u32, &mut self.buf);
            let off = at as usize % SECTOR;
            let n = (SECTOR - off).min((size - at) as usize);
            if !f(&self.buf[off..off + n]) {
                break;
            }
            at += n as u32;
            if at % cb == 0 && at < size {
                c = self.next(c)?.ok_or(Error::Corrupt)?;
            }
        }
        Ok(true)
    }

    /// Size of a file, or None when it does not exist.
    pub fn size(&mut self, dir: Dir, name: &[u8; 11]) -> Result<Option<u32>> {
        Ok(self.find(dir, name)?.map(|(_, size, _)| size))
    }

    /// Highest number N among files named `<prefix>NNNN.<ext>` (3-letter prefix).
    pub fn last_number(&mut self, dir: Dir, prefix: &[u8; 3], ext: &[u8; 3]) -> Result<u32> {
        let mut best = 0;
        self.scan(dir, |e| {
            if e[..3] == prefix[..] && e[7] == b' ' && e[8..11] == ext[..] && e[3..7].iter().all(u8::is_ascii_digit) {
                let n = e[3..7].iter().fold(0, |n, d| n * 10 + (d - b'0') as u32);
                best = best.max(n);
            }
            None::<()>
        })?;
        Ok(best)
    }

    /// Appends `data` to the file, creating it if missing. Returns the new size.
    pub fn append(&mut self, dir: Dir, name: &[u8; 11], data: &[u8]) -> Result<u32> {
        let mut rest = data;
        self.append_with(dir, name, &mut |out| {
            let n = rest.len().min(out.len());
            out[..n].copy_from_slice(&rest[..n]);
            rest = &rest[n..];
            n
        })
    }

    /// Appends what `fill` puts in the buffers it is given (how many bytes it
    /// put; 0 when it has no more), creating the file if missing: a sector
    /// at a time, the FAT and the entry once at the end. Returns the new
    /// size.
    pub fn append_with(&mut self, dir: Dir, name: &[u8; 11], fill: &mut dyn FnMut(&mut [u8]) -> usize) -> Result<u32> {
        let (mut first, mut size, slot) = match self.find(dir, name)? {
            Some((c, size, slot)) => (c, size, slot),
            None => {
                let slot = self.free_slot(dir)?;
                self.write_entry(slot, |e| Self::fill_entry(e, name, 0x20, 0, 0))?;
                (0, 0, slot)
            }
        };
        if first != 0 && !self.v.valid(first) {
            return Err(Error::Corrupt);
        }
        let cb = self.v.cluster_bytes();
        // Last cluster of the chain and its index.
        let mut cur = None;
        if first != 0 {
            let (mut c, mut k) = (first, 0);
            while let Some(n) = self.next(c)? {
                (c, k) = (n, k + 1);
                if k > self.v.clusters {
                    return Err(Error::Corrupt);
                }
            }
            cur = Some((c, k));
        }
        loop {
            let want = size / cb;
            let in_cluster = size % cb;
            let at = (in_cluster % SECTOR as u32) as usize;
            // A sector begun already is read back first.
            if at > 0 {
                let Some((c, _)) = cur else { return Err(Error::Corrupt) };
                self.dev.read(self.v.first_sector(c) + in_cluster / SECTOR as u32, &mut self.buf);
            } else {
                self.buf.fill(0);
            }
            let n = fill(&mut self.buf[at..]);
            if n == 0 {
                break;
            }
            let c = match cur {
                Some((c, k)) if k == want => c,
                Some((c, k)) if k + 1 == want => {
                    let n = self.alloc()?;
                    self.set_entry(c, n)?;
                    cur = Some((n, want));
                    n
                }
                None if want == 0 => {
                    let n = self.alloc()?;
                    first = n;
                    cur = Some((n, 0));
                    n
                }
                _ => return Err(Error::Corrupt),
            };
            let lba = self.v.first_sector(c) + in_cluster / SECTOR as u32;
            if !self.dev.write(lba, &self.buf) {
                return Err(Error::Io);
            }
            size += n as u32;
        }
        self.fat_flush()?;
        self.write_entry(slot, |e| {
            e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
            e[28..32].copy_from_slice(&size.to_le_bytes());
        })?;
        Ok(size)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn sc() -> &'static mut Scratch {
        std::boxed::Box::leak(std::boxed::Box::new(Scratch::new()))
    }

    pub struct Mem {
        pub data: Vec<u8>,
        pub writes: Vec<u32>,
        pub fail_after: Option<usize>,
    }

    impl Sectors for &mut Mem {
        fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) {
            buf.copy_from_slice(&self.data[lba as usize * SECTOR..][..SECTOR]);
        }
        fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> bool {
            if self.fail_after.is_some_and(|n| self.writes.len() >= n) {
                return false;
            }
            assert!(lba != 0, "boot sector must never be written");
            self.writes.push(lba);
            self.data[lba as usize * SECTOR..][..SECTOR].copy_from_slice(buf);
            true
        }
    }

    /// FAT12 or FAT16 image like the factory disk: 1 reserved sector, 2 FATs.
    pub fn image(sectors: u32, fat_size: u16) -> Mem {
        let mut d = vec![0u8; sectors as usize * SECTOR];
        let b = &mut d[..512];
        b[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        b[11..13].copy_from_slice(&4096u16.to_le_bytes());
        b[13] = 1;
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        b[16] = 2;
        b[17..19].copy_from_slice(&512u16.to_le_bytes());
        if sectors < 65536 {
            b[19..21].copy_from_slice(&(sectors as u16).to_le_bytes());
        } else {
            b[32..36].copy_from_slice(&sectors.to_le_bytes());
        }
        b[21] = 0xF8;
        b[22..24].copy_from_slice(&fat_size.to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xAA;
        for k in 0..2 {
            let f = &mut d[(1 + k * fat_size as usize) * SECTOR..];
            f[..3].copy_from_slice(&[0xF8, 0xFF, 0xFF]);
            if sectors > 5000 {
                f[3] = 0xFF;
            }
        }
        Mem { data: d, writes: Vec::new(), fail_after: None }
    }

    /// Independent reader: the file's bytes, following the chain in FAT 1 and
    /// checking FAT 2 is the same.
    pub fn read_file(m: &Mem, dir: &[u8; 11], name: &[u8; 11]) -> Option<Vec<u8>> {
        let d = &m.data;
        let fat_size = le16(d, 22) as usize;
        let fat1 = &d[SECTOR..][..fat_size * SECTOR];
        assert_eq!(fat1, &d[(1 + fat_size) * SECTOR..][..fat_size * SECTOR], "FAT copies differ");
        let sectors = match le16(d, 19) {
            0 => le32(d, 32),
            n => n,
        } as usize;
        let data_start = 1 + 2 * fat_size + 4;
        let fat16 = (sectors - data_start) >= 4085;
        let next = |c: usize| -> usize {
            if fat16 {
                le16(fat1, 2 * c) as usize
            } else {
                let w = le16(fat1, c + c / 2) as usize;
                if c & 1 == 1 { w >> 4 } else { w & 0xFFF }
            }
        };
        let end = if fat16 { 0xFFF8 } else { 0xFF8 };
        let chain = |first: usize| {
            let mut out = Vec::new();
            let mut c = first;
            while c >= 2 && c < end {
                out.extend_from_slice(&d[(data_start + c - 2) * SECTOR..][..SECTOR]);
                c = next(c);
            }
            out
        };
        let entry = |bytes: &[u8], name: &[u8; 11]| {
            bytes.chunks_exact(32).take_while(|e| e[0] != 0).find(|e| e[..11] == name[..]).map(|e| {
                (le16(e, 26) as usize, le32(e, 28) as usize, e[11])
            })
        };
        let root = &d[(1 + 2 * fat_size) * SECTOR..][..4 * SECTOR];
        let (dc, _, attr) = entry(root, dir)?;
        assert!(attr & 0x10 != 0);
        let dir_bytes = chain(dc);
        assert_eq!(&dir_bytes[..11], b".          ");
        let (fc, size, _) = entry(&dir_bytes, name)?;
        let mut data = chain(fc);
        assert!(data.len() >= size && data.len() < size + SECTOR.max(1) + if size == 0 { 0 } else { 0 });
        data.truncate(size);
        Some(data)
    }

    const DIR: &[u8; 11] = b"DST210RS   ";

    #[test]
    fn creates_dir_and_appends_across_clusters() {
        let mut m = image(1280, 1);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        assert_eq!(fs.dir(DIR).unwrap(), dir, "found the second time");
        let mut expect = Vec::new();
        for i in 0..300u32 {
            let line = std::format!("{i};12,345;V;DC\r\n");
            fs.append(dir, b"LOG0001 CSV", line.as_bytes()).unwrap();
            expect.extend_from_slice(line.as_bytes());
        }
        let big: Vec<u8> = (0..10_000u32).map(|i| i as u8).collect();
        let size = fs.append(dir, b"LOG0001 CSV", &big).unwrap();
        expect.extend_from_slice(&big);
        assert_eq!(size as usize, expect.len());
        assert_eq!(fs.size(dir, b"LOG0001 CSV").unwrap(), Some(size));
        fs.append(dir, b"LOG0002 CSV", b"x").unwrap();
        assert_eq!(fs.last_number(dir, b"LOG", b"CSV").unwrap(), 2);
        drop(fs);
        assert_eq!(read_file(&m, DIR, b"LOG0001 CSV").unwrap(), expect);
        assert_eq!(read_file(&m, DIR, b"LOG0002 CSV").unwrap(), b"x");
    }

    #[test]
    fn grows_the_directory() {
        let mut m = image(1280, 1);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        for n in 0..300 {
            let name = std::format!("F{n:07}TXT");
            fs.append(dir, name.as_bytes().try_into().unwrap(), b"data").unwrap();
        }
        drop(fs);
        assert_eq!(read_file(&m, DIR, b"F0000299TXT").unwrap(), b"data");
        assert_eq!(read_file(&m, DIR, b"F0000000TXT").unwrap(), b"data");
    }

    #[test]
    fn fat12_entry_across_a_sector_boundary() {
        // 4000 clusters: entries 2730/2731 straddle FAT sectors 0 and 1.
        let mut m = image(4020, 2);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        let chunk = vec![7u8; 2729 * SECTOR];
        fs.append(dir, b"BIG     BIN", &chunk).unwrap();
        fs.append(dir, b"BIG     BIN", &vec![9u8; 4 * SECTOR]).unwrap();
        drop(fs);
        let data = read_file(&m, DIR, b"BIG     BIN").unwrap();
        assert_eq!(data.len(), 2733 * SECTOR);
        assert!(data[2729 * SECTOR..].iter().all(|&b| b == 9));
    }

    #[test]
    fn fat16_volume() {
        let mut m = image(6000, 3);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        fs.append(dir, b"A       TXT", &vec![1u8; 3 * SECTOR + 5]).unwrap();
        drop(fs);
        assert_eq!(read_file(&m, DIR, b"A       TXT").unwrap().len(), 3 * SECTOR + 5);
    }

    #[test]
    fn full_disk_and_failed_writes() {
        let mut m = image(20, 1);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        assert_eq!(fs.append(dir, b"A       TXT", &vec![0u8; 40 * SECTOR]), Err(Error::Full));
        drop(fs);
        let mut m = image(1280, 1);
        m.fail_after = Some(2);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        assert_eq!(fs.dir(DIR), Err(Error::Io));
    }

    #[test]
    fn lists_and_deletes() {
        let mut m = image(1280, 1);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        assert_eq!(fs.find_dir(DIR), Ok(None));
        let free = fs.free().unwrap();
        let dir = fs.dir(DIR).unwrap();
        assert_eq!(fs.find_dir(DIR), Ok(Some(dir)));
        fs.append(dir, b"SAVED   TXT", b"one").unwrap();
        fs.append(dir, b"LOG0001 CSV", &vec![5u8; 3 * SECTOR]).unwrap();
        fs.append(dir, b"LOG0002 CSV", b"two").unwrap();
        let mut out = [FileInfo::default(); 2];
        assert_eq!(fs.list(dir, &mut out), Ok(3));
        assert_eq!(out[1], FileInfo { name: *b"LOG0001 CSV", size: 3 * SECTOR as u32 });
        assert_eq!(fs.free().unwrap(), free - 6 * SECTOR as u32);
        assert_eq!(fs.delete(dir, b"LOG0001 CSV"), Ok(true));
        assert_eq!(fs.delete(dir, b"LOG0001 CSV"), Ok(false));
        assert_eq!(fs.free().unwrap(), free - 3 * SECTOR as u32, "clusters given back");
        assert_eq!(fs.list(dir, &mut out), Ok(2));
        assert_eq!(out[0].name, *b"SAVED   TXT");
        assert_eq!(out[1].name, *b"LOG0002 CSV");
        // The freed clusters are used again, and the rest stays readable.
        fs.append(dir, b"LOG0003 CSV", &vec![6u8; 2 * SECTOR]).unwrap();
        drop(fs);
        assert_eq!(read_file(&m, DIR, b"LOG0002 CSV").unwrap(), b"two");
        assert_eq!(read_file(&m, DIR, b"LOG0003 CSV").unwrap(), vec![6u8; 2 * SECTOR]);
        assert!(read_file(&m, DIR, b"LOG0001 CSV").is_none());
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        for n in 0..200 {
            let name = std::format!("F{n:07}TXT");
            fs.append(dir, name.as_bytes().try_into().unwrap(), b"data").unwrap();
        }
        let mut ring = [FileInfo::default(); 48];
        assert_eq!(fs.list(dir, &mut ring), Ok(203));
        assert_eq!(&ring[202 % 48].name, b"F0000199TXT", "the newest kept");
        assert_eq!(fs.delete_all(dir), Ok(203));
        assert_eq!(fs.list(dir, &mut ring), Ok(0));
        assert_eq!(fs.free().unwrap(), free - SECTOR as u32 * 2, "only the folder (grown to 2 clusters) left");
        drop(fs);
        assert!(read_file(&m, DIR, b"F0000199TXT").is_none());
    }

    #[test]
    fn repairs_the_fat() {
        let mut m = image(1280, 1);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        let dir = fs.dir(DIR).unwrap();
        fs.append(dir, b"A       TXT", &vec![1u8; 3 * SECTOR + 5]).unwrap();
        fs.append(dir, b"B       TXT", b"bee").unwrap();
        fs.append(dir, b"EMPTY   TXT", b"").unwrap();
        let logo = fs.dir(b"LOGO       ").unwrap();
        fs.append(logo, b"L       BMP", &vec![2u8; 9 * SECTOR]).unwrap();
        drop(fs);
        let good = m.data.clone();
        // Copy 1 erased, as a write that failed after the erase leaves it.
        m.data[SECTOR..2 * SECTOR].fill(0xFF);
        assert_eq!(Fs::health(&mut m, sc()), Ok(Health::FromCopy));
        assert_eq!(Fs::mount(&mut m, sc()).err(), Some(Error::Corrupt), "no writing on a damaged FAT");
        assert_eq!(Fs::repair(&mut m, sc()), Ok(0));
        assert!(m.data == good, "copy 2 restored copy 1");
        // Both copies blank: rebuilt from the folders.
        m.data[SECTOR..3 * SECTOR].fill(0xFF);
        assert_eq!(Fs::health(&mut m, sc()), Ok(Health::Blank));
        assert_eq!(Fs::repair(&mut m, sc()), Ok(1 + 4 + 1 + 1 + 9));
        assert!(m.data == good, "rebuilt FAT matches the one written");
        assert_eq!(read_file(&m, b"LOGO       ", b"L       BMP").unwrap().len(), 9 * SECTOR);
        let mut fs = Fs::mount(&mut m, sc()).unwrap();
        fs.append(dir, b"B       TXT", b"!").unwrap();
        drop(fs);
        assert_eq!(read_file(&m, DIR, b"B       TXT").unwrap(), b"bee!");
        // Two files claiming the same cluster: nothing is written.
        m.data[SECTOR..3 * SECTOR].fill(0xFF);
        let e = m.data.windows(11).position(|w| w == b"B       TXT").unwrap();
        m.data[e + 26..e + 28].copy_from_slice(&4u16.to_le_bytes());
        let writes = m.writes.len();
        assert_eq!(Fs::repair(&mut m, sc()), Err(Error::Corrupt));
        assert_eq!(m.writes.len(), writes);
        // Anything else is left alone.
        m.data[SECTOR] = 0x12;
        assert_eq!(Fs::health(&mut m, sc()), Ok(Health::Odd));
        assert_eq!(Fs::repair(&mut m, sc()), Err(Error::Corrupt));
    }

    #[test]
    fn refuses_other_formats() {
        let mut m = image(1280, 1);
        m.data[11..13].copy_from_slice(&512u16.to_le_bytes());
        assert!(matches!(Fs::mount(&mut m, sc()), Err(Error::NoVolume)));
    }
}
