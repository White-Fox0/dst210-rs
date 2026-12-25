"""ELF of the firmware -> flat image for the boot loader. Usage: build.py <elf> <bin>"""
import struct, sys
elf = open(sys.argv[1], 'rb').read()
phoff, = struct.unpack_from('<I', elf, 28)
size, num = struct.unpack_from('<2H', elf, 42)
image = bytearray()
for i in range(num):
    kind, off, _, paddr, filesz = struct.unpack_from('<5I', elf, phoff + i * size)
    if kind == 1 and filesz:
        at = paddr - 0x08007000
        assert 0 <= at and at + filesz <= 482 * 1024, hex(paddr)
        image.extend(b'\xff' * (at - len(image)))
        image[at:at + filesz] = elf[off:off + filesz]
image.extend(b'\x00' * (-len(image) % 512))
assert len(image) <= 482 * 1024, 'image reaches the settings page'
sp, reset = struct.unpack_from('<2I', image)
assert 0x20000000 < sp <= 0x20010000 and 0x08007000 < reset < 0x08007000 + len(image) and reset & 1
open(sys.argv[2], 'wb').write(image)
print(f'{len(image)} bytes, sp {sp:#x}, reset {reset:#x}')
