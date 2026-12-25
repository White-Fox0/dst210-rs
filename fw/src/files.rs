//! File work on the factory user disk: SAVED.TXT and CSV logs in DST210RS/.

use dst_core::app::{App, FileList, Job, WriteDiag, FILES_SHOWN};
use dst_core::fat::{Error, Fs, Health, Scratch, Sectors, SECTOR};
use dst_core::record;
use dst_core::view::{self, Kind};

use crate::flash;

const DIR: &[u8; 11] = b"DST210RS   ";
const SAVED: &[u8; 11] = b"SAVED   TXT";

/// Disk 2 of the external flash as sectors; its boot sector is read only.
struct Disk2<'a>(&'a mut WriteDiag);

impl Sectors for Disk2<'_> {
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) {
        flash::read(lba * SECTOR as u32, buf);
    }
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> bool {
        let addr = lba * SECTOR as u32;
        flash::WRITABLE.contains(&addr) && flash::write_sector(addr, buf, self.0)
    }
}

use record::log_name;

/// Buffers of the file system, beside the frame buffer: off the 64 KB that
/// holds the stack.
#[link_section = ".framebuffer"]
static mut SCRATCH: Shared = Shared(Scratch::new());

/// Aligned for the spectrum's numbers, which use the same bytes between
/// file operations (nothing of a file system stays in them from one
/// operation to the next: each mounts afresh).
#[repr(C, align(4))]
struct Shared(Scratch);

const _: () = assert!(core::mem::size_of::<Scratch>() >= core::mem::size_of::<[f32; dst_core::scope::FFT_N]>());

/// The scratch buffers. Only one file operation runs at a time, from the
/// main loop, so there is never a second borrow alive.
fn scratch() -> &'static mut Scratch {
    // SAFETY: single core, no interrupts, and callers do not nest (see above).
    unsafe { &mut (*core::ptr::addr_of_mut!(SCRATCH)).0 }
}

/// The spectrum's work space: the scratch bytes, between file operations
/// (the main loop works out a spectrum and runs a file job at different
/// times, and keeps neither borrow past its own step).
pub fn fft_work() -> &'static mut [f32; dst_core::scope::FFT_N] {
    // SAFETY: as for `scratch`; aligned by `Shared`, large enough (checked
    // above), and any bytes are a valid f32.
    unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH).cast::<[f32; dst_core::scope::FFT_N]>() }
}

/// State of the FAT on disk 2.
#[inline(never)]
pub fn health() -> Result<Health, Error> {
    Fs::health(Disk2(&mut WriteDiag::default()), scratch())
}

/// The files of DST210RS and the free space.
#[inline(never)]
pub fn list() -> Result<FileList, Error> {
    let mut diag = WriteDiag::default();
    let mut fs = Fs::mount(Disk2(&mut diag), scratch())?;
    let mut l = FileList::EMPTY;
    l.free = fs.free()?;
    if let Some(dir) = fs.find_dir(DIR)? {
        l.total = fs.list(dir, &mut l.files)?;
        if l.total > FILES_SHOWN {
            l.files.rotate_left(l.total % FILES_SHOWN);
        }
    }
    Ok(l)
}

/// Does the job; the number it reports goes to `App::job_done`.
#[inline(never)]
pub fn run(job: Job, app: &mut App, diag: &mut WriteDiag) -> Result<u32, Error> {
    if matches!(job, Job::Repair) {
        return Fs::repair(Disk2(diag), scratch());
    }
    let mut fs = Fs::mount(Disk2(diag), scratch())?;
    let dir = fs.dir(DIR)?;
    match job {
        Job::Save(s) => {
            let size = fs.size(dir, SAVED)?.unwrap_or(0);
            let n = size / record::SAVED_LINE as u32 + 1;
            fs.append(dir, SAVED, record::saved_line(n, &s).as_bytes())?;
            Ok(n)
        }
        Job::StartLog => {
            let n = fs.last_number(dir, b"LOG", b"CSV")? + 1;
            if n > 9999 {
                return Err(Error::DirFull);
            }
            fs.append(dir, &log_name(n), record::CSV_HEADER.as_bytes())?;
            Ok(n)
        }
        Job::Repair => Ok(0),
        Job::Screenshot => {
            let n = fs.last_number(dir, b"SCR", b"BMP")? + 1;
            if n > 9999 {
                return Err(Error::DirFull);
            }
            let name = record::numbered(b"SCR", n, b"BMP");
            let px = crate::lcd::pixels();
            fs.append(dir, &name, &view::bmp_header(crate::lcd::W as u32, crate::lcd::H as u32))?;
            fs.append(dir, &name, px)?;
            Ok(n)
        }
        Job::SaveCal => {
            const NAME: &[u8; 11] = b"STOCKCALTXT";
            let _ = fs.delete(dir, NAME);
            // The factory settings page, 16 bytes a line in hex.
            let mut out = [0u8; 16 * 64];
            let mut len = 0;
            for line in 0..16 {
                let mut l = dst_core::record::Line::<64>::new();
                let _ = core::fmt::Write::write_fmt(&mut l, format_args!("{:08X}:", 0x0800_6000 + line * 16));
                for i in 0..16 {
                    // SAFETY: internal flash, always readable.
                    let b = unsafe { core::ptr::read_volatile((0x0800_6000 + line * 16 + i) as *const u8) };
                    let _ = core::fmt::Write::write_fmt(&mut l, format_args!(" {b:02X}"));
                }
                let _ = core::fmt::Write::write_str(&mut l, "\r\n");
                out[len..len + l.len].copy_from_slice(l.as_bytes());
                len += l.len;
            }
            fs.append(dir, NAME, &out[..len])?;
            Ok(0)
        }
        Job::SaveWave(held) => {
            let n = fs.last_number(dir, b"WAV", b"CSV")? + 1;
            if n > 9999 {
                return Err(Error::DirFull);
            }
            let cal = crate::scope::calibration();
            let mut csv = dst_core::scope::WaveCsv::new(crate::scope::buf(), &held, &cal);
            fs.append_with(dir, &record::numbered(b"WAV", n, b"CSV"), &mut |out| csv.fill(out))?;
            Ok(n)
        }
        Job::Open | Job::Page => {
            let Some(v) = &mut app.opened else { return Ok(0) };
            let name = v.name;
            let mut failed = None;
            let mut read = |f: &mut dyn FnMut(&[u8]) -> bool| {
                if let Err(e) = fs.read(dir, &name, 0, f) {
                    failed = Some(e);
                }
            };
            match (job, v.kind) {
                (Job::Open, Kind::Picture) => {
                    let mut head = [0u8; view::BMP_HEADER];
                    let mut got = 0;
                    read(&mut |b| {
                        let n = b.len().min(head.len() - got);
                        head[got..got + n].copy_from_slice(&b[..n]);
                        got += n;
                        got < head.len()
                    });
                    v.picture = view::bmp_check(&head, crate::lcd::W as u32, crate::lcd::H as u32);
                }
                (Job::Open, Kind::Log) => {
                    v.graph = view::graph(&mut read);
                    if v.graph.is_none() {
                        v.graph_on = false;
                        view::page(v, &mut read);
                    }
                }
                _ => view::page(v, &mut read),
            }
            failed.map_or(Ok(0), Err)
        }
        Job::Delete(name) => Ok(fs.delete(dir, &name)? as u32),
        Job::DeleteAll => fs.delete_all(dir),
        Job::Flush | Job::StopLog => {
            let Some(log) = &app.log else { return Ok(0) };
            if log.buf.len > 0 {
                fs.append(dir, &log_name(log.number), log.buf.as_bytes())?;
            }
            Ok(0)
        }
    }
}

/// Draws the screenshot `name` (checked by `Job::Open`) into the frame.
#[inline(never)]
pub fn picture(name: &[u8; 11], top_down: bool, frame: &mut [u8]) {
    let mut diag = WriteDiag::default();
    let Ok(mut fs) = Fs::mount(Disk2(&mut diag), scratch()) else { return };
    let Ok(Some(dir)) = fs.find_dir(DIR) else { return };
    let row = crate::lcd::W * 2;
    let rows = frame.len() / row;
    let mut at = 0;
    let _ = fs.read(dir, name, view::BMP_HEADER as u32, |b| {
        for &byte in b {
            // Rows from the bottom in a picture stored that way.
            let (y, x) = (at / row, at % row);
            let y = if top_down { y } else { rows - 1 - y };
            frame[y * row + x] = byte;
            at += 1;
            if at == frame.len() {
                return false;
            }
        }
        true
    });
}
