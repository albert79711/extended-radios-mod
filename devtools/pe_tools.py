#!/usr/bin/env python3
"""Small read-only helpers for game_scarlett_master.exe (Xbox 1.0.2.1).

Usage:
    python3 devtools/pe_tools.py info  <exe>
    python3 devtools/pe_tools.py xref  <exe> "Radio_M_%d"
    python3 devtools/pe_tools.py rva   <exe> 0x5a8140
    python3 devtools/pe_tools.py disasm <exe> 0x5a8140 0x200

All addresses printed by the tools/docs are RVAs from the preferred image base
0x140000000. The title maps at that base under larp/CNF and the other runtimes.
"""
from __future__ import annotations

import struct
import sys

import pefile

PREFERRED_BASE = 0x140000000


def load(path: str):
    pe = pefile.PE(path, fast_load=True)
    return pe, open(path, "rb").read()


def rva_to_off(pe, rva: int) -> int | None:
    for s in pe.sections:
        span = max(s.Misc_VirtualSize, s.SizeOfRawData)
        if s.VirtualAddress <= rva < s.VirtualAddress + span:
            return s.PointerToRawData + (rva - s.VirtualAddress)
    return None


def off_to_rva(pe, off: int) -> int | None:
    for s in pe.sections:
        if s.PointerToRawData <= off < s.PointerToRawData + s.SizeOfRawData:
            return s.VirtualAddress + (off - s.PointerToRawData)
    return None


def cstr(data: bytes, off: int, limit: int = 200) -> str:
    end = data.find(b"\0", off, off + limit)
    if end < 0:
        end = min(len(data), off + limit)
    return data[off:end].decode("utf-8", "replace")


def find_xrefs(pe, data: bytes, text: bytes):
    string_off = data.find(text)
    if string_off < 0:
        return None, []
    target = off_to_rva(pe, string_off)
    text_sec = next(s for s in pe.sections if s.Name.startswith(b".text"))
    start = text_sec.PointerToRawData
    end = start + text_sec.SizeOfRawData
    hits = []
    for i in range(start, end - 4):
        disp = struct.unpack_from("<i", data, i)[0]
        rip = text_sec.VirtualAddress + (i - start) + 4
        if rip + disp == target:
            rva = off_to_rva(pe, i)
            hits.append((rva, data[i - 3 : i + 8].hex(" ")))
    return target, hits


def disasm(pe, data: bytes, rva: int, length: int):
    try:
        from capstone import Cs, CS_ARCH_X86, CS_MODE_64
    except ImportError:
        print("capstone is not installed; install it with: pip install capstone")
        return
    off = rva_to_off(pe, rva)
    if off is None:
        print("RVA is outside the image")
        return
    md = Cs(CS_ARCH_X86, CS_MODE_64)
    code = data[off : off + length]
    for insn in md.disasm(code, PREFERRED_BASE + rva):
        print(f"{insn.address:016x}  {insn.bytes.hex():<24}  {insn.mnemonic:<10} {insn.op_str}")


def main(argv: list[str]):
    if len(argv) < 3:
        print(__doc__)
        return 2
    cmd, path = argv[1], argv[2]
    pe, data = load(path)
    if cmd == "info":
        print(f"image base: 0x{pe.OPTIONAL_HEADER.ImageBase:x}")
        print(f"timestamp:  0x{pe.FILE_HEADER.TimeDateStamp:08x}")
        print(f"image size: 0x{pe.OPTIONAL_HEADER.SizeOfImage:x}")
        for s in pe.sections:
            print(
                f"{s.Name.decode(errors='replace').rstrip(chr(0)):10} "
                f"rva=0x{s.VirtualAddress:08x} vsize=0x{s.Misc_VirtualSize:08x} "
                f"raw=0x{s.PointerToRawData:08x} rsize=0x{s.SizeOfRawData:08x}"
            )
    elif cmd == "xref":
        target, hits = find_xrefs(pe, data, argv[3].encode())
        print(f"string rva: {target:#x}" if target is not None else "string not found")
        for rva, ctx in hits:
            print(f"  xref at rva {rva:#x}  ctx {ctx}")
    elif cmd == "rva":
        rva = int(argv[3], 0) - (PREFERRED_BASE if int(argv[3], 0) > 0x100000000 else 0)
        off = rva_to_off(pe, rva)
        print(f"rva 0x{rva:x} file offset {off:#x}" if off is not None else "not mapped")
        if off is not None:
            print(data[off : off + 32].hex(" "))
    elif cmd == "disasm":
        rva = int(argv[3], 0)
        if rva > 0x100000000:
            rva -= PREFERRED_BASE
        length = int(argv[4], 0) if len(argv) > 4 else 0x100
        disasm(pe, data, rva, length)
    else:
        print(__doc__)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
