//! Locate the decoded family-86/166 audio-config resources in memory.
//!
//! The offline builder already produces valid patched resources. The missing
//! piece is the runtime install path: where the title decompresses the
//! `audio.rpf` entry and which buffer it hands to the config parser. Before
//! hooking that path, this scan proves whether the decoded resource is a
//! contiguous buffer in this process at all, where it lives, how large it is,
//! and whether it is writable.
//!
//! The scan is deliberately read-only. It walks committed, readable regions
//! with `VirtualQuery`, searches for the family header (`u32 family`, `u32
//! data_size`), and validates a family-86 candidate through the 16-byte index
//! footer at `8 + data_size` and the record count that follows it. Repeated
//! scans are cheap enough for a short experiment and catch a late load.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::{log, mem, CONFIG};

/// Stock decoded sizes in 1.0.2.1. Anything near these is a candidate; the
/// patched resources are slightly larger.
const FAMILY86_STOCK: u32 = 11_030_779;
/// Stock family-166 `data_size` field (the full member is 15,574,463 bytes;
/// the index and auxiliary sections follow the data region).
const FAMILY166_DATA_STOCK: u32 = 9_580_143;
/// Every config resource begins its data region with this stamp. Random code
/// or heap words that happen to contain 86/166 and a plausible size do not.
const CONFIG_STAMP: u32 = 0x045A_88EA;
const FAMILY86_MAX: u32 = 64 * 1024 * 1024;
const FAMILY166_MAX: u32 = 96 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
const MAX_SCAN_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Family-86 index footer: 16 bytes `{4, 0, 4, 0}` as four u32 words, i.e.
/// `04 00 00 00 00 00 00 00 04 00 00 00 00 00 00 00`.
const FOOTER: [u8; 16] = [
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];

/// Buffers whose pointer references have already been searched. Avoids a
/// second full memory walk for every later scan.
static REF_SCANNED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Start the scan thread when `scan_configs=on`. The first scan runs after the
/// title hooks are installed; later delays catch resources loaded during world
/// streaming.
pub fn start() {
    let Some(config) = CONFIG.get() else { return };
    if !config.scan_configs {
        return;
    }
    let delays = config.scan_configs_at.clone();
    std::thread::spawn(move || {
        for (i, seconds) in delays.iter().enumerate() {
            if *seconds > 0 {
                std::thread::sleep(Duration::from_secs(*seconds));
            }
            log(&format!(
                "[config] scan {} at {}s: searching for family-86/166 buffers",
                i + 1,
                seconds
            ));
            unsafe { scan_once(i + 1) };
        }
        if CONFIG.get().is_some_and(|c| c.trace_config_tables) {
            log("[config] searching for family-86/166 data-region bases by content");
            unsafe { find_data_bases() };
        }
    });
}

/// The decoded data region starts with the config stamp and a fixed first
/// record. These 16-byte prefixes identify the data-region base even when the
/// 8-byte family header is not retained.
const DATA86_PREFIX: [u8; 16] = [
    0xea, 0x88, 0x5a, 0x04, 0x04, 0xaa, 0xaa, 0xaa, 0xaa, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00,
    0x00,
];
const DATA166_PREFIX: [u8; 16] = [
    0xea, 0x88, 0x5a, 0x04, 0x31, 0xaa, 0xaa, 0xaa, 0xaa, 0x00, 0x00, 0x31, 0xaa, 0xaa, 0xaa,
    0xaa,
];

unsafe fn find_data_bases() {
    let process = GetCurrentProcess();
    let mut addr = 0x10000usize;
    let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let mut chunk = vec![0u8; CHUNK];
    let started = Instant::now();
    let mut hits86 = 0usize;
    let mut hits166 = 0usize;
    let mut scanned = 0u64;

    while addr < 0x7FFF_FFFF_0000 && scanned < MAX_SCAN_BYTES {
        if VirtualQuery(
            addr as *const c_void,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        ) == 0
        {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let next = base.saturating_add(size);
        if next <= addr {
            break;
        }
        addr = next;
        if info.State != MEM_COMMIT
            || info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
            || size < 7 * 1024 * 1024
        {
            continue;
        }
        scanned += size as u64;
        let mut off = 0usize;
        while off < size {
            let want = CHUNK.min(size - off);
            let mut read = 0usize;
            if ReadProcessMemory(
                process,
                (base + off) as *const c_void,
                chunk.as_mut_ptr().cast(),
                want,
                &mut read,
            ) == 0
                || read < 16
            {
                break;
            }
            let got = read.min(chunk.len());
            let mut i = 0usize;
            while i + 16 <= got {
                let va = base + off + i;
                let prefix = &chunk[i..i + 16];
                if prefix == DATA86_PREFIX {
                    hits86 += 1;
                    let res = va.saturating_sub(8);
                    log(&format!(
                        "[config] data-86 base=0x{va:X} region=0x{base:X}+0x{size:X} \
                         res_family={:?} res_size={:?} writable={}",
                        mem::u32(res),
                        mem::u32(res + 4),
                        mem::writable(va)
                    ));
                } else if prefix == DATA166_PREFIX {
                    hits166 += 1;
                    let res = va.saturating_sub(8);
                    log(&format!(
                        "[config] data-166 base=0x{va:X} region=0x{base:X}+0x{size:X} \
                         res_family={:?} res_size={:?} writable={}",
                        mem::u32(res),
                        mem::u32(res + 4),
                        mem::writable(va)
                    ));
                }
                i += 4;
            }
            if want <= 16 {
                break;
            }
            off += want - 16;
        }
    }
    log(&format!(
        "[config] data-region scan done: family86={hits86} family166={hits166} \
         bytes={scanned} elapsed={}ms",
        started.elapsed().as_millis()
    ));
}

unsafe fn scan_once(number: usize) {
    let process = GetCurrentProcess();
    let mut addr = 0x10000usize;
    let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let started = Instant::now();
    let mut scanned: u64 = 0;
    let mut regions: u64 = 0;
    let mut f86 = 0usize;
    let mut f166 = 0usize;
    let mut f86_base = 0usize;
    let mut f166_base = 0usize;

    while addr < 0x7FFF_FFFF_0000 && scanned < MAX_SCAN_BYTES {
        // SAFETY: a query of our own address space.
        if VirtualQuery(
            addr as *const c_void,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        ) == 0
        {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let next = base.saturating_add(size);
        if next <= addr {
            break;
        }
        addr = next;

        if info.State != MEM_COMMIT || info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
            continue;
        }
        // A decoded 11 MB resource cannot live in a smaller committed region.
        // This skips the many small heap pages and keeps the scan cheap.
        if size < FAMILY86_STOCK as usize {
            continue;
        }
        regions += 1;
        scanned += size as u64;

        let mut chunk = vec![0u8; CHUNK.min(size)];
        let mut off = 0usize;
        while off < size {
            let want = CHUNK.min(size - off);
            let mut read = 0usize;
            // SAFETY: a read of our own process; a bad page only fails the call.
            let ok = ReadProcessMemory(
                process,
                (base + off) as *const c_void,
                chunk.as_mut_ptr().cast(),
                want,
                &mut read,
            );
            if ok == 0 || read < 8 {
                break;
            }
            let got = read.min(chunk.len());
            let mut i = 0usize;
            while i + 8 <= got {
                let family = u32::from_le_bytes([
                    chunk[i],
                    chunk[i + 1],
                    chunk[i + 2],
                    chunk[i + 3],
                ]);
                let data_size = u32::from_le_bytes([
                    chunk[i + 4],
                    chunk[i + 5],
                    chunk[i + 6],
                    chunk[i + 7],
                ]);
                if family == 86 && data_size > 1_000_000 && data_size < FAMILY86_MAX {
                    let va = base + off + i;
                    if let Some((rows, index_end)) = family86_index(va, data_size) {
                        f86 += 1;
                        if f86_base == 0 {
                            f86_base = va;
                        }
                        log(&format!(
                            "[config] family-86 candidate base=0x{va:X} region=0x{base:X}+0x{size:X} \
                             protect=0x{:X} type=0x{:X} data_size={data_size} rows={rows} \
                             index_end=0x{index_end:X} writable={}",
                            info.Protect,
                            info.Type,
                            mem::writable(va)
                        ));
                    }
                } else if family == 166
                    && data_size > 1_000_000
                    && data_size < FAMILY166_MAX
                    && family166_plausible(base + off + i, data_size)
                {
                    let va = base + off + i;
                    f166 += 1;
                    if f166_base == 0 {
                        f166_base = va;
                    }
                    log(&format!(
                        "[config] family-166 candidate base=0x{va:X} region=0x{base:X}+0x{size:X} \
                         protect=0x{:X} type=0x{:X} data_size={data_size} stock_data_delta={} \
                         writable={} head={}",
                        info.Protect,
                        info.Type,
                        data_size as i64 - FAMILY166_DATA_STOCK as i64,
                        mem::writable(va),
                        hex(va, 16)
                    ));
                }
                // The resource header is u32-aligned and the allocation is at
                // least pointer-aligned, so a 4-byte stride is sufficient.
                i += 4;
            }
            if want <= 8 {
                break;
            }
            off += want - 8;
        }
    }

    log(&format!(
        "[config] scan {number} done: regions={regions} bytes={scanned} elapsed={}ms family86={f86} family166={f166}",
        started.elapsed().as_millis()
    ));

    // A decoded buffer is usually owned by a manager/config object that holds
    // its base pointer. Finding references to the base names candidates for
    // the object to patch, without waiting for the loader disassembly.
    if f86_base != 0 && mark_scanned(f86_base) {
        log(&format!("[config] searching pointer references to family-86 base=0x{f86_base:X}"));
        find_refs(f86_base, "family-86", 24);
    }
    if f166_base != 0 && mark_scanned(f166_base) {
        log(&format!("[config] searching pointer references to family-166 base=0x{f166_base:X}"));
        find_refs(f166_base, "family-166", 24);
    }
}

fn mark_scanned(base: usize) -> bool {
    let mut seen = REF_SCANNED.lock().unwrap_or_else(|e| e.into_inner());
    if seen.contains(&base) {
        false
    } else {
        seen.push(base);
        true
    }
}

/// Scan committed readable memory for 8-byte pointers equal to `target`.
/// Logs the region and a small context window around each hit. Read-only.
unsafe fn find_refs(target: usize, label: &str, limit: usize) {
    let process = GetCurrentProcess();
    let pattern = (target as u64).to_le_bytes();
    let mut addr = 0x10000usize;
    let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    let started = Instant::now();
    let mut hits = 0usize;
    let mut scanned: u64 = 0;
    let mut chunk = vec![0u8; CHUNK];

    while addr < 0x7FFF_FFFF_0000 && hits < limit && scanned < MAX_SCAN_BYTES {
        // SAFETY: a query of our own address space.
        if VirtualQuery(
            addr as *const c_void,
            &mut info,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        ) == 0
        {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let next = base.saturating_add(size);
        if next <= addr {
            break;
        }
        addr = next;
        if info.State != MEM_COMMIT || info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0 {
            continue;
        }
        scanned += size as u64;
        let mut off = 0usize;
        while off < size && hits < limit {
            let want = CHUNK.min(size - off);
            let mut read = 0usize;
            // SAFETY: a read of our own process; a bad page only fails the call.
            if ReadProcessMemory(
                process,
                (base + off) as *const c_void,
                chunk.as_mut_ptr().cast(),
                want,
                &mut read,
            ) == 0
                || read < 8
            {
                break;
            }
            let got = read.min(chunk.len());
            let mut i = 0usize;
            while i + 8 <= got {
                if chunk[i..i + 8] == pattern {
                    hits += 1;
                    let va = base + off + i;
                    log(&format!(
                        "[config] {label} ptrref hit={hits} at=0x{va:X} region=0x{base:X}+0x{size:X} \
                         protect=0x{:X} type=0x{:X} qwords={}",
                        info.Protect,
                        info.Type,
                        context(va.saturating_sub(24), 64, target)
                    ));
                    if hits >= limit {
                        break;
                    }
                }
                i += 8;
            }
            if want <= 8 {
                break;
            }
            off += want - 8;
        }
    }
    log(&format!(
        "[config] {label} ptrref scan done: hits={hits} bytes={scanned} elapsed={}ms",
        started.elapsed().as_millis()
    ));
}

/// Print the pointer-sized words around a hit. The matching word is marked
/// with `*`, so a `{buffer, length}` pair is easy to spot.
fn context(address: usize, len: usize, target: usize) -> String {
    let mut buf = vec![0u8; len];
    if !mem::bytes(address, &mut buf) {
        return "?".into();
    }
    let mut words = Vec::new();
    for chunk in buf.chunks_exact(8) {
        let value = u64::from_le_bytes(chunk.try_into().unwrap());
        words.push(if value == target as u64 {
            format!("*{value:016x}")
        } else {
            format!(" {value:016x}")
        });
    }
    words.join(" ")
}

/// Validate a family-86 candidate using the footer and index that must follow
/// the data region. Returns the row count and the offset just past the index
/// pairs when the footer matches.
fn family86_index(base: usize, data_size: u32) -> Option<(usize, usize)> {
    if mem::u32(base.checked_add(8)?)? != CONFIG_STAMP {
        return None;
    }
    let index_at = base.checked_add(8)?.checked_add(data_size as usize)?;
    let mut footer = [0u8; 16];
    if !mem::bytes(index_at, &mut footer) || footer != FOOTER {
        return None;
    }
    let count = mem::u32(index_at + 16)? as usize;
    // The stock resource has 86,715 index pairs. Allow room for appended
    // records but reject a random pattern that merely looks like a footer.
    if !(10_000..2_000_000).contains(&count) {
        return None;
    }
    Some((count, index_at + 20 + count * 8))
}

/// Family-166 has the same stamp at `+8`, then a counted first section after
/// the data region. The stamp alone removes the thousands of code/data false
/// positives the first scan produced; the section count is a second check.
fn family166_plausible(base: usize, data_size: u32) -> bool {
    if mem::u32(base + 8) != Some(CONFIG_STAMP) {
        return false;
    }
    let section = match base.checked_add(8).and_then(|v| v.checked_add(data_size as usize)) {
        Some(v) => v,
        None => return false,
    };
    mem::u32(section).is_some_and(|count| count > 0 && count < 1_000_000)
}

fn hex(address: usize, len: usize) -> String {
    let mut buf = vec![0u8; len];
    if !mem::bytes(address, &mut buf) {
        return "?".into();
    }
    buf.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}
