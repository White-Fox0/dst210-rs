//! Read-only look at the external flash: which parts the factory FAT disks use.
//!
//! The factory firmware keeps two FatFs volumes on the SPI flash: disk 2 (the
//! user's USB disk) from address 0 and disk 3 (system files) from 5 MB, both
//! with 4096-byte sectors.

/// Where the factory volumes start.
pub const VOLUME_BASE: [u32; 2] = [0, 0x50_0000];
pub const BLOCK: usize = 4096;
const MAX_ENTRIES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Entry {
    /// 8.3 name as stored, space padded.
    pub name: [u8; 11],
    pub size: u32,
    pub dir: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Volume {
    pub base: u32,
    /// 12, 16 or 32.
    pub fat: u8,
    pub sector: u16,
    pub per_cluster: u8,
    pub sectors: u32,
    pub label: [u8; 11],
    pub entries: [Entry; MAX_ENTRIES],
    pub count: u8,
    /// Root entries beyond `entries`.
    pub more: bool,
    /// What the FAT says about the clusters (FAT12/16 only).
    pub usage: Option<Usage>,
}

/// Cluster counts from the first FAT.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    pub clusters: u32,
    pub free: u32,
    /// Ends of chains: one per file or directory on a sound disk.
    pub ends: u32,
    pub bad: u32,
    /// Links to other clusters.
    pub links: u32,
    /// Entries pointing outside the disk.
    pub wild: u32,
    /// Both FAT copies hold the same bytes (true with one copy).
    pub copies_match: bool,
    /// First bytes of the FAT: media byte and the two reserved entries.
    pub head: [u8; 4],
}

impl Volume {
    pub fn bytes(&self) -> u32 {
        self.sectors * self.sector as u32
    }
    pub fn end(&self) -> u32 {
        self.base + self.bytes()
    }
}

/// A range no factory volume covers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Gap {
    pub start: u32,
    pub len: u32,
    /// First and last 4 KB read back as erased (0xFF).
    pub erased: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Info {
    pub jedec: [u8; 3],
    pub volumes: [Option<Volume>; 2],
    pub gaps: [Option<Gap>; 2],
}

impl Info {
    /// Capacity from the JEDEC id, bytes.
    pub fn capacity(&self) -> Option<u32> {
        let n = self.jedec[2];
        (0x10..=0x20).contains(&n).then(|| 1u32 << n)
    }
}

fn u16_at(b: &[u8], i: usize) -> u32 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u32
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Boot sector fields: the volume and the byte offset of its root directory.
pub fn boot(base: u32, b: &[u8]) -> Option<(Volume, u32)> {
    if b.len() < 512 || b[510] != 0x55 || b[511] != 0xAA {
        return None;
    }
    let sector = u16_at(b, 11);
    let per_cluster = b[13] as u32;
    let reserved = u16_at(b, 14);
    let fats = b[16] as u32;
    let root_count = u16_at(b, 17);
    let sectors = match u16_at(b, 19) {
        0 => u32_at(b, 32),
        n => n,
    };
    let fat_size = match u16_at(b, 22) {
        0 => u32_at(b, 36),
        n => n,
    };
    if !(512..=4096).contains(&sector) || !sector.is_power_of_two() || per_cluster == 0 || fats == 0 {
        return None;
    }
    let root_sectors = (root_count * 32).div_ceil(sector);
    let data_start = reserved + fats * fat_size + root_sectors;
    let clusters = sectors.checked_sub(data_start)? / per_cluster;
    let fat = if clusters < 4085 { 12 } else if clusters < 65525 { 16 } else { 32 };
    let root = if fat == 32 {
        data_start + (u32_at(b, 44).max(2) - 2) * per_cluster
    } else {
        reserved + fats * fat_size
    };
    let v = Volume {
        base,
        fat,
        sector: sector as u16,
        per_cluster: per_cluster as u8,
        sectors,
        label: [b' '; 11],
        entries: [Entry::default(); MAX_ENTRIES],
        count: 0,
        more: false,
        usage: None,
    };
    Some((v, root * sector))
}

/// Fills the label and entries from the first block of the root directory.
pub fn list_root(v: &mut Volume, dir: &[u8]) {
    for e in dir.chunks_exact(32) {
        let attr = e[11];
        match e[0] {
            0 => break,
            0xE5 => continue,
            _ if attr & 0x0F == 0x0F => continue,
            _ => {}
        }
        let mut name = [0; 11];
        name.copy_from_slice(&e[..11]);
        if attr & 0x08 != 0 {
            v.label = name;
        } else if (v.count as usize) < MAX_ENTRIES {
            v.entries[v.count as usize] = Entry { name, size: u32_at(e, 28), dir: attr & 0x10 != 0 };
            v.count += 1;
        } else {
            v.more = true;
        }
    }
}

/// Counts the FAT entries of the volume whose boot sector is `b`.
fn usage(base: u32, b: &[u8], read: &mut impl FnMut(u32, &mut [u8])) -> Option<Usage> {
    let (v, _) = boot(base, b)?;
    if v.fat == 32 {
        return None;
    }
    let sector = v.sector as u32;
    let reserved = u16_at(b, 14);
    let fats = b[16] as u32;
    let fat_size = u16_at(b, 22);
    let root_sectors = (u16_at(b, 17) * 32).div_ceil(sector);
    let clusters = (v.sectors - (reserved + fats * fat_size + root_sectors)) / v.per_cluster as u32;
    let fat = base + reserved * sector;
    let mut u = Usage { clusters, copies_match: true, ..Usage::default() };
    read(fat, &mut u.head);
    let (end, bad) = if v.fat == 12 { (0xFF8, 0xFF7) } else { (0xFFF8, 0xFFF7) };
    let mut pair = [0u8; 2];
    for c in 2..clusters + 2 {
        let off = if v.fat == 12 { c + c / 2 } else { 2 * c };
        read(fat + off, &mut pair);
        let w = u16::from_le_bytes(pair) as u32;
        let e = match v.fat {
            12 if c & 1 != 0 => w >> 4,
            12 => w & 0xFFF,
            _ => w,
        };
        match e {
            0 => u.free += 1,
            e if e >= end => u.ends += 1,
            e if e == bad => u.bad += 1,
            e if (2..clusters + 2).contains(&e) => u.links += 1,
            _ => u.wild += 1,
        }
    }
    if fats > 1 {
        let (mut a, mut c) = ([0u8; 64], [0u8; 64]);
        for at in (0..fat_size * sector).step_by(64) {
            read(fat + at, &mut a);
            read(fat + fat_size * sector + at, &mut c);
            if a != c {
                u.copies_match = false;
                break;
            }
        }
    }
    Some(u)
}

/// Reads the volumes and checks what lies outside them, through `read`.
pub fn probe(jedec: [u8; 3], read: &mut impl FnMut(u32, &mut [u8]), buf: &mut [u8; BLOCK]) -> Info {
    let mut info = Info { jedec, volumes: [None; 2], gaps: [None; 2] };
    for (slot, &base) in info.volumes.iter_mut().zip(&VOLUME_BASE) {
        read(base, buf);
        if let Some((mut v, root)) = boot(base, buf) {
            v.usage = usage(base, buf, read);
            read(base + root, buf);
            list_root(&mut v, buf);
            *slot = Some(v);
        }
    }
    let ends = [0, 1].map(|i| info.volumes[i].map_or(VOLUME_BASE[i], |v| v.end()));
    let limits = [VOLUME_BASE[1], info.capacity().unwrap_or(0)];
    for i in 0..2 {
        let (start, stop) = (ends[i], limits[i]);
        if stop <= start {
            continue;
        }
        let start = start.next_multiple_of(BLOCK as u32);
        let len = stop.saturating_sub(start);
        if len < BLOCK as u32 {
            continue;
        }
        let mut erased = true;
        for at in [start, stop - BLOCK as u32] {
            read(at, buf);
            erased &= buf.iter().all(|&b| b == 0xFF);
        }
        info.gaps[i] = Some(Gap { start, len, erased });
    }
    info
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Minimal FAT12 volume: boot sector at 0, one FAT, root at sector 2.
    pub fn volume(sectors: u16, names: &[(&[u8; 11], u8)]) -> std::vec::Vec<u8> {
        let mut img = std::vec![0u8; BLOCK * 3];
        let b = &mut img[..512];
        b[11..13].copy_from_slice(&4096u16.to_le_bytes());
        b[13] = 1;
        b[14..16].copy_from_slice(&1u16.to_le_bytes());
        b[16] = 1;
        b[17..19].copy_from_slice(&128u16.to_le_bytes());
        b[19..21].copy_from_slice(&sectors.to_le_bytes());
        b[22..24].copy_from_slice(&1u16.to_le_bytes());
        b[510] = 0x55;
        b[511] = 0xAA;
        for (i, (name, attr)) in names.iter().enumerate() {
            let e = &mut img[BLOCK * 2 + i * 32..][..32];
            e[..11].copy_from_slice(*name);
            e[11] = *attr;
            e[28..32].copy_from_slice(&1234u32.to_le_bytes());
        }
        img
    }

    #[test]
    fn finds_volumes_and_free_space() {
        let mut flash = std::vec![0xFFu8; 8 << 20];
        let d2 = volume(1000, &[(b"DISK       ", 8), (b"LOGO       ", 0x10), (b"SCREEN     ", 0x10)]);
        let d3 = volume(256, &[(b"SYS     BIN", 0x20)]);
        flash[..d2.len()].copy_from_slice(&d2);
        flash[0x50_0000..][..d3.len()].copy_from_slice(&d3);
        let mut read = |at: u32, buf: &mut [u8]| buf.copy_from_slice(&flash[at as usize..][..buf.len()]);
        let info = probe([0xEF, 0x40, 0x17], &mut read, &mut [0; BLOCK]);
        assert_eq!(info.capacity(), Some(8 << 20));
        let v2 = info.volumes[0].unwrap();
        assert_eq!((v2.fat, v2.sector, v2.sectors, v2.count), (12, 4096, 1000, 2));
        assert_eq!(&v2.label, b"DISK       ");
        assert!(v2.entries[0].dir && !v2.more);
        let u = v2.usage.unwrap();
        assert_eq!((u.clusters, u.free, u.ends, u.copies_match), (997, 997, 0, true));
        let v3 = info.volumes[1].unwrap();
        assert_eq!((v3.count, v3.entries[0].size, v3.entries[0].dir), (1, 1234, false));
        assert_eq!(info.gaps[0], Some(Gap { start: 1000 * 4096, len: 0x50_0000 - 1000 * 4096, erased: true }));
        assert_eq!(info.gaps[1], Some(Gap { start: 0x60_0000, len: 0x20_0000, erased: true }));
    }

    #[test]
    fn blank_flash() {
        let mut read = |_: u32, buf: &mut [u8]| buf.fill(0xFF);
        let info = probe([0xFF; 3], &mut read, &mut [0; BLOCK]);
        assert_eq!(info.volumes, [None, None]);
        assert!(info.gaps[0].is_some_and(|g| g.erased) && info.gaps[1].is_none());
    }
}
