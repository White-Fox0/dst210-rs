//! ST7789V panel, 320x240, on the 16-bit external memory bus.

use crate::hw::{delay_ms, pd, pe, rd, wr};
use core::ptr::write_volatile;
use embedded_graphics::{pixelcolor::Rgb565, prelude::*, primitives::Rectangle};

pub const W: usize = 320;
pub const H: usize = 240;

const CMD: *mut u16 = 0x6001_FFFE as *mut u16;
const DATA: *mut u16 = 0x6002_0000 as *mut u16;

fn cmd(c: u8, data: &[u8]) {
    // SAFETY: fixed bus addresses of the panel, enabled in `init`.
    unsafe {
        write_volatile(CMD, c as u16);
        data.iter().for_each(|&d| write_volatile(DATA, d as u16));
    }
}

fn window() {
    cmd(0x2A, &[0, 0, 1, 0x3F]);
    cmd(0x2B, &[0, 0, 0, 0xEF]);
    cmd(0x2C, &[]);
}

pub fn init() {
    let reset = pd(6);
    for n in [0, 1, 4, 5, 7, 8, 9, 10, 11, 14, 15] {
        pd(n).alternate();
    }
    (7..16).for_each(|n| pe(n).alternate());
    reset.set(true);
    reset.output();

    wr(0xA000_0000, 0x5010);
    wr(0xA000_0004, 0x0202_0424);
    wr(0xA000_0104, 0x202);
    wr(0xA000_0220, rd(0xA000_0220) & 0xFFFF_0000 | 8);
    wr(0xA000_0000, 0x5011);

    delay_ms(10);
    reset.set(false);
    delay_ms(20);
    reset.set(true);
    delay_ms(20);

    cmd(0x11, &[]);
    delay_ms(120);
    cmd(0x36, &[0xA0]);
    cmd(0x3A, &[0x05]);
    cmd(0xB2, &[0x0C, 0x0C, 0x00, 0x33, 0x33]);
    cmd(0xB7, &[0x35]);
    cmd(0xBB, &[0x28]);
    cmd(0xC0, &[0x2C]);
    cmd(0xC2, &[0x01]);
    cmd(0xC3, &[0x0B]);
    cmd(0xC4, &[0x20]);
    cmd(0xC6, &[0x0F]);
    cmd(0xD0, &[0xA4, 0xA1]);
    cmd(0xE0, &[
        0xD0, 0x01, 0x08, 0x0F, 0x11, 0x2A, 0x36, 0x55, 0x44, 0x3A, 0x0B, 0x06, 0x11, 0x20,
    ]);
    cmd(0xE1, &[
        0xD0, 0x02, 0x07, 0x0A, 0x0B, 0x18, 0x34, 0x43, 0x4A, 0x2B, 0x1B, 0x1C, 0x22, 0x1F,
    ]);
    fill(Rgb565::BLACK);
    cmd(0x29, &[]);
}

/// Fills the panel directly, without the frame buffer.
pub fn fill(c: Rgb565) {
    window();
    for _ in 0..W * H {
        // SAFETY: panel data address.
        unsafe { write_volatile(DATA, c.into_storage()) };
    }
}

#[link_section = ".framebuffer"]
static mut PIXELS: [u16; W * H] = [0; W * H];

pub struct Frame(&'static mut [u16; W * H]);

/// The frame as bytes (little-endian 5-6-5), for a screenshot between
/// drawings.
pub fn pixels() -> &'static [u8] {
    // SAFETY: read only while nothing draws (the main loop runs jobs
    // between frames).
    unsafe { core::slice::from_raw_parts((&raw const PIXELS).cast::<u8>(), W * H * 2) }
}

impl Frame {
    /// `None` if the chip is not configured for 224 KB of SRAM.
    ///
    /// # Safety
    /// Call once.
    pub unsafe fn take() -> Option<Self> {
        if rd(0x1FFF_F810) & 0xFF != 0xFE {
            return None;
        }
        Some(Frame(&mut *(&raw mut PIXELS)))
    }

    /// The pixels as bytes, little-endian 5-6-5, rows from the top.
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: u16 to bytes of the same memory, borrowed through self.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast::<u8>(), W * H * 2) }
    }

    pub fn pixels_mut(&mut self) -> &mut [u16] {
        &mut self.0[..]
    }

    pub fn flush(&self) {
        window();
        for &p in self.0.iter() {
            // SAFETY: panel data address.
            unsafe { write_volatile(DATA, p) };
        }
    }
}

impl OriginDimensions for Frame {
    fn size(&self) -> Size {
        Size::new(W as u32, H as u32)
    }
}

impl DrawTarget for Frame {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I: IntoIterator<Item = Pixel<Rgb565>>>(&mut self, px: I) -> Result<(), Self::Error> {
        for Pixel(p, c) in px {
            if (0..W as i32).contains(&p.x) && (0..H as i32).contains(&p.y) {
                self.0[p.y as usize * W + p.x as usize] = c.into_storage();
            }
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, c: Rgb565) -> Result<(), Self::Error> {
        let a = area.intersection(&self.bounding_box());
        let (x, w) = (a.top_left.x as usize, a.size.width as usize);
        for y in a.rows() {
            let start = y as usize * W + x;
            self.0[start..start + w].fill(c.into_storage());
        }
        Ok(())
    }
}
