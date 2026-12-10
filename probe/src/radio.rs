//! Read-only radio probes for game_scarlett_master.exe 1.0.2.1.
//!
//! The RVAs and entry bytes are the ones the custom-radio mod and the first-person research
//! verified for this exact build. The probe installs entry hooks, then dumps:
//!   - the radio station manager and its `audRadioStation` objects,
//!   - each station's metadata and 12-byte track list (meta+0x3C count, meta+0x40 entries),
//!   - the station's track hash map (station+0x3B8 / +0x3C0),
//!   - the current track at station+0x2F8 when it changes,
//!   - the 32 radio audio slots (`RadioDjSc_*`, `RadioDSP_*`, `Radio_M_*`, `Radio_S_*`),
//!   - optionally, audio-config track lookups and radio submix volumes.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::hook::{hook_entry, write_live, Patch, Regs};
use crate::mem;
use crate::{log, CONFIG};

// ---- RVAs from the preferred base 0x140000000 (Xbox 1.0.2.1) ----
pub const RVA_STATION_MGR: usize = 0x0AB5_CDF8;
pub const RVA_RADIO_AUDIO_ENTITY: usize = 0x0AA2_82E0;
pub const RVA_INIT_STATIONS: usize = 0x01DF_F060;
pub const RVA_STATION_INIT: usize = 0x0242_ECB0;
pub const RVA_STATION_UPDATE: usize = 0x050E_55F0;
pub const RVA_ADD_TRACK: usize = 0x014D_88E0;
pub const RVA_SET_OUTPUT_VOLUMES: usize = 0x04EE_DE30;
pub const RVA_LOOKUP_RECORD: usize = 0x04DD_3550;

const ENTRY_INIT_STATIONS: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x00, 0x00, 0x00,
];
const ENTRY_STATION_INIT: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x80, 0x00, 0x00,
    0x00,
];
const ENTRY_STATION_UPDATE: &[u8] = &[
    0x56, 0x57, 0x48, 0x81, 0xEC, 0x98, 0x00, 0x00, 0x00, 0x48, 0x89, 0xCE,
];
const ENTRY_ADD_TRACK: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
];
const ENTRY_SET_OUTPUT_VOLUMES: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
];
const ENTRY_LOOKUP_RECORD: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];

// `audRadioStation` offsets (verified against bbc-mods and this build's init/update code).
const STATION_META: usize = 0x360;
const STATION_CURRENT_TRACK: usize = 0x2F8;
const STATION_TRACK_MAP: usize = 0x3B8;
const STATION_TRACK_MAP_COUNT: usize = 0x3C0;
const META_FLAGS: usize = 0x01;
const META_HASH: usize = 0x08;
const META_WHEEL_POS: usize = 0x0C;
const META_EXTRA_HASH: usize = 0x14;
const META_TRACK_COUNT: usize = 0x3C;
const META_TRACKS: usize = 0x40;
const META_TRACK_STRIDE: usize = 0x0C;
const MGR_STATIONS: usize = 0x40;
const MGR_NUM_STATIONS: usize = 0x840;
const MGR_NUM_WHEEL: usize = 0x964;
const RADIO_SLOTS_BASE: usize = 0xBEC8; // RadioDjSc, then DSP, M, S; 8 i16 each

static LAST_TRACK: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);
static SEEN_STATIONS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
static SEEN_TRACK_ADDS: Mutex<Option<HashSet<(usize, usize)>>> = Mutex::new(None);
static TRACK_HASHES: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static SUBMIX_LAST: Mutex<Option<HashMap<u32, u32>>> = Mutex::new(None);
static LAST_MANAGER: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn u8_at(a: usize) -> Option<u8> {
    mem::u8(a)
}
#[inline]
fn u16_at(a: usize) -> Option<u16> {
    mem::u16(a)
}
#[inline]
fn u32_at(a: usize) -> Option<u32> {
    mem::u32(a)
}
#[inline]
fn u64_at(a: usize) -> Option<u64> {
    mem::u64(a)
}
#[inline]
fn f32_at(a: usize) -> Option<f32> {
    mem::u32(a).map(f32::from_bits)
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i != 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn read_hex(a: usize, n: usize) -> String {
    let mut b = vec![0u8; n];
    if mem::bytes(a, &mut b) {
        hex(&b)
    } else {
        "<unreadable>".into()
    }
}

/// Hash → display name for the 23 stock station keys (from the recovered radio catalog).
pub fn station_name(hash: u32) -> &'static str {
    match hash {
        0x0D1D_1DEF => "Leonida Jazz Radio",
        0x1E46_DD6F => "Radio La Ola",
        0x2D31_AB60 => "Radio On-U",
        0x52D5_C2C4 => "Symphony FM",
        0x5869_FB39 => "The Chamber 106.6",
        0x6C58_5BEC => "Emotion 98.3",
        0x8929_0E4E => "Flash FM",
        0x8AA1_5692 => "WKTT",
        0x914C_61B6 => "The Vault Radio",
        0xA7E5_57A1 => "VCRR",
        0xA9A6_5866 => "Cocoteo FM",
        0xACBC_6409 => "Worldwide FM",
        0xBD3E_E99F => "Gloriana Blues Radio",
        0xBD4F_1E73 => "Honey FM",
        0xC93A_6878 => "V-Rock",
        0xCBC0_2B72 => "Dirty South Classics",
        0xCBBA_9AA8 => "The Wipe",
        0xCBEC_B4F9 => "Stockyard FM",
        0xE3D4_F136 => "CircoLoco Records Radio",
        0xEF31_C3E4 => "Kaleidoscope FM",
        0xF208_2835 => "Back Country Radio",
        0xF399_2334 => "AfroBank FM",
        0xF7AA_5DA0 => "Vice City FM",
        0xFD09_4486 => "Mud Club",
        _ => "",
    }
}

fn station_label(hash: u32) -> String {
    let n = station_name(hash);
    if n.is_empty() {
        format!("0x{hash:08x}")
    } else {
        format!("0x{hash:08x} ({n})")
    }
}

/// One station: metadata, its serialized track list, its track hash map, and current track.
pub fn dump_station(tag: &str, station: usize) {
    if station < 0x10000 {
        return;
    }
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    let station_hash = if meta > 0x10000 {
        u32_at(meta + META_HASH)
    } else {
        None
    };
    let flags = if meta > 0x10000 {
        u32_at(meta + META_FLAGS)
    } else {
        None
    };
    let wheel = if meta > 0x10000 {
        u32_at(meta + META_WHEEL_POS)
    } else {
        None
    };
    let extra = if meta > 0x10000 {
        u32_at(meta + META_EXTRA_HASH)
    } else {
        None
    };
    const TRACK_COUNT_SAFE: u32 = 4096;
    let count = if meta > 0x10000 {
        u32_at(meta + META_TRACK_COUNT).unwrap_or(0)
    } else {
        0
    };
    log(&format!(
        "[{tag}] station ptr=0x{station:x} meta=0x{meta:x} hash={} flags=0x{:02x} wheel={} extra=0x{:08x} tracks={} trackmap={}/{}",
        station_hash.map(station_label).unwrap_or_else(|| "?".into()),
        flags.unwrap_or(0),
        wheel.unwrap_or(0),
        extra.unwrap_or(0),
        count,
        u64_at(station + STATION_TRACK_MAP).unwrap_or(0),
        u32_at(station + STATION_TRACK_MAP_COUNT).unwrap_or(0),
    ));
    if meta > 0x10000 {
        log(&format!("[{tag}] meta[0..0x40]={}", read_hex(meta, 0x40)));
        if count > 0 && count < TRACK_COUNT_SAFE {
            for i in 0..count {
                let e = meta + META_TRACKS + i as usize * META_TRACK_STRIDE;
                let h = u32_at(e);
                let a = u32_at(e + 4);
                let b = u32_at(e + 8);
                log(&format!(
                    "[{tag}] track[{i:03}] hash=0x{:08x} a=0x{:08x} b=0x{:08x} raw={}",
                    h.unwrap_or(0),
                    a.unwrap_or(0),
                    b.unwrap_or(0),
                    read_hex(e, META_TRACK_STRIDE),
                ));
            }
        }
    }
    dump_track_map(tag, station);
    dump_current_track(tag, station);
}

fn dump_track_map(tag: &str, station: usize) {
    let map = u64_at(station + STATION_TRACK_MAP).unwrap_or(0) as usize;
    let buckets = u32_at(station + STATION_TRACK_MAP_COUNT).unwrap_or(0) as usize;
    if map < 0x10000 || buckets == 0 || buckets > 4096 {
        return;
    }
    let mut nodes = 0usize;
    for i in 0..buckets {
        let mut node = u64_at(map + i * 8).unwrap_or(0) as usize;
        let mut depth = 0;
        while node > 0x10000 && depth < 64 && nodes < 4096 {
            let key = u32_at(node).unwrap_or(0);
            let data = u64_at(node + 8).unwrap_or(0);
            let next = u64_at(node + 0x10).unwrap_or(0) as usize;
            log(&format!(
                "[{tag}] map[{i:04}/{depth:02}] node=0x{node:x} key=0x{key:08x} data=0x{data:x} raw={}",
                read_hex(node, 0x28),
            ));
            node = next;
            depth += 1;
            nodes += 1;
        }
        if nodes >= 4096 {
            log(&format!("[{tag}] track map truncated at 4096 nodes"));
            break;
        }
    }
}

fn find_track_key(station: usize, target: usize) -> Option<u32> {
    let map = u64_at(station + STATION_TRACK_MAP)? as usize;
    let buckets = u32_at(station + STATION_TRACK_MAP_COUNT)? as usize;
    if map < 0x10000 || buckets == 0 || buckets > 4096 {
        return None;
    }
    let mut visited = 0usize;
    for i in 0..buckets {
        let mut node = u64_at(map + i * 8)? as usize;
        let mut depth = 0;
        while node > 0x10000 && depth < 64 && visited < 4096 {
            if node == target || u64_at(node + 8)? as usize == target {
                return u32_at(node);
            }
            node = u64_at(node + 0x10)? as usize;
            depth += 1;
            visited += 1;
        }
    }
    None
}

fn dump_current_track(tag: &str, station: usize) {
    let track = u64_at(station + STATION_CURRENT_TRACK).unwrap_or(0) as usize;
    if track < 0x10000 {
        return;
    }
    let duration = u32_at(track + 8).unwrap_or(0);
    let key = find_track_key(station, track);
    let f70 = u64_at(track + 0x70).unwrap_or(0);
    let f78 = u64_at(track + 0x78).unwrap_or(0);
    let f80 = u64_at(track + 0x80).unwrap_or(0);
    let f88 = u64_at(track + 0x88).unwrap_or(0);
    let f90 = u64_at(track + 0x90).unwrap_or(0);
    log(&format!(
        "[{tag}] current track=0x{track:x} key={} duration={}ms f70=0x{f70:x} f78=0x{f78:x} f80=0x{f80:x} f88=0x{f88:x} f90=0x{f90:x}",
        key.map(|k| format!("0x{k:08x}")).unwrap_or_else(|| "?".into()),
        duration,
    ));
    log(&format!(
        "[{tag}] current[0..0x80]={}",
        read_hex(track, 0x80)
    ));
}

/// Dump the manager, every station and the 32 radio audio slots named `RadioDjSc_*`, `RadioDSP_*`,
/// `Radio_M_*`, `Radio_S_*`.
pub fn dump_manager(base: usize) {
    let mgr = u64_at(base + RVA_STATION_MGR).unwrap_or(0) as usize;
    if mgr < 0x10000 {
        log("[manager] g_RadioStationManager is not valid yet");
        return;
    }
    let num = u32_at(mgr + MGR_NUM_STATIONS).unwrap_or(0);
    let wheel = u32_at(mgr + MGR_NUM_WHEEL).unwrap_or(0);
    log(&format!(
        "[manager] ptr=0x{mgr:x} num_stations={num} num_wheel={wheel} ui_table=0x{:x}/{}",
        u64_at(mgr + 0x08).unwrap_or(0),
        u16_at(mgr + 0x10).unwrap_or(0),
    ));
    dump_slots(base);
    if num == 0 || num > 256 {
        log(&format!(
            "[manager] station count {num} outside the expected 1..=256; not walking"
        ));
        return;
    }
    for i in 0..num {
        let st = u64_at(mgr + MGR_STATIONS + i as usize * 8).unwrap_or(0) as usize;
        if st > 0x10000 {
            dump_station(&format!("station[{i:02}]"), st);
        } else {
            log(&format!("[station[{i:02}]] empty slot"));
        }
    }
    LAST_MANAGER.store(mgr, Ordering::Release);
}

/// The title creates eight concurrent radio station slot groups, four audio entities each.
pub fn dump_slots(base: usize) {
    let at = base + RVA_RADIO_AUDIO_ENTITY + RADIO_SLOTS_BASE;
    for (kind, off) in [
        ("RadioDjSc", 0x00usize),
        ("RadioDSP", 0x10),
        ("Radio_M", 0x20),
        ("Radio_S", 0x30),
    ] {
        let mut ids = Vec::new();
        for i in 0..8 {
            let v = u16_at(at + off + i * 2).unwrap_or(0xffff) as i16;
            ids.push(v.to_string());
        }
        log(&format!("[slots] {kind}_0..7 = [{}]", ids.join(", ")));
    }
}

// ---- hooks ----

unsafe extern "C" fn before_init_stations(regs: *mut Regs) {
    let r = unsafe { &*regs };
    log(&format!("[hook] InitStations(mgr=0x{:x}) entered", r.rcx));
}

unsafe extern "C" fn before_station_init(regs: *mut Regs) {
    let station = unsafe { &*regs }.rcx as usize;
    if station < 0x10000 {
        return;
    }
    let mut seen = SEEN_STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 512 || !set.insert(station) {
        return;
    }
    drop(seen);
    dump_station("init", station);
}

unsafe extern "C" fn before_add_track(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_add_track) {
        return;
    }
    let r = unsafe { &*regs };
    let station = r.rcx as usize;
    let record = r.rdx as usize;
    if station < 0x10000 || record < 0x10000 {
        return;
    }
    let mut seen = SEEN_TRACK_ADDS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 4096 || !set.insert((station, record)) {
        return;
    }
    drop(seen);
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    let station_hash = if meta > 0x10000 {
        u32_at(meta + META_HASH).unwrap_or(0)
    } else {
        0
    };
    let map_key = u32_at(record + 8).unwrap_or(0);
    log(&format!(
        "[add] station=0x{station:x} hash={} record=0x{record:x} map_key=0x{map_key:08x} r8=0x{:x} r9=0x{:x}",
        station_label(station_hash),
        r.r8,
        r.r9,
    ));
    log(&format!("[add] record[0..0xC0]={}", read_hex(record, 0xC0)));
}

unsafe extern "C" fn before_station_update(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_update) {
        return;
    }
    let station = unsafe { &*regs }.rcx as usize;
    if station < 0x10000 {
        return;
    }
    let current = u64_at(station + STATION_CURRENT_TRACK).unwrap_or(0) as usize;
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    if meta < 0x10000 {
        return;
    }
    let hash = u32_at(meta + META_HASH).unwrap_or(0);
    let mut last = LAST_TRACK.lock().unwrap_or_else(|e| e.into_inner());
    let map = last.get_or_insert_with(HashMap::new);
    if map.get(&station).copied() == Some(current) {
        return;
    }
    map.insert(station, current);
    drop(last);
    if current < 0x10000 {
        log(&format!(
            "[update] station={} current=0",
            station_label(hash)
        ));
        return;
    }
    let key = find_track_key(station, current);
    let duration = u32_at(current + 8).unwrap_or(0);
    log(&format!(
        "[update] station={} current=0x{current:x} key={} duration={}ms",
        station_label(hash),
        key.map(|k| format!("0x{k:08x}"))
            .unwrap_or_else(|| "?".into()),
        duration,
    ));
    log(&format!(
        "[update] current[0..0x80]={}",
        read_hex(current, 0x80)
    ));
}

unsafe extern "C" fn before_submix(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_submixes) {
        return;
    }
    let r = unsafe { &*regs };
    let dst = r.rdx as u32;
    let base = crate::base();
    if base == 0 {
        return;
    }
    let Some(slot) = radio_slot(base, dst) else {
        return;
    };
    let vol = r.r9 as usize;
    let v0 = f32_at(vol).unwrap_or(f32::NAN);
    let v1 = f32_at(vol + 4).unwrap_or(f32::NAN);
    let v2 = f32_at(vol + 8).unwrap_or(f32::NAN);
    let v3 = f32_at(vol + 12).unwrap_or(f32::NAN);
    let bits = v0.to_bits()
        ^ v1.to_bits().rotate_left(7)
        ^ v2.to_bits().rotate_left(13)
        ^ v3.to_bits().rotate_left(21);
    let mut last = SUBMIX_LAST.lock().unwrap_or_else(|e| e.into_inner());
    let map = last.get_or_insert_with(HashMap::new);
    if map.get(&dst).copied() == Some(bits) {
        return;
    }
    map.insert(dst, bits);
    drop(last);
    log(&format!(
        "[submix] id={dst} slot={slot} vol=[{v0:.4}, {v1:.4}, {v2:.4}, {v3:.4}]"
    ));
}

unsafe extern "C" fn before_lookup_record(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_track_lookup) {
        return;
    }
    let r = unsafe { &*regs };
    let kind = r.r8 as u32;
    if kind != 0x1C {
        return;
    }
    let hash = r.rdx as u32;
    let mut seen = TRACK_HASHES.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() < 8192 && set.insert(hash) {
        drop(seen);
        log(&format!(
            "[lookup] type=0x1c hash=0x{hash:08x} config=0x{:x}",
            r.rcx
        ));
    }
}

fn radio_slot(base: usize, id: u32) -> Option<String> {
    let at = base + RVA_RADIO_AUDIO_ENTITY + RADIO_SLOTS_BASE;
    for (kind, off) in [
        ("RadioDjSc", 0x00usize),
        ("RadioDSP", 0x10),
        ("Radio_M", 0x20),
        ("Radio_S", 0x30),
    ] {
        for i in 0..8 {
            let v = u16_at(at + off + i * 2)? as i16;
            if v >= 0 && v as u32 == id {
                return Some(format!("{kind}_{i}"));
            }
        }
    }
    None
}

pub fn install(base: usize) -> Result<String, String> {
    let mut patches: Vec<Patch> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    let mut place = |rva: usize, entry: &[u8], before: crate::hook::Before, what: &'static str| {
        match hook_entry(base + rva, entry, before, what) {
            Ok(p) => patches.push(p),
            Err(e) => notes.push(e),
        }
    };
    place(
        RVA_INIT_STATIONS,
        ENTRY_INIT_STATIONS,
        before_init_stations,
        "InitStations",
    );
    place(
        RVA_STATION_INIT,
        ENTRY_STATION_INIT,
        before_station_init,
        "audRadioStation::Init",
    );
    place(
        RVA_ADD_TRACK,
        ENTRY_ADD_TRACK,
        before_add_track,
        "station track add",
    );
    place(
        RVA_STATION_UPDATE,
        ENTRY_STATION_UPDATE,
        before_station_update,
        "audRadioStation::Update",
    );
    place(
        RVA_SET_OUTPUT_VOLUMES,
        ENTRY_SET_OUTPUT_VOLUMES,
        before_submix,
        "audMixerSubmix::SetOutputVolumes",
    );
    place(
        RVA_LOOKUP_RECORD,
        ENTRY_LOOKUP_RECORD,
        before_lookup_record,
        "LookupRecord(type 0x1c)",
    );

    if let Err(e) = write_live(&patches) {
        return Err(format!(
            "write_live: {e}; hook notes: {}",
            notes.join(" | ")
        ));
    }
    if notes.is_empty() {
        Ok(format!("{} radio hooks installed", patches.len()))
    } else {
        Ok(format!(
            "{} radio hooks installed; skipped: {}",
            patches.len(),
            notes.join(" | ")
        ))
    }
}

/// Called by the worker after the title has run for a moment. Idempotent per manager pointer.
pub fn dump_manager_once(base: usize) {
    let mgr = u64_at(base + RVA_STATION_MGR).unwrap_or(0) as usize;
    if mgr < 0x10000 {
        return;
    }
    if LAST_MANAGER.load(Ordering::Acquire) == mgr {
        return;
    }
    dump_manager(base);
}

pub fn last_manager() -> usize {
    LAST_MANAGER.load(Ordering::Acquire)
}
