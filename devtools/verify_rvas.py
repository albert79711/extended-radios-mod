#!/usr/bin/env python3
"""Verify every RVA and entry-byte signature the runtime mod relies on.

    python3 devtools/verify_rvas.py /path/to/game_scarlett_master.exe

The list below is deliberately explicit: if the title build changes, this fails
before the mod DLL can write a hook into the wrong function.
"""
from __future__ import annotations

import sys

import pefile

RVAS = {
    "g_RadioStationManager": (0x0AB5_CDF8, None),
    "g_RadioAudioEntity": (0x0AA2_82E0, None),
    "InitStations": (
        0x01DF_F060,
        "41 57 41 56 56 57 53 48 81 EC E0 00 00 00",
    ),
    "audRadioStation::Init": (
        0x0242_ECB0,
        "41 57 41 56 41 54 56 57 55 53 48 81 EC 80 00 00 00",
    ),
    "audRadioStation::Update": (
        0x050E_55F0,
        "56 57 48 81 EC 98 00 00 00 48 89 CE",
    ),
    "station track add": (
        0x014D_88E0,
        "41 57 41 56 56 57 55 53 48 83 EC 38",
    ),
    "station track registry insert": (
        0x0133_AC30,
        "41 57 41 56 56 57 55 53 48 83 EC 28",
    ),
    "audMixerSubmix::SetOutputVolumes": (
        0x04EE_DE30,
        "41 57 41 56 41 55 41 54 56 57 55 53 48 83 EC 38",
    ),
    "LookupRecord(type 0x1c)": (
        0x04DD_3550,
        "56 57 53 48 83 EC 20",
    ),
    "GetRadioStationUiData": (
        0x04C0_7E20,
        "48 8B 05 D1 4F F5 05",
    ),
    "GetTimePlayed": (
        0x04C0_8E80,
        "48 83 EC 38 C5 F8 29 74 24 20 89 CA",
    ),
    "GetTimeRemaining": (
        0x04C0_8ED0,
        "48 83 EC 38 C5 F8 29 74 24 20 89 CA",
    ),
    "GetTrackDuration": (
        0x04C0_8F70,
        "48 83 EC 38 C5 F8 29 74 24 20 89 CA",
    ),
    "audRadioStation ctor": (
        0x0198_4410,
        "41 56 56 57 53 48 83 EC 38 C5 F8 29",
    ),
    "Radio slot init": (
        0x025A_8140,
        "41 57 41 56 41 55 41 54 56 57 55 53 48 83 EC 48",
    ),
    "AWC filename builder": (
        0x0004_8BA0,
        "41 57 41 56 56 57 53 48 81 EC 30 01 00 00",
    ),
    "device file finder": (
        0x0004_8C90,
        "41 57 41 56 56 57 53 48 81 EC 30 01 00 00",
    ),
    "audioconfig.dat init": (0x025A_4E10, None),
    "Current station hash getter": (0x04C0_7EE0, None),
    "GetPlayerRadioStation": (
        0x0012_7200,
        "48 83 EC 28 E8 57 D3 EA 04",
    ),
    "GetActiveProgram": (
        0x0510_3000,
        "E9 2B 00 00 00",
    ),
}


def main(path: str) -> int:
    pe = pefile.PE(path, fast_load=True)
    data = open(path, "rb").read()
    print(
        f"{path}: timestamp=0x{pe.FILE_HEADER.TimeDateStamp:08x} "
        f"image=0x{pe.OPTIONAL_HEADER.SizeOfImage:x}"
    )
    failed = 0
    for name, (rva, expected) in RVAS.items():
        off = None
        for s in pe.sections:
            span = max(s.Misc_VirtualSize, s.SizeOfRawData)
            if s.VirtualAddress <= rva < s.VirtualAddress + span:
                off = s.PointerToRawData + (rva - s.VirtualAddress)
                break
        if off is None:
            print(f"FAIL {name:34} {rva:#010x}: not mapped")
            failed += 1
            continue
        if expected is None:
            print(f"ok   {name:34} {rva:#010x} (address only)")
            continue
        want = bytes.fromhex(expected)
        got = data[off : off + len(want)]
        if got == want:
            print(f"ok   {name:34} {rva:#010x}  {expected}")
        else:
            print(f"FAIL {name:34} {rva:#010x}  got {got.hex(' ')}")
            failed += 1
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: verify_rvas.py /path/to/game_scarlett_master.exe")
    raise SystemExit(main(sys.argv[1]))
