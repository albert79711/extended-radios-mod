#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Minimal RPF9 reader / audio-config extractor for build_bundle.py.

This module ports only the subset of the reference explorer that the Extended
Radios builder needs: read an RPF9 directory (plain or encrypted), decode the
raw/zlib chunk map of one member, and pull the stock family-86/166 audio
config out of ``audio.rpf``.  It intentionally does **not** port the broader
explorer (textures, animations, audio parsers, catalog/name tables, ...).

Public API
----------

``read_directory(path, executable=None, start=0, length=None)``
    Return an :class:`RpfDirectory` with header, tables and entries.

``read_member(path, index, executable=None, start=0, length=None)``
    Return the decoded bytes of one member.

``extract_member(path, index, output, executable=None, ...)``
    Atomically write one decoded member.

``extract_stock_audio(audio_rpf, executable, output_dir)``
    Locate root member 14 (the nested audio-config archive), then extract its
    members 6 and 15 as ``family86.bin`` and ``family166.bin``.  The nested
    archive is read in place, so no 19 MB intermediate file is written.

Command line::

    python3 tools/rpf_audio.py inspect --archive audio.rpf --exe game.exe
    python3 tools/rpf_audio.py extract --archive audio.rpf --exe game.exe \\
        --entry 14 --output audio14.rpf
    python3 tools/rpf_audio.py stock --audio-rpf audio.rpf --exe game.exe \\
        --output-dir stock

What is ported
--------------

* RPF9 header validation and the signed/unsigned directory layout used by the
  stock archives (file24 and compact resource20 records, hash tables,
  parameter-column tail).
* Runtime cipher material from the caller-owned game executable: the public
  table/key layout and PE data-section bounds.  No key bytes, cipher tables or
  IVs are stored in this file.
* CBC directory decryption.  The explorer's separate bootstrap-record
  validation is replaced by trying every runtime key against the exact
  descriptor/matrix layout; a key is accepted only when it yields a complete,
  structurally valid directory.  Ambiguous matches are refused.
* Member chunk maps (profiles 2, 3 and 4) and codecs 0 (raw) / 3 (zlib).
* Optional direct extraction of a nested archive through ``start``/``length``.

What is not ported
------------------

* Member cipher-context decryption (``rpf9_payload_crypto``).  The builder's
  members 6 and 15 have no context record; a present context is refused rather
  than decoded incorrectly.
* Directory signatures, audio-config semantics, name/hash tables, resource
  inspection, and the explorer's command-line surface.

License / attribution
---------------------

The RPF9 reader and cipher below are derived from a MIT-licensed third-party
explorer implementation, Copyright (c) 2026 HolyRoses.  The RPF9 cipher, framing and
independent-stream model in that explorer in turn adapt forge9,
Copyright (c) 2026 nineforge0, commit 4381033b41de3bcddb2ef2c267ceaa14a5ccf5e6
(MIT).  The original notices follow.  This file as a whole is distributed
under the project's GPL-3.0-or-later license; the MIT-licensed portions remain
available under the MIT terms below.  Game key material, executable bytes and
lookup tables are not distributed here; they are read from a caller-supplied
executable at runtime.

MIT License

Copyright (c) 2026 HolyRoses
Copyright (c) 2026 nineforge0

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
import tempfile
import zlib
from dataclasses import asdict, dataclass
from pathlib import Path

MAGIC = b"9FPR"
HEADER_SIZE = 64
DEFAULT_MAX_ENTRIES = 1_000_000
DEFAULT_MAX_DIRECTORY_BYTES = 256 * 1024 * 1024
DEFAULT_MAX_OUTPUT_BYTES = 64 * 1024 * 1024
DEFAULT_MAX_STORED_BYTES = 64 * 1024 * 1024
DEFAULT_MAX_CHUNKS = 65536

_FILE_TABLE = 0x33F70DFAF2C50989
_HASH64_TABLE = 0x73BCB72DCE74F11F
_HASH32_TABLE = 0xB7076B6245D35FB5
_COMPACT_FILE_TABLE = 0xBA180AFB232D1B4B
_CHUNK_TABLE = 0xE0C12D7A5D4884C5
_CONTEXT_TABLE = 0x286030A358A789FB

# Public format facts from the pinned MIT forge9 documentation; no key bytes.
_KEY_FILE_OFFSET = 0x066E4940
_KEY_COUNT = 22
_KEY_STRIDE = 0x1100
_TABLE_FILE_OFFSET = 100883760
_TABLE_BYTES = 0x5000
_TABLE_FINGERPRINT = (
    "39dff6172873bac1b93b0aa26d2e31146404f3f40c2261492c9c45b313f1e38e"
)
_IV_FINGERPRINTS = {
    "6158bcbbbbc35b66f7f8298735ab7d49e5595286c11dd180c52c6ff2cffe91a3": "mit-order",
    "70ad3893679946abe55fa553f19856c1f81401bee02380885084a418c64ff2e3": "uint64-reversed",
}
# Algorithm permutation, not cipher material.
_ROUND_TAPS = (
    ((10, 2, 8), (13, 3, 16), (0, 0, 24), (7, 1, 0)),
    ((1, 0, 16), (14, 3, 8), (4, 1, 24), (11, 2, 0)),
    ((5, 1, 16), (2, 0, 8), (8, 2, 24), (15, 3, 0)),
    ((9, 2, 16), (6, 1, 8), (12, 3, 24), (3, 0, 0)),
)
_MAX_BOOTSTRAP_RECORDS = 32


class RpfAudioError(ValueError):
    """The archive, executable, or requested member is unsupported."""

    def __init__(self, message: str, *, code: str = "rpf9.error", **details):
        super().__init__(message)
        self.code = code
        self.details = dict(details)


# ---------------------------------------------------------------------------
# RPF9 directory structures
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class RpfHeader:
    """Plaintext 64-byte RPF9 header; field names keep their byte offsets."""

    index_size: int
    field_08: int
    field_0c: int
    field_10: int
    field_14: int
    field_18: int
    field_1c: int
    field_20: int
    field_22: int
    field_24: int
    field_28: int
    field_2c: int
    field_30: int
    field_34: int
    field_38: int
    field_3c: int


@dataclass(frozen=True)
class RpfTable:
    identifier: int
    count: int
    offset: int
    record_size: int
    field_14: int


@dataclass(frozen=True)
class RpfEntry:
    index: int
    kind: str
    offset: int
    stored_size: int
    size: int | None
    type: int
    hash64: str | None
    hash32: str | None
    table_indices: tuple[int | None, ...]
    raw_file_words: tuple[int, ...]
    record_layout: str = "file24"
    size_hint: int | None = None
    system_size: int | None = None

    def as_dict(self) -> dict:
        result = asdict(self)
        result["table_indices"] = list(self.table_indices)
        result["raw_file_words"] = list(self.raw_file_words)
        return result


@dataclass(frozen=True)
class RpfDirectory:
    path: str
    start: int
    length: int
    header: RpfHeader
    tables: tuple[RpfTable, ...]
    entries: tuple[RpfEntry, ...]
    encrypted: bool
    directory_key_index: int | None = None


@dataclass(frozen=True)
class RpfMemberResult:
    output: str
    entry_index: int
    size: int
    sha256: str

    def as_dict(self) -> dict:
        return asdict(self)


@dataclass(frozen=True)
class RpfStockResult:
    audio_rpf: str
    nested_offset: int
    nested_size: int
    family86: RpfMemberResult
    family166: RpfMemberResult

    def as_dict(self) -> dict:
        return {
            "audio_rpf": self.audio_rpf,
            "nested_offset": self.nested_offset,
            "nested_size": self.nested_size,
            "family86": self.family86.as_dict(),
            "family166": self.family166.as_dict(),
        }


def _read_exact(stream, length: int, what: str) -> bytes:
    raw = stream.read(length)
    if len(raw) != length:
        raise RpfAudioError(
            f"truncated {what}: expected {length} bytes, got {len(raw)}",
            code="rpf9.truncated",
        )
    return raw


def _parse_header(raw: bytes) -> RpfHeader:
    if len(raw) != HEADER_SIZE:
        raise RpfAudioError("RPF9 header must contain 64 bytes", code="rpf9.header")
    if raw[:4] != MAGIC:
        raise RpfAudioError(f"unsupported archive magic: {raw[:4]!r}", code="rpf9.magic")
    return RpfHeader(*struct.unpack_from("<7I2H7I", raw, 4))


def _archive_span(path: str | os.PathLike, start: int, length: int | None) -> tuple[int, int]:
    if isinstance(start, bool) or not isinstance(start, int) or start < 0:
        raise RpfAudioError("archive start must be a nonnegative integer", code="rpf9.span")
    size = os.path.getsize(path)
    if start > size:
        raise RpfAudioError("archive start exceeds file size", code="rpf9.span")
    if length is None:
        length = size - start
    if isinstance(length, bool) or not isinstance(length, int) or length < HEADER_SIZE:
        raise RpfAudioError("archive length must be at least 64 bytes", code="rpf9.span")
    if length > size - start:
        raise RpfAudioError("archive span exceeds file size", code="rpf9.span")
    return start, length


def _align8(value: int) -> int:
    return (value + 7) & ~7


def _align16(value: int) -> int:
    return (value + 15) & ~15


def _bootstrap_extent(header: RpfHeader) -> int:
    count = header.field_18 >> 16
    if not 4 <= count <= _MAX_BOOTSTRAP_RECORDS:
        raise RpfAudioError(
            "unsupported encrypted bootstrap record count",
            code="rpf9.bootstrap.profile_unsupported",
            record_count=count,
        )
    return _align16(count * 8)


def _directory_shape(header: RpfHeader, encrypted: bool) -> tuple[int, int, int]:
    """Validate the supported directory profile; return anchor, fixed, width."""
    table_count, row_count = header.field_20, header.field_24
    width = header.field_2c & 0xFF
    if not 1 <= table_count <= 256 or width not in (1, 2, 4):
        raise RpfAudioError(
            "unsupported directory dimensions or index width",
            code="rpf9.header.dimensions_unsupported",
        )
    if row_count >= 1 << (8 * width):
        raise RpfAudioError(
            "directory row count exceeds the supported index width",
            code="rpf9.header.dimensions_unsupported",
        )
    if header.field_22 >= table_count:
        raise RpfAudioError(
            "unsupported parameter column count",
            code="rpf9.header.profile_unsupported",
        )
    fixed_count = table_count - header.field_22
    mode = (header.field_2c >> 16) & 0xFF
    if encrypted:
        if (
            mode != 9
            or header.field_30 < 16
            or header.field_30 % 16
            or not header.field_1c
            or header.field_1c % 16
            or header.field_30 > header.field_1c
        ):
            raise RpfAudioError(
                "unsupported encrypted directory framing profile",
                code="rpf9.header.profile_unsupported",
            )
        anchor = header.field_1c + _bootstrap_extent(header)
    else:
        if mode not in (0, 2, 8):
            raise RpfAudioError(
                "unsupported plain directory mode in field_2c",
                code="rpf9.header.mode_unsupported",
            )
        if header.field_1c or header.field_30:
            raise RpfAudioError(
                "unsupported plain directory prefix profile",
                code="rpf9.header.profile_unsupported",
            )
        anchor = 0
    if header.field_22:
        parameter_bytes = header.index_size - header.field_08
        index_minimum = (row_count * header.field_22 * width + 7) & ~7
        if parameter_bytes < index_minimum:
            raise RpfAudioError(
                "parameter column span disagrees with directory bounds",
                code="rpf9.header.parameter_bounds",
            )
    return anchor, fixed_count, width


def _parameter_minimum(header: RpfHeader, parameters: tuple[RpfTable, ...]) -> int:
    if not parameters:
        return 0
    for table in parameters:
        if table.record_size >> 16 != 1 or not table.record_size & 0xFFFF:
            raise RpfAudioError(
                "unsupported parameter column descriptor",
                code="rpf9.header.parameter_bounds",
            )
    record_end = max(
        table.offset + table.count * (table.record_size & 0xFFFF) for table in parameters
    )
    indices = header.field_24 * len(parameters) * (header.field_2c & 0xFF)
    return ((indices + 7) & ~7) + record_end


def _parse_directory(
    header: RpfHeader,
    plain: bytes,
    *,
    payload_end: int,
    descriptor_start: int,
    encrypted: bool,
) -> tuple[tuple[RpfTable, ...], tuple[RpfEntry, ...]]:
    """Parse descriptors, the row matrix and the fixed record tables."""
    anchor, fixed_count, width = _directory_shape(header, encrypted)
    if descriptor_start != anchor:
        raise RpfAudioError(
            "encrypted descriptor location disagrees with header",
            code="rpf9.bootstrap.record_bounds",
        )
    table_count, row_count = header.field_20, header.field_24
    descriptor_end = descriptor_start + table_count * 24
    mapping_end = descriptor_end + row_count * fixed_count * width
    data_base = _align8(mapping_end)
    if data_base > len(plain):
        raise RpfAudioError(
            "directory descriptor/index tables exceed directory bounds",
            code="rpf9.directory.bounds",
        )
    tables = tuple(
        RpfTable(*struct.unpack_from("<QIIII", plain, at))
        for at in range(descriptor_start, descriptor_end, 24)
    )
    if len({table.identifier for table in tables}) != len(tables):
        raise RpfAudioError("duplicate directory table identifier", code="rpf9.directory.tables")
    fixed_tables = tables[:fixed_count]
    identifiers = [table.identifier for table in fixed_tables]
    if header.field_22:
        minimum = _parameter_minimum(header, tables[fixed_count:])
        if minimum > header.index_size - header.field_08:
            raise RpfAudioError(
                "parameter index/record extents exceed opaque tail bounds",
                code="rpf9.directory.parameters",
            )
    for table in fixed_tables:
        if table.record_size >> 16:
            raise RpfAudioError(
                "parameter column appears among fixed record columns",
                code="rpf9.directory.tables",
            )
        if table.record_size < 1:
            raise RpfAudioError("directory table record size must be positive", code="rpf9.directory.tables")
        if table.offset + table.count * table.record_size > len(plain) - data_base:
            raise RpfAudioError("directory record table exceeds directory bounds", code="rpf9.directory.bounds")
    if _FILE_TABLE not in identifiers and _COMPACT_FILE_TABLE not in identifiers:
        raise RpfAudioError("required file directory table is missing", code="rpf9.directory.tables")
    for ident, minimum in (
        (_FILE_TABLE, 24),
        (_COMPACT_FILE_TABLE, 20),
        (_HASH64_TABLE, 8),
        (_HASH32_TABLE, 4),
    ):
        if ident not in identifiers:
            if ident != _HASH64_TABLE:
                continue
            raise RpfAudioError("required identity directory table is missing", code="rpf9.directory.tables")
        if fixed_tables[identifiers.index(ident)].record_size < minimum:
            raise RpfAudioError("directory table record size is too small", code="rpf9.directory.tables")

    entries: list[RpfEntry] = []
    for index in range(row_count):
        mapping_at = descriptor_end + index * fixed_count * width
        missing = (1 << (8 * width)) - 1
        indices = tuple(
            None if value == missing else value
            for value in (
                int.from_bytes(plain[mapping_at + i * width : mapping_at + (i + 1) * width], "little")
                for i in range(fixed_count)
            )
        )
        for table, record_index in zip(fixed_tables, indices):
            if record_index is not None and record_index >= table.count:
                raise RpfAudioError(
                    f"entry {index} references a nonexistent table record",
                    code="rpf9.directory.rows",
                )

        def record(identifier: int) -> int | None:
            if identifier not in identifiers:
                return None
            table_index = identifiers.index(identifier)
            table = fixed_tables[table_index]
            selected = indices[table_index]
            return None if selected is None else data_base + table.offset + selected * table.record_size

        file_at = record(_FILE_TABLE)
        compact_at = record(_COMPACT_FILE_TABLE)
        if (file_at is None) == (compact_at is None):
            raise RpfAudioError(f"entry {index} lacks a unique file record", code="rpf9.directory.rows")
        if file_at is not None:
            words = struct.unpack_from("<3Q", plain, file_at)
            offset = (words[0] & ((1 << 40) - 1)) * 16
            stored = (words[1] & ((1 << 40) - 1)) * 16
            size = words[2] & ((1 << 44) - 1)
            kind_type = (words[0] >> 40) & 0xFF
            kind = "archive" if kind_type == 0 else "file"
            layout, size_hint, system_size = "file24", None, None
        else:
            words = struct.unpack_from("<5I", plain, compact_at)
            offset, stored = words[3] * 16, words[2] * 16
            kind_type = words[4] & 0xFF
            kind = "resource" if kind_type else "archive"
            system_size = words[0] & 0xFFFFFFF0
            size = system_size + (words[1] & 0xFFFFFFF0)
            if size > 0xFFFFFFFF:
                raise RpfAudioError(
                    f"entry {index} compact resource decoded size overflows 32 bits",
                    code="rpf9.directory.rows",
                )
            size_hint, layout = words[0], "resource20"
        if offset < header.index_size or offset > payload_end:
            raise RpfAudioError(
                f"entry {index} payload offset falls outside archive body",
                code="rpf9.directory.bounds",
            )
        if stored > payload_end - offset:
            raise RpfAudioError(
                f"entry {index} stored payload exceeds archive body bounds",
                code="rpf9.directory.bounds",
            )
        hash_at = record(_HASH64_TABLE)
        hash64 = None if hash_at is None else f"{struct.unpack_from('<Q', plain, hash_at)[0]:016x}"
        hash32_at = record(_HASH32_TABLE)
        hash32 = None if hash32_at is None else f"{struct.unpack_from('<I', plain, hash32_at)[0]:08x}"
        entries.append(
            RpfEntry(
                index,
                kind,
                offset,
                stored,
                size,
                kind_type,
                hash64,
                hash32,
                indices + (None,) * header.field_22,
                words,
                layout,
                size_hint,
                system_size,
            )
        )
    ordered = sorted(entries, key=lambda entry: entry.offset)
    for previous, current in zip(ordered, ordered[1:]):
        if previous.offset + previous.stored_size > current.offset:
            raise RpfAudioError("entry stored payload spans overlap", code="rpf9.directory.bounds")
    return tables, tuple(entries)


class _DirectoryView:
    """Decrypted descriptor/matrix/record view for one directory.

    Offsets in the header/entries are relative to the byte after the 64-byte
    header.  ``plain_offset`` is the same-relative offset of ``plain[0]``; a
    full decrypt starts at 0, while the explorer's range decrypt starts at the
    descriptor anchor.
    """

    def __init__(self, header: RpfHeader, plain: bytes, anchor: int, plain_offset: int = 0):
        self.header = header
        self.plain = plain
        self.anchor = anchor
        self.plain_offset = plain_offset
        _, fixed, width = _directory_shape(header, (header.field_2c >> 16) & 0xFF == 9)
        self.fixed_tables = None
        self.base = _align8(anchor + header.field_20 * 24 + header.field_24 * fixed * width)
        self._fixed = fixed

    def bind(self, tables: tuple[RpfTable, ...]) -> None:
        self.fixed_tables = tables[: self._fixed]

    def record(self, entry: RpfEntry, identifier: int, stride: int) -> tuple[int, bytes] | None:
        if self.fixed_tables is None:
            return None
        for index, table in enumerate(self.fixed_tables):
            if table.identifier != identifier:
                continue
            selected = entry.table_indices[index]
            if selected is None:
                continue
            if table.record_size != stride:
                raise RpfAudioError(
                    "unsupported member metadata record size",
                    code="rpf9.payload.metadata_unsupported",
                )
            position = self.base + table.offset + selected * stride
            start = position - self.plain_offset
            if not 0 <= start <= len(self.plain) - stride:
                raise RpfAudioError(
                    "member metadata record exceeds fixed directory",
                    code="rpf9.payload.metadata_bounds",
                )
            return position, self.plain[start : start + stride]
        return None


# ---------------------------------------------------------------------------
# Runtime cipher material and CBC decryption
# ---------------------------------------------------------------------------


def _permutations(data: bytes, label: str) -> None:
    for index in range(16):
        if len(set(data[index * 256 : (index + 1) * 256])) != 256:
            raise RpfAudioError(f"{label}: S-box {index} is not a byte permutation", code="rpf9.crypto")


class _KeySchedule:
    __slots__ = ("_input", "_tables", "_round_keys", "_output")

    def __init__(self, input_tables: bytes, tables: tuple[tuple[int, ...], ...],
                 round_keys: tuple[int, ...], output_tables: bytes):
        self._input = input_tables
        self._tables = tables
        self._round_keys = round_keys
        self._output = output_tables

    def decrypt_block(self, block: bytes) -> bytes:
        if len(block) != 16:
            raise RpfAudioError("cipher block must contain exactly 16 bytes", code="rpf9.crypto")
        substituted = bytes(self._input[i * 256 + value] for i, value in enumerate(block))
        state = [word ^ self._round_keys[i] for i, word in enumerate(struct.unpack(">4I", substituted))]
        for round_index in range(13):
            out = []
            for word, taps in enumerate(_ROUND_TAPS):
                value = self._round_keys[4 + round_index * 4 + word]
                for table, source, shift in taps:
                    value ^= self._tables[table][(state[source] >> shift) & 255]
                out.append(value)
            state = out
        return bytes(
            self._output[i * 256 + ((state[((i // 4) - (i % 4)) % 4] >> (24 - 8 * (i % 4))) & 255)]
            for i in range(16)
        )

    def decrypt_cbc(self, ciphertext: bytes, iv: bytes) -> bytes:
        if len(iv) != 16:
            raise RpfAudioError("CBC IV must contain exactly 16 bytes", code="rpf9.crypto")
        if len(ciphertext) % 16:
            raise RpfAudioError("CBC ciphertext length must be a multiple of 16", code="rpf9.crypto")
        previous = iv
        plain = bytearray(len(ciphertext))
        for offset in range(0, len(ciphertext), 16):
            block = ciphertext[offset : offset + 16]
            decoded = self.decrypt_block(block)
            plain[offset : offset + 16] = bytes(a ^ b for a, b in zip(decoded, previous))
            previous = block
        return bytes(plain)


class _CipherMaterial:
    def __init__(self, tables: bytes, keys: bytes):
        if len(tables) != _TABLE_BYTES:
            raise RpfAudioError(f"cipher tables must contain exactly {_TABLE_BYTES} bytes", code="rpf9.crypto")
        if not keys or len(keys) % 0x10F4:
            raise RpfAudioError("key material must be a nonempty multiple of 0x10F4 bytes", code="rpf9.crypto")
        _permutations(tables[:0x1000], "input tables")
        self._input = tables[:0x1000]
        self._tables = tuple(struct.unpack_from("<256I", tables, 0x1000 + i * 0x400) for i in range(16))
        self._keys = keys
        for index in range(self.key_count):
            at = index * 0x10F4
            _permutations(keys[at + 0xF4 : at + 0x10F4], f"key {index} output tables")

    @property
    def key_count(self) -> int:
        return len(self._keys) // 0x10F4

    def schedule(self, index: int) -> _KeySchedule:
        if not 0 <= index < self.key_count:
            raise RpfAudioError(f"key index outside 0..{self.key_count - 1}", code="rpf9.crypto")
        at = index * 0x10F4
        return _KeySchedule(
            self._input,
            self._tables,
            struct.unpack_from("<60I", self._keys, at + 4),
            self._keys[at + 0xF4 : at + 0x10F4],
        )


def _initialized_data_sections(stream, file_size: int) -> tuple[tuple[int, int], ...]:
    stream.seek(0)
    dos = stream.read(64)
    if len(dos) != 64 or dos[:2] != b"MZ":
        raise RpfAudioError("cipher provider requires a compatible PE executable", code="rpf9.crypto")
    pe_at = struct.unpack_from("<I", dos, 60)[0]
    if pe_at > file_size - 24:
        raise RpfAudioError("PE header lies outside executable", code="rpf9.crypto")
    stream.seek(pe_at)
    coff = stream.read(24)
    if len(coff) != 24 or coff[:4] != b"PE\0\0":
        raise RpfAudioError("invalid PE signature", code="rpf9.crypto")
    machine, count = struct.unpack_from("<HH", coff, 4)
    optional_size = struct.unpack_from("<H", coff, 20)[0]
    if machine != 0x8664 or not 1 <= count <= 96:
        raise RpfAudioError("unsupported PE machine or section count", code="rpf9.crypto")
    section_at = pe_at + 24 + optional_size
    if section_at + count * 40 > file_size:
        raise RpfAudioError("PE section table lies outside executable", code="rpf9.crypto")
    stream.seek(section_at)
    headers = stream.read(count * 40)
    sections = []
    for index in range(count):
        section = headers[index * 40 : (index + 1) * 40]
        name = section[:8].rstrip(b"\0")
        size, offset = struct.unpack_from("<II", section, 16)
        flags = struct.unpack_from("<I", section, 36)[0]
        if name not in (b".rdata", b".data"):
            continue
        if flags & 0x20000000 or not flags & 0x40 or size > 64 * 1024 * 1024:
            raise RpfAudioError("unsupported initialized data section", code="rpf9.crypto")
        if offset > file_size or size > file_size - offset:
            raise RpfAudioError("initialized data section lies outside executable", code="rpf9.crypto")
        sections.append((offset, size))
    if not sections:
        raise RpfAudioError("PE executable has no supported initialized data sections", code="rpf9.crypto")
    return tuple(sections)


def _read_key_blobs(stream, *, start: int = _KEY_FILE_OFFSET, count: int = _KEY_COUNT,
                    stride: int = _KEY_STRIDE, first_extra: int = 32) -> bytes:
    blobs = []
    for index in range(count):
        offset = start + index * stride + (first_extra if index else 0)
        stream.seek(offset)
        blob = stream.read(0x10F4)
        if len(blob) != 0x10F4:
            raise RpfAudioError("executable is truncated at the public key-table location", code="rpf9.crypto")
        _permutations(blob[0xF4:], f"key {index} output tables")
        blobs.append(blob)
    return b"".join(blobs)


def _find_iv_matches(data: bytes) -> list[bytes]:
    found = []
    for offset in range(0, len(data) - 15):
        label = _IV_FINGERPRINTS.get(hashlib.sha256(data[offset : offset + 16]).hexdigest())
        if label is not None:
            found.append(data[offset : offset + 16])
    return found


_MATERIAL_CACHE: dict[tuple, tuple[_CipherMaterial, bytes]] = {}


def _load_cipher_material(executable: str | os.PathLike) -> tuple[_CipherMaterial, bytes]:
    path = Path(executable).resolve()
    try:
        source = path.stat()
    except OSError as error:
        raise RpfAudioError(f"cannot stat cipher executable: {error}", code="rpf9.crypto") from error
    if not path.is_file():
        raise RpfAudioError("cipher executable source must be a regular file", code="rpf9.crypto")
    identity = (str(path), source.st_size, source.st_mtime_ns, source.st_ctime_ns)
    if identity in _MATERIAL_CACHE:
        return _MATERIAL_CACHE[identity]
    with path.open("rb") as stream:
        sections = _initialized_data_sections(stream, source.st_size)
        if not any(
            start <= _TABLE_FILE_OFFSET and _TABLE_FILE_OFFSET + _TABLE_BYTES <= start + length
            for start, length in sections
        ):
            raise RpfAudioError(
                "compatible cipher tables are outside initialized data", code="rpf9.crypto"
            )
        stream.seek(_TABLE_FILE_OFFSET)
        tables = stream.read(_TABLE_BYTES)
        if hashlib.sha256(tables).hexdigest() != _TABLE_FINGERPRINT:
            raise RpfAudioError(
                "executable does not match the supported cipher-table profile", code="rpf9.crypto"
            )
        keys = _read_key_blobs(stream)
        matches: list[bytes] = []
        for offset, length in sections:
            stream.seek(offset)
            matches.extend(_find_iv_matches(stream.read(length)))
    if len(matches) != 1:
        raise RpfAudioError(
            f"executable has {len(matches)} matching cipher IV locations; expected one",
            code="rpf9.crypto",
        )
    material = (_CipherMaterial(tables, keys), matches[0])
    _MATERIAL_CACHE[identity] = material
    return material


def _decrypt_directory(
    header: RpfHeader, ciphertext: bytes, executable: str | os.PathLike, *, payload_end: int
) -> tuple[tuple[RpfTable, ...], tuple[RpfEntry, ...], int]:
    """Try every runtime key against the exact directory structure.

    The explorer first authenticates the encrypted bootstrap record and then
    trials keys.  The bootstrap record is an integrity hint, not needed to
    locate the descriptors: ``field_1c`` plus the counted cell extent gives the
    anchor directly.  We therefore decrypt the directory and accept a key only
    if all descriptors, rows and record tables parse.  Ambiguity is refused.
    """
    material, iv = _load_cipher_material(executable)
    meaningful = header.field_08 - HEADER_SIZE
    if len(ciphertext) % 16 or meaningful % 16 or len(ciphertext) < meaningful:
        raise RpfAudioError(
            "encrypted directory spans must contain whole cipher blocks",
            code="rpf9.crypto",
        )
    accepted: list[tuple[tuple[RpfTable, ...], tuple[RpfEntry, ...], int]] = []
    marker_candidates = 0
    structural_failures = 0
    anchor = _directory_shape(header, True)[0]
    for index in range(material.key_count):
        schedule = material.schedule(index)
        candidate = schedule.decrypt_cbc(ciphertext[:meaningful], iv)
        descriptors = candidate[anchor : anchor + header.field_20 * 24]
        identifiers = {struct.unpack_from("<Q", descriptors, at)[0] for at in range(0, len(descriptors), 24)}
        if _HASH64_TABLE not in identifiers or not {_FILE_TABLE, _COMPACT_FILE_TABLE}.intersection(identifiers):
            continue
        marker_candidates += 1
        try:
            tables, entries = _parse_directory(
                header,
                candidate,
                payload_end=payload_end,
                descriptor_start=anchor,
                encrypted=True,
            )
        except RpfAudioError:
            structural_failures += 1
            continue
        accepted.append((tables, entries, index))
        if len(accepted) > 1:
            raise RpfAudioError(
                "multiple keys produce valid directories; refusing ambiguity",
                code="rpf9.directory_key.ambiguous",
                attempted_keys=index + 1,
                accepted_candidates=len(accepted),
            )
    if not accepted:
        raise RpfAudioError(
            "no key produced a complete supported RPF9 directory",
            code="rpf9.directory_key.unsupported",
            attempted_keys=material.key_count,
            marker_candidates=marker_candidates,
            structural_failures=structural_failures,
        )
    return accepted[0]


# ---------------------------------------------------------------------------
# Public directory / member API
# ---------------------------------------------------------------------------


def read_directory(
    path: str | os.PathLike,
    executable: str | os.PathLike | None = None,
    *,
    start: int = 0,
    length: int | None = None,
    max_entries: int = DEFAULT_MAX_ENTRIES,
    max_directory_bytes: int = DEFAULT_MAX_DIRECTORY_BYTES,
) -> RpfDirectory:
    """Read one RPF9 directory without reading member payloads."""
    if not 1 <= max_entries <= DEFAULT_MAX_ENTRIES:
        raise RpfAudioError("max_entries must be positive", code="rpf9.budget")
    start, length = _archive_span(path, start, length)
    with Path(path).open("rb") as stream:
        stream.seek(start)
        header = _parse_header(_read_exact(stream, HEADER_SIZE, "RPF9 header"))
        if header.field_24 > max_entries:
            raise RpfAudioError("directory entry count exceeds max_entries", code="rpf9.budget.entries")
        if not HEADER_SIZE <= header.index_size <= length:
            raise RpfAudioError("directory boundary falls outside archive span", code="rpf9.header.bounds")
        if not HEADER_SIZE <= header.field_08 <= header.index_size:
            raise RpfAudioError("declared directory boundary falls outside stored index", code="rpf9.header.bounds")
        payload_end = length - header.field_0c
        if payload_end < header.index_size:
            raise RpfAudioError("declared trailer overlaps directory or exceeds archive span", code="rpf9.header.bounds")
        if header.index_size > max_directory_bytes:
            raise RpfAudioError("directory exceeds max_directory_bytes", code="rpf9.budget.directory_bytes")
        mode = (header.field_2c >> 16) & 0xFF
        if mode not in (0, 2, 8, 9):
            raise RpfAudioError("unsupported directory mode in field_2c", code="rpf9.header.mode_unsupported")
        encrypted = mode == 9
        if encrypted and executable is None:
            raise RpfAudioError(
                "encrypted directory requires the matching game executable",
                code="rpf9.crypto.executable_required",
            )
        anchor, fixed_count, width = _directory_shape(header, encrypted)
        minimum_directory = _align8(anchor + header.field_20 * 24 + header.field_24 * fixed_count * width)
        if minimum_directory > header.field_08 - HEADER_SIZE:
            raise RpfAudioError("directory descriptor/index tables exceed directory bounds", code="rpf9.header.bounds")
        if encrypted and ((header.index_size - HEADER_SIZE) % 16 or (header.field_08 - HEADER_SIZE) % 16):
            raise RpfAudioError(
                "encrypted directory spans must contain whole cipher blocks", code="rpf9.header.bounds"
            )
        end = header.index_size if encrypted or header.field_22 else header.field_08
        directory = _read_exact(stream, end - HEADER_SIZE, "RPF9 directory")
    if encrypted:
        assert executable is not None
        tables, entries, key_index = _decrypt_directory(
            header, directory, executable, payload_end=payload_end
        )
    else:
        tables, entries = _parse_directory(
            header,
            directory[: header.field_08 - HEADER_SIZE],
            payload_end=payload_end,
            descriptor_start=0,
            encrypted=False,
        )
        key_index = None
    return RpfDirectory(str(path), start, length, header, tables, entries, encrypted, key_index)


def _selected_entry(directory: RpfDirectory, index: int) -> RpfEntry:
    if type(index) is not int or not 0 <= index < len(directory.entries):
        raise RpfAudioError("member index exceeds directory entry count", code="rpf9.payload.index_invalid")
    entry = directory.entries[index]
    if entry.size is None or entry.size > DEFAULT_MAX_OUTPUT_BYTES:
        raise RpfAudioError("declared member size exceeds max_output_bytes", code="rpf9.payload.output_budget")
    if entry.stored_size > DEFAULT_MAX_STORED_BYTES:
        raise RpfAudioError("stored member allocation exceeds max_stored_bytes", code="rpf9.payload.stored_budget")
    return entry


def _read_member_with_directory(
    directory: RpfDirectory,
    index: int,
    executable: str | os.PathLike | None,
) -> bytes:
    entry = _selected_entry(directory, index)
    with Path(directory.path).open("rb") as stream:
        stream.seek(directory.start + entry.offset)
        stored = _read_exact(stream, entry.stored_size, "stored member")
    header = directory.header
    if directory.encrypted:
        if executable is None:
            raise RpfAudioError(
                "encrypted directory requires the matching game executable",
                code="rpf9.crypto.executable_required",
            )
        material, iv = _load_cipher_material(executable)
        anchor, _, _ = _directory_shape(header, True)
        ciphertext = _read_directory_ciphertext(directory)
        plain = material.schedule(directory.directory_key_index).decrypt_cbc(ciphertext, iv)
        view = _DirectoryView(header, plain, anchor)
        view.bind(directory.tables)
    else:
        anchor, _, _ = _directory_shape(header, False)
        ciphertext = _read_directory_ciphertext(directory)
        plain = ciphertext[: header.field_08 - HEADER_SIZE]
        view = _DirectoryView(header, plain, anchor)
        view.bind(directory.tables)
    context = view.record(entry, _CONTEXT_TABLE, 64)
    if context is not None:
        raise RpfAudioError(
            "member cipher context is not supported by this minimal port",
            code="rpf9.payload.crypto_context_unsupported",
            entry_index=index,
        )
    descriptor = view.record(entry, _CHUNK_TABLE, 8)
    chunks, prefix = _member_chunks(view, entry, descriptor)
    if chunks is None:
        if len(stored) >= entry.size:
            return stored[: entry.size]
        return _inflate_exact(stored, entry.size, wbits=-15, allow_trailing=True)
    return _decode_chunks(stored, chunks, expected_size=entry.size, prefix_size=prefix)


def _read_directory_ciphertext(directory: RpfDirectory) -> bytes:
    header = directory.header
    if directory.encrypted:
        end = header.index_size
    elif header.field_22:
        end = header.field_08
    else:
        end = header.field_08
    with Path(directory.path).open("rb") as stream:
        stream.seek(directory.start + HEADER_SIZE)
        return _read_exact(stream, end - HEADER_SIZE, "RPF9 directory")


def read_member(
    path: str | os.PathLike,
    index: int,
    executable: str | os.PathLike | None = None,
    *,
    start: int = 0,
    length: int | None = None,
) -> bytes:
    """Return one decoded logical member."""
    directory = read_directory(path, executable, start=start, length=length)
    return _read_member_with_directory(directory, index, executable)


def _write_atomic(target: Path, data: bytes) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb", dir=target.parent, prefix="." + target.name + ".", delete=False
        ) as stream:
            temporary = Path(stream.name)
            stream.write(data)
        os.replace(temporary, target)
        temporary = None
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def extract_member(
    path: str | os.PathLike,
    index: int,
    output: str | os.PathLike,
    executable: str | os.PathLike | None = None,
    *,
    start: int = 0,
    length: int | None = None,
) -> RpfMemberResult:
    """Atomically write one decoded member to ``output``."""
    target = Path(output)
    if target.name in ("", ".", "..") or target.is_dir():
        raise RpfAudioError("member output must name a file", code="rpf9.payload.output_invalid")
    for source in (path, executable):
        if source is not None and target.resolve() == Path(source).resolve():
            raise RpfAudioError("member output aliases an input file", code="rpf9.payload.output_invalid")
    data = read_member(path, index, executable, start=start, length=length)
    _write_atomic(target, data)
    return RpfMemberResult(str(target), index, len(data), hashlib.sha256(data).hexdigest())


def extract_stock_audio(
    audio_rpf: str | os.PathLike,
    executable: str | os.PathLike,
    output_dir: str | os.PathLike,
    *,
    archive_entry: int = 14,
) -> RpfStockResult:
    """Extract the nested audio-config archive's family-86/166 members.

    ``audio.rpf`` root member 14 is a raw nested RPF9 archive.  The builder's
    members 6 and 15 are family-86 and family-166.  The nested archive is read
    in place; no intermediate ``audio14.rpf`` is written.
    """
    outer = read_directory(audio_rpf, executable)
    if not 0 <= archive_entry < len(outer.entries):
        raise RpfAudioError("audio-config archive entry is missing", code="rpf9.stock.entry")
    nested_entry = outer.entries[archive_entry]
    if nested_entry.kind != "archive" or nested_entry.size != nested_entry.stored_size:
        raise RpfAudioError(
            "audio-config entry is not a stored nested archive",
            code="rpf9.stock.entry",
            entry_index=archive_entry,
        )
    nested_start = outer.start + nested_entry.offset
    nested_length = nested_entry.stored_size
    nested = read_directory(audio_rpf, executable, start=nested_start, length=nested_length)
    output_root = Path(output_dir)
    output_root.mkdir(parents=True, exist_ok=True)
    results = {}
    for member_index, filename, expected_family in (
        (6, "family86.bin", 86),
        (15, "family166.bin", 166),
    ):
        data = _read_member_with_directory(nested, member_index, executable)
        if len(data) < 4:
            raise RpfAudioError(
                f"family member {member_index} is truncated",
                code="rpf9.stock.family",
                entry_index=member_index,
            )
        got = struct.unpack_from("<I", data, 0)[0]
        if got != expected_family:
            raise RpfAudioError(
                f"family member {member_index} starts with family {got}, expected {expected_family}",
                code="rpf9.stock.family",
                entry_index=member_index,
            )
        target = output_root / filename
        _write_atomic(target, data)
        results[expected_family] = RpfMemberResult(
            str(target), member_index, len(data), hashlib.sha256(data).hexdigest()
        )
    return RpfStockResult(
        str(audio_rpf),
        nested_start,
        nested_length,
        results[86],
        results[166],
    )


# ---------------------------------------------------------------------------
# Member payload maps
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class _Chunk:
    offset: int
    read_size: int
    size: int
    codec: int


def _member_chunks(
    view: _DirectoryView, entry: RpfEntry, descriptor: tuple[int, bytes] | None
) -> tuple[tuple[_Chunk, ...] | None, int]:
    if descriptor is None:
        return None, 0
    position, raw = descriptor
    relative, packed = struct.unpack("<2I", raw)
    count, profile = packed & 0xFFFF, packed >> 24
    if not 1 <= count <= DEFAULT_MAX_CHUNKS:
        raise RpfAudioError("member chunk count is empty or exceeds max_chunks", code="rpf9.payload.chunk_budget")
    if profile not in (2, 3, 4):
        raise RpfAudioError(
            "unsupported member chunk array profile",
            code="rpf9.payload.metadata_unsupported",
            profile=profile,
        )
    start = position + relative - view.plain_offset
    if not 0 <= start <= len(view.plain) - count * 8:
        raise RpfAudioError("member chunk array exceeds fixed directory", code="rpf9.payload.metadata_bounds")
    if entry.record_layout not in ("file24", "resource20"):
        raise RpfAudioError("unsupported mapped member record layout", code="rpf9.payload.metadata_unsupported")
    prefix = 16 if entry.record_layout == "resource20" else 0
    chunks, offset = [], prefix
    for index in range(count):
        word = struct.unpack_from("<Q", view.plain, start + index * 8)[0]
        if profile == 3:
            chunk = _Chunk(
                offset,
                65536 - ((word >> 16) & 0xFFFF),
                65536 - (word & 0xFFFF),
                (word >> 60) & 3,
            )
        elif profile == 2:
            allocation, trim = ((word >> 32) & 0x03FFFFFF) * 16, (word >> 58) & 15
            if trim > allocation:
                raise RpfAudioError("member chunk trim exceeds allocation", code="rpf9.payload.chunk_bounds")
            chunk = _Chunk(offset, allocation - trim, (word & 0xFFFFFFFF) * 16, word >> 62)
        else:
            size = word & 0x0FFFFFFF
            allocation, trim = ((word >> 28) & 0xFFFFFF) * 16, (word >> 52) & 15
            if not size:
                raise RpfAudioError("profile4 member chunk decoded size must be positive", code="rpf9.payload.chunk_bounds")
            if trim > allocation:
                raise RpfAudioError("member chunk trim exceeds allocation", code="rpf9.payload.chunk_bounds")
            chunk = _Chunk(offset, allocation - trim, size, (word >> 56) & 3)
        chunks.append(chunk)
        offset = _align16(offset + chunk.read_size)
    return tuple(chunks), prefix


def _inflate_exact(encoded: bytes, expected_size: int, *, wbits: int, allow_trailing: bool = False) -> bytes:
    try:
        decoder = zlib.decompressobj(wbits)
        result = decoder.decompress(encoded, expected_size + 1)
    except zlib.error as error:
        raise RpfAudioError(
            "member compression stream is invalid or unsupported",
            code="rpf9.payload.compression_invalid",
        ) from error
    if (
        len(result) != expected_size
        or not decoder.eof
        or decoder.unconsumed_tail
        or (decoder.unused_data and not allow_trailing)
    ):
        raise RpfAudioError(
            "member compression stream disagrees with its declared extent or size",
            code="rpf9.payload.compression_invalid",
        )
    return result


def _decode_chunks(
    stored: bytes,
    chunks: tuple[_Chunk, ...],
    *,
    expected_size: int,
    prefix_size: int,
) -> bytes:
    previous_end, total = prefix_size, 0
    for index, chunk in enumerate(chunks):
        minimum = prefix_size if index == 0 else _align16(previous_end)
        if (
            chunk.offset < minimum
            or chunk.offset % 16
            or (index == 0 and chunk.offset != prefix_size)
            or chunk.read_size < 0
            or chunk.size < 0
            or chunk.offset + chunk.read_size > len(stored)
        ):
            raise RpfAudioError("member chunk falls outside its stored allocation", code="rpf9.payload.chunk_bounds")
        if chunk.codec not in (0, 3):
            raise RpfAudioError(
                "unsupported member chunk codec",
                code="rpf9.payload.codec_unsupported",
                codec=chunk.codec,
            )
        if chunk.codec == 0 and chunk.read_size != chunk.size:
            raise RpfAudioError("raw member chunk has inconsistent sizes", code="rpf9.payload.chunk_bounds")
        total += chunk.size
        if total > expected_size:
            raise RpfAudioError("member chunks exceed declared output size", code="rpf9.payload.output_budget")
        previous_end = chunk.offset + chunk.read_size
    if total != expected_size:
        raise RpfAudioError("member chunk sizes disagree with declared output size", code="rpf9.payload.chunk_bounds")
    parts = []
    for chunk in chunks:
        encoded = memoryview(stored)[chunk.offset : chunk.offset + chunk.read_size]
        parts.append(bytes(encoded) if chunk.codec == 0 else _inflate_exact(bytes(encoded), chunk.size, wbits=15))
    return b"".join(parts)


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def _directory_dict(directory: RpfDirectory) -> dict:
    return {
        "path": directory.path,
        "start": directory.start,
        "length": directory.length,
        "encrypted": directory.encrypted,
        "directory_key_index": directory.directory_key_index,
        "header": asdict(directory.header),
        "tables": [
            {
                "identifier": f"{table.identifier:016x}",
                "count": table.count,
                "offset": table.offset,
                "record_size": table.record_size,
                "field_14": table.field_14,
            }
            for table in directory.tables
        ],
        "entries": [entry.as_dict() for entry in directory.entries],
    }


def _print_directory(directory: RpfDirectory) -> None:
    print(
        f"{directory.path} start={directory.start} length={directory.length} "
        f"encrypted={directory.encrypted} key={directory.directory_key_index} "
        f"entries={len(directory.entries)}"
    )
    for entry in directory.entries:
        print(
            f"  [{entry.index:3}] {entry.kind:8} {entry.record_layout:10} "
            f"offset={entry.offset:>12} stored={entry.stored_size:>10} "
            f"size={str(entry.size):>10} hash64={entry.hash64} hash32={entry.hash32}"
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    inspect = sub.add_parser("inspect", help="list RPF9 directory entries")
    inspect.add_argument("--archive", required=True)
    inspect.add_argument("--exe")
    inspect.add_argument("--start", type=lambda value: int(value, 0), default=0)
    inspect.add_argument("--length", type=lambda value: int(value, 0))
    inspect.add_argument("--json", action="store_true")

    extract = sub.add_parser("extract", help="decode one RPF9 member")
    extract.add_argument("--archive", required=True)
    extract.add_argument("--exe")
    extract.add_argument("--entry", required=True, type=lambda value: int(value, 0))
    extract.add_argument("--output", required=True)
    extract.add_argument("--start", type=lambda value: int(value, 0), default=0)
    extract.add_argument("--length", type=lambda value: int(value, 0))

    stock = sub.add_parser("stock", help="extract family86.bin and family166.bin from audio.rpf")
    stock.add_argument("--audio-rpf", required=True)
    stock.add_argument("--exe", required=True)
    stock.add_argument("--output-dir", required=True)

    args = parser.parse_args(argv)
    try:
        if args.command == "inspect":
            directory = read_directory(
                args.archive, args.exe, start=args.start, length=args.length
            )
            if args.json:
                print(json.dumps(_directory_dict(directory), indent=2))
            else:
                _print_directory(directory)
            return 0
        if args.command == "extract":
            result = extract_member(
                args.archive,
                args.entry,
                args.output,
                args.exe,
                start=args.start,
                length=args.length,
            )
            print(
                f"Extracted member {result.entry_index}: {result.size:,} bytes\n"
                f"SHA-256: {result.sha256}\nFile: {result.output}"
            )
            return 0
        result = extract_stock_audio(args.audio_rpf, args.exe, args.output_dir)
        print(json.dumps(result.as_dict(), indent=2))
        return 0
    except RpfAudioError as error:
        print(f"error: {error} [{error.code}]", file=sys.stderr)
        if error.details:
            print(json.dumps(error.details, indent=2), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
