/* 0x08000000..0x08006000 factory boot loader, 0x08006000..0x08007000 factory
   settings and calibration: neither belongs to this firmware. */
MEMORY
{
  /* Ends where the settings page (0x0807F800, 2 KB) begins. */
  FLASH : ORIGIN = 0x08007000, LENGTH = 482K
  /* Present in every SRAM configuration of the chip. */
  RAM   : ORIGIN = 0x20000000, LENGTH = 64K
  /* Frame buffer; needs the 224 KB configuration (checked at run time). */
  FBRAM : ORIGIN = 0x20010000, LENGTH = 160K
}

SECTIONS
{
  .framebuffer (NOLOAD) : ALIGN(4)
  {
    *(.framebuffer);
  } > FBRAM
}
