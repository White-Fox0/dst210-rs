//! USB: the factory user disk (disk 2 of the external flash) as a read-only
//! mass storage device.

use dst_core::msc::{Disk, Msc, BLOCK, PACKET};
use usb_device::class_prelude::*;
use usb_device::control::{Recipient, RequestType};
use usb_device::prelude::*;

use crate::{flash, hw};

/// The factory user disk: the first 5 MB of the external flash.
const DISK2_BLOCKS: u32 = 0x50_0000 / BLOCK as u32;

pub struct FlashDisk;

impl Disk for FlashDisk {
    fn blocks(&self) -> u32 {
        DISK2_BLOCKS
    }
    fn read(&mut self, lba: u32, buf: &mut [u8; BLOCK]) {
        if lba < DISK2_BLOCKS {
            flash::read(lba * BLOCK as u32, buf);
        } else {
            buf.fill(0);
        }
    }
}

pub struct Usb;

// SAFETY: the addresses are the chip's USB registers and packet memory,
// used by nothing else.
unsafe impl stm32_usbd::UsbPeripheral for Usb {
    const REGISTERS: *const () = 0x4000_5C00 as *const ();
    const DP_PULL_UP_FEATURE: bool = false;
    const EP_MEMORY: *const () = 0x4000_6000 as *const ();
    const EP_MEMORY_SIZE: usize = 512;
    // Each 16-bit half-word sits in its own 32-bit word (STM32F1 layout,
    // as the factory firmware uses it); in stm32-usbd terms that is NOT 2x16.
    const EP_MEMORY_ACCESS_2X16: bool = false;

    fn enable() {
        hw::usb_enable();
        // Invisible to the host until the USB screen is opened.
        hw::usb_connect(false);
    }

    fn startup_delay() {
        hw::delay_us(10);
    }
}

pub type Bus = stm32_usbd::UsbBus<Usb>;

pub struct MscClass<'a> {
    iface: InterfaceNumber,
    ep_in: EndpointIn<'a, Bus>,
    ep_out: EndpointOut<'a, Bus>,
    pub msc: Msc,
}

impl<'a> MscClass<'a> {
    pub fn new(alloc: &'a UsbBusAllocator<Bus>) -> Self {
        MscClass {
            iface: alloc.interface(),
            ep_in: alloc.bulk(PACKET as u16),
            ep_out: alloc.bulk(PACKET as u16),
            msc: Msc::new(),
        }
    }

    /// Moves packets between the endpoints and the protocol.
    pub fn pump(&mut self, disk: &mut impl Disk) {
        let mut p = [0u8; PACKET];
        if let Ok(n) = self.ep_out.read(&mut p) {
            self.msc.on_out(&p[..n], disk);
        }
        if let Some(packet) = self.msc.pending_in(disk) {
            if self.ep_in.write(packet).is_ok() {
                self.msc.in_sent();
            }
        }
    }

    fn ours(&self, r: &control::Request) -> bool {
        r.request_type == RequestType::Class
            && r.recipient == Recipient::Interface
            && r.index == u8::from(self.iface) as u16
    }
}

impl UsbClass<Bus> for MscClass<'_> {
    fn get_configuration_descriptors(&self, w: &mut DescriptorWriter) -> usb_device::Result<()> {
        // Mass storage, SCSI transparent command set, bulk-only transport.
        w.interface(self.iface, 0x08, 0x06, 0x50)?;
        w.endpoint(&self.ep_in)?;
        w.endpoint(&self.ep_out)
    }

    fn reset(&mut self) {
        self.msc.reset();
    }

    fn control_in(&mut self, xfer: ControlIn<Bus>) {
        // GET MAX LUN: one unit.
        if self.ours(xfer.request()) && xfer.request().request == 0xFE {
            xfer.accept_with(&[0]).ok();
        }
    }

    fn control_out(&mut self, xfer: ControlOut<Bus>) {
        // BULK-ONLY MASS STORAGE RESET.
        if self.ours(xfer.request()) && xfer.request().request == 0xFF {
            self.msc.reset();
            xfer.accept().ok();
        }
    }
}

/// pid.codes test VID/PID, for development.
pub fn device(alloc: &UsbBusAllocator<Bus>) -> UsbDevice<'_, Bus> {
    let strings = StringDescriptors::default()
        .manufacturer("dst210-rs")
        .product("DST-210 disk")
        .serial_number("0001");
    UsbDeviceBuilder::new(alloc, UsbVidPid(0x1209, 0x0001))
        .strings(&[strings])
        .expect("one language")
        .max_packet_size_0(64)
        .expect("valid size")
        .build()
}
