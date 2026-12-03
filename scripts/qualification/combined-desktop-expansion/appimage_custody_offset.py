"""Locate the Type-2 x86-64 AppImage filesystem without executing its ELF."""
import os
from pathlib import Path
import stat
import struct
import sys

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
SECTION = struct.Struct("<IIQQQQIIQQ")
SQUASH_HEADER = struct.Struct("<5I6H8Q")
MAX_RUNTIME = 16 * 1024 * 1024
MAX_INODES = 8192


def offset(source, size):
    header = source.read(ELF_HEADER.size)
    if len(header) != ELF_HEADER.size:
        raise ValueError("Short ELF header")
    fields = ELF_HEADER.unpack(header)
    ident, executable, machine, version, _, _, section_table, _, header_size, _, _, width, count, _ = fields
    if (ident[:7] != b"\x7fELF\x02\x01\x01" or ident[8:11] != b"AI\x02"
            or executable not in (2, 3) or machine != 62 or version != 1
            or header_size != ELF_HEADER.size or width != SECTION.size
            or section_table < header_size or not 1 <= count <= 4096):
        raise ValueError("Unsupported Type-2 ELF layout")
    end = section_table + width * count
    if end > min(size - SQUASH_HEADER.size, MAX_RUNTIME):
        raise ValueError("Unbounded section table")
    source.seek(end - width)
    last = SECTION.unpack(source.read(width))
    start = max(end, last[4] + last[5])
    if start > min(size - SQUASH_HEADER.size, MAX_RUNTIME):
        raise ValueError("Unbounded AppImage runtime")
    source.seek(start)
    fields = SQUASH_HEADER.unpack(source.read(SQUASH_HEADER.size))
    magic, inodes = fields[:2]
    major, minor = fields[9:11]
    used = fields[12]
    if (magic != int.from_bytes(b"hsqs", "little") or (major, minor) != (4, 0)
            or not 1 <= inodes <= MAX_INODES or not SQUASH_HEADER.size <= used <= size - start):
        raise ValueError("AppImage SquashFS superblock is invalid or exceeds the reviewed input bounds")
    return start


if __name__ == "__main__":
    image = Path(sys.argv[1])
    fd = os.open(image, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        entry = os.fstat(source.fileno())
        if not stat.S_ISREG(entry.st_mode):
            raise ValueError("Expected an admitted regular AppImage")
        print(offset(source, entry.st_size))
