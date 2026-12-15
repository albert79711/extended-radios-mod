//! Read-only probe for the RPF entry read/decode path.
//!
//! The audio-config resources are streamed out of `audio.rpf`; the RPF layer
//! does not allocate one contiguous decoded buffer. This hook observes the
//! decoded-byte dispatch at `0x140314330` and aggregates reads per entry object:
//!
//! ```text
//! int 0x314330(entry, state, void *dest, int count)
//! ```
//!
//! For each distinct entry it logs the member index (`state+0x10008`), the
//! stream position (`state+0x10010`), the requested count, and the cumulative
//! bytes requested. The family-86/166 members stand out at 11,030,779 and
//! 15,574,463 bytes.
//!
//! Nothing is written. The hook only reads registers and the state fields.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use std::time::Duration;

use crate::hook::{hook_entry, tail_call_chain, Patch, Regs};
use crate::{log, mem, CONFIG};

/// `0x140314330` absolute; RVA 0x314330 on image base 0x140000000.
const RVA_CONFIG_READ: usize = 0x0031_4330;
const ENTRY_CONFIG_READ: [u8; 16] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x44, 0x89, 0xCE, 0x4C, 0x89,
    0xC7,
];

#[derive(Default)]
struct ReadStats {
    calls: u64,
    bytes: u64,
    next_log: u64,
    logs: u32,
    first_index: u64,
    last_index: u64,
    last_pos: u64,
    last_count: u32,
}

/// Keyed by `(entry object, member index)`, not by entry alone: one archive
/// object serves many members, and the first version's per-entry cap hid the
/// config resources after enough other members had used the same object.
static READS: Mutex<Option<HashMap<(usize, u64), ReadStats>>> = Mutex::new(None);

/// Direct calls to the size accessor, found in the RPF helpers:
/// `0x1428CD3F0`, `0x1428CD7F3`, `0x1428CF970`.
const RVA_SIZE_CALLS: [usize; 3] = [0x028C_D3F0, 0x028C_D7F3, 0x028C_F970];
static SIZE_ORIG: [AtomicUsize; 3] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];
static SIZE_LOGGED: Mutex<Option<HashSet<(usize, u32)>>> = Mutex::new(None);

type SizeFn = unsafe extern "C" fn(usize, u32) -> u64;

fn log_size(entry: usize, index: u32, size: u64) {
    let mut guard = SIZE_LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    let set = guard.get_or_insert_with(HashSet::new);
    if set.len() >= 512 || !set.insert((entry, index)) {
        return;
    }
    log(&format!(
        "[config] size entry=0x{entry:X} idx=0x{index:X} size={size} (0x{size:X})"
    ));
}

macro_rules! size_wrapper {
    ($name:ident, $slot:expr) => {
        unsafe extern "C" fn $name(entry: usize, index: u32) -> u64 {
            let orig = SIZE_ORIG[$slot].load(Ordering::Relaxed);
            if orig == 0 {
                return 0;
            }
            let f: SizeFn = unsafe { std::mem::transmute(orig) };
            let size = unsafe { f(entry, index) };
            log_size(entry, index, size);
            size
        }
    };
}

size_wrapper!(log_size0, 0);
size_wrapper!(log_size1, 1);
size_wrapper!(log_size2, 2);

/// Dump the audio-config manager's category tables after startup. The config
/// resource is loaded before the DLL, so these runtime tables are the part we
/// can actually reach. Read-only.
pub fn start_tables() {
    if !CONFIG.get().is_some_and(|c| c.trace_config_tables) {
        return;
    }
    std::thread::spawn(|| {
        for (i, seconds) in [5u64, 30, 90].iter().enumerate() {
            std::thread::sleep(Duration::from_secs(*seconds));
            log(&format!("[ctable] dump {} after {}s", i + 1, seconds));
            unsafe { dump_tables() };
        }
    });
}

unsafe fn dump_tables() {
    let base = crate::base();
    if base < 0x1_0000 {
        return;
    }
    type GetManagerFn = unsafe extern "C" fn(u32) -> usize;
    let get: GetManagerFn = unsafe { std::mem::transmute(base + 0x04DD_B100) };
    let mgr = unsafe { get(2) };
    if mgr < 0x1_0000 {
        log(&format!("[ctable] manager 2 invalid: 0x{mgr:X}"));
        return;
    }
    let cats = mem::u64(mgr + 0x58).unwrap_or(0) as usize;
    let cat_count = mem::u16(mgr + 0x60).unwrap_or(0) as usize;
    log(&format!(
        "[ctable] mgr=0x{mgr:X} cats=0x{cats:X} cat_count={cat_count}"
    ));
    if cats < 0x1_0000 || cat_count == 0 || cat_count > 64 {
        return;
    }
    for i in 0..cat_count {
        let cat = cats + i * 0xF8;
        let valid = mem::u8(cat + 0xF1).unwrap_or(0);
        let count = mem::u32(cat + 0x94).unwrap_or(0);
        let table = mem::u64(cat + 0x98).unwrap_or(0) as usize;
        let alt_count = mem::u32(cat + 0x1C).unwrap_or(0);
        let alt_table = mem::u64(cat + 0x28).unwrap_or(0) as usize;
        log(&format!(
            "[ctable] cat={i} valid={valid} count={count} table=0x{table:X} \
             alt_count={alt_count} alt_table=0x{alt_table:X} \
             f80=0x{:X} f88=0x{:X} f90=0x{:X} fa0=0x{:X}",
            mem::u64(cat + 0x80).unwrap_or(0),
            mem::u64(cat + 0x88).unwrap_or(0),
            mem::u64(cat + 0x90).unwrap_or(0),
            mem::u64(cat + 0xA0).unwrap_or(0)
        ));
        if valid == 1 && table >= 0x1_0000 && count > 0 {
            let take = (count as usize).min(4);
            for j in 0..take {
                let at = table + j * 10;
                let a = mem::u32(at).unwrap_or(0);
                let b = mem::u32(at + 4).unwrap_or(0);
                let c = mem::u16(at + 8).unwrap_or(0) as u32;
                log(&format!(
                    "[ctable] cat={i} row={j} a=0x{a:08x} b=0x{b:08x} c=0x{c:04x}"
                ));
            }
        }
        if i < 3 {
            let mut words = Vec::new();
            for off in (0..0xF8).step_by(8) {
                words.push(format!("{:016x}", mem::u64(cat + off).unwrap_or(0)));
            }
            log(&format!("[ctable] cat={i} struct={}", words.join(" ")));
        }
        if alt_count > 0 && alt_table >= 0x1_0000 {
            for j in 0..(alt_count as usize).min(4) {
                let at = alt_table + j * 8;
                let key = mem::u32(at).unwrap_or(0);
                let offset = mem::u32(at + 4).unwrap_or(0);
                log(&format!(
                    "[ctable] cat={i} alt_row={j} key=0x{key:08x} offset=0x{offset:08x}"
                ));
            }
        }
    }
}

pub fn patches(base: usize) -> (Vec<Patch>, Vec<String>) {
    let mut patches = Vec::new();
    let mut notes = Vec::new();
    if !CONFIG.get().is_some_and(|c| c.trace_config_reads) {
        return (patches, notes);
    }
    match hook_entry(
        base + RVA_CONFIG_READ,
        &ENTRY_CONFIG_READ,
        before_config_read,
        "RPF decoded read",
    ) {
        Ok(p) => patches.push(p),
        Err(e) => notes.push(e),
    }

    let wrappers: [usize; 3] = [
        log_size0 as *const () as usize,
        log_size1 as *const () as usize,
        log_size2 as *const () as usize,
    ];
    for (slot, rva) in RVA_SIZE_CALLS.iter().enumerate() {
        match tail_call_chain(base + rva, wrappers[slot], "RPF decoded-size call") {
            Ok((p, orig)) => {
                SIZE_ORIG[slot].store(orig, Ordering::Relaxed);
                patches.push(p);
            }
            Err(e) => notes.push(e),
        }
    }
    (patches, notes)
}

unsafe extern "C" fn before_config_read(regs: *mut Regs) {
    let Some(config) = CONFIG.get() else { return };
    if !config.trace_config_reads {
        return;
    }
    let r = unsafe { &*regs };
    let entry = r.rcx as usize;
    let state = r.rdx as usize;
    let dest = r.r8 as usize;
    let count = r.r9 as u32;
    if entry < 0x1_0000 || state < 0x1_0000 {
        return;
    }
    let index = mem::u64(state + 0x10008).unwrap_or(0);
    let position = mem::u64(state + 0x10010).unwrap_or(0);
    let vtable = mem::u64(entry).unwrap_or(0);

    let mut guard = READS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let stats = map.entry((entry, index)).or_insert_with(|| ReadStats {
        first_index: index,
        ..ReadStats::default()
    });
    stats.calls += 1;
    stats.bytes = stats.bytes.saturating_add(count as u64);
    stats.last_index = index;
    stats.last_pos = position;
    stats.last_count = count;

    // Small resident/SFX reads are noise. The config members are 11 MB and
    // 15.5 MB, and music AWCs are multi-MB, so start reporting at 1 MB.
    let big = stats.bytes >= 1_000_000;
    let crossed = stats.bytes >= stats.next_log;
    let periodic = stats.calls % 1024 == 0;
    if big && stats.logs < 64 && (stats.logs == 0 || crossed || periodic) {
        while stats.next_log <= stats.bytes {
            stats.next_log = stats.next_log.saturating_add(1_000_000);
        }
        stats.logs += 1;
        log(&format!(
            "[config] read entry=0x{entry:X} vt=0x{vtable:X} state=0x{state:X} \
             idx=0x{index:X} pos=0x{position:X} dest=0x{dest:X} count={count} \
             calls={} total={} first_idx=0x{:X} last_idx=0x{:X}",
            stats.calls,
            stats.bytes,
            stats.first_index,
            stats.last_index
        ));
    }
}
