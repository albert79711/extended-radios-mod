//! Radio-wheel song/artist text for the custom library.
//!
//! The wheel does not look up the family-86 bank name. The native handlers
//! `0x4C0BBD0` (song) and `0x4C0BD00` (artist) ask the game for the active
//! program's numeric text id, format it as `%dS` / `%dA`, and resolve the
//! resulting label hash through the text dictionary (`0x4FFE10`). Stock songs
//! work because the game ships a dictionary entry for that id.
//!
//! We hook the two getters directly. For an entity whose active slot is one of
//! our custom slots, we return `joaat("<text-id>S")` / `joaat("<text-id>A")`;
//! every other entity goes to the original getter untouched. The dictionary
//! hook serves the matching title/artist from `library.bin` v2.
//!
//! `0x4C088C0(entity)` returns the live kind-15 slot hash, so the answer stays
//! per entity: cars, NPC cars and world radios playing different stations all
//! resolve correctly. No global "current song" state is involved.
//!
//! The fake text object is the native `{vtable, const char *text}` model. We
//! copy the vtable/encoding from a real stock text object and point +8 at our
//! own buffer. No dictionary is written or extended.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::hook::{hook_entry_call, Patch};
use crate::{library, log, mem};

const RVA_SONG_TEXT: usize = 0x04C0_BBD0;
const RVA_ARTIST_TEXT: usize = 0x04C0_BD00;
/// `entity[2] -> station hash` (the same helper the getter uses).
const RVA_STATION_OF: usize = 0x04C0_8790;
const RVA_DICT_LOOKUP: usize = 0x004F_FE10;
const PROGRAM_CURRENT_TRACK: usize = 0x2F8;

/// `0x4C0BBD0` / `0x4C0BD00`: push rsi; sub rsp,0x50; mov rax,[rcx]; ...
const PROLOGUE_GETTER: &[u8] = &[
    0x56, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x8B, 0x01, 0x48, 0x8B, 0x49, 0x08, 0x48, 0x89, 0x44,
    0x24, 0x28,
];
/// `0x4FFE10`: push rsi; sub rsp,0x20; mov eax,ecx; not eax; test eax,0x3fffff
const PROLOGUE_DICT: &[u8] = &[
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xC8, 0xF7, 0xD0, 0xA9, 0xFF, 0xFF, 0x3F, 0x00,
];

const OBJECT: usize = 0x10;
const BUFFER: usize = 0x200;

type GetterFn = unsafe extern "C" fn(*const u64) -> u32;
type StationOfFn = unsafe extern "C" fn(*mut u32, *const u64);
type DictLookupFn = unsafe extern "C" fn(u32, u32) -> usize;

static SONG_ORIG: AtomicUsize = AtomicUsize::new(0);
static ARTIST_ORIG: AtomicUsize = AtomicUsize::new(0);
static STATION_OF: AtomicUsize = AtomicUsize::new(0);
static DICT_ORIG: AtomicUsize = AtomicUsize::new(0);
static STATION_CACHE: OnceLock<Mutex<HashMap<u32, usize>>> = OnceLock::new();

/// 0 = no pool, 1 = pool allocated, 2 = fake objects initialized.
static POOL_STATE: AtomicU8 = AtomicU8::new(0);
static TEMPLATE_VTABLE: AtomicUsize = AtomicUsize::new(0);
static TEMPLATE_KIND: AtomicU8 = AtomicU8::new(0);
static LOGGED_SERVES: AtomicUsize = AtomicUsize::new(0);
static LOGGED_GETTERS: AtomicUsize = AtomicUsize::new(0);
static LOGGED_LOOKUPS: AtomicUsize = AtomicUsize::new(0);

struct Label {
    hash: u32,
    object: usize,
}

struct Entry {
    slot: u32,
    title_label: u32,
    artist_label: u32,
    title_object: usize,
    artist_object: usize,
    title_buffer: usize,
    artist_buffer: usize,
    title: String,
    artist: String,
}

struct Pool {
    labels: Vec<Label>,
    entries: Vec<Entry>,
}

static POOL: OnceLock<Pool> = OnceLock::new();

/// Called from the library thread once the library file has been parsed.
/// Allocates the fake objects and text buffers outside the text hook, so the
/// hook itself only writes into pre-owned memory.
pub(crate) fn prepare() {
    if POOL.get().is_some() {
        return;
    }
    let songs = library::ui_songs();
    if songs.is_empty() {
        return;
    }
    let stride = 2 * OBJECT + 2 * BUFFER;
    let need = songs.len() * stride + 0x100;
    // Vec<u64> gives an 8-byte-aligned base; the layout keeps every object and
    // buffer aligned. The allocation is leaked for the process lifetime.
    let mut words = vec![0u64; (need + 7) / 8];
    let base = words.as_mut_ptr() as usize;
    std::mem::forget(words);

    let mut labels = Vec::with_capacity(songs.len() * 2);
    let mut entries = Vec::with_capacity(songs.len());
    let marker = crate::CONFIG.get().filter(|c| c.ui_custom_song_marker);
    let prefix = marker.map_or("", |c| c.ui_custom_song_prefix.as_str());
    for (index, song) in songs.into_iter().enumerate() {
        let at = base + index * stride;
        let title_object = at;
        let artist_object = at + OBJECT;
        let title_buffer = at + 2 * OBJECT;
        let artist_buffer = title_buffer + BUFFER;
        labels.push(Label {
            hash: song.title_label,
            object: title_object,
        });
        labels.push(Label {
            hash: song.artist_label,
            object: artist_object,
        });
        entries.push(Entry {
            slot: song.slot,
            title_label: song.title_label,
            artist_label: song.artist_label,
            title_object,
            artist_object,
            title_buffer,
            artist_buffer,
            title: marked_title(prefix, song.title),
            artist: song.artist,
        });
    }
    labels.sort_unstable_by_key(|label| label.hash);

    let song_count = entries.len();
    let label_count = labels.len();
    if POOL.set(Pool { labels, entries }).is_ok() {
        POOL_STATE.store(1, Ordering::Release);
        log(&format!(
            "[ui] prepared {song_count} songs and {label_count} text labels (marker={})",
            if prefix.is_empty() {
                "off".to_string()
            } else {
                format!("{prefix:?}")
            }
        ));
    }
}

/// Prefix only text served from our library; stock titles never reach this
/// pool. An empty prefix is treated as "marker off". INI values are trimmed,
/// so add the separator here unless the configured prefix already ends in
/// whitespace.
fn marked_title(prefix: &str, title: String) -> String {
    if prefix.is_empty() || title.starts_with(prefix) {
        title
    } else {
        let mut marked = String::with_capacity(prefix.len() + title.len() + 1);
        marked.push_str(prefix);
        if !prefix.chars().last().is_some_and(char::is_whitespace) {
            marked.push(' ');
        }
        marked.push_str(&title);
        marked
    }
}

/// Install the song/artist getters and the dictionary hook. Returns patches
/// for the caller's `write_live`.
pub(crate) fn patches(base: usize) -> (Vec<Patch>, Vec<String>) {
    let mut patches = Vec::new();
    let mut notes = Vec::new();

    match hook_entry_call(
        base + RVA_SONG_TEXT,
        PROLOGUE_GETTER,
        song_detour as *const () as usize,
        "radio song text getter",
    ) {
        Ok((patch, original)) => {
            SONG_ORIG.store(original, Ordering::Release);
            patches.push(patch);
        }
        Err(error) => notes.push(error),
    }

    match hook_entry_call(
        base + RVA_ARTIST_TEXT,
        PROLOGUE_GETTER,
        artist_detour as *const () as usize,
        "radio artist text getter",
    ) {
        Ok((patch, original)) => {
            ARTIST_ORIG.store(original, Ordering::Release);
            patches.push(patch);
        }
        Err(error) => notes.push(error),
    }

    match hook_entry_call(
        base + RVA_DICT_LOOKUP,
        PROLOGUE_DICT,
        dict_detour as *const () as usize,
        "radio text dictionary",
    ) {
        Ok((patch, original)) => {
            DICT_ORIG.store(original, Ordering::Release);
            patches.push(patch);
        }
        Err(error) => notes.push(error),
    }

    STATION_OF.store(base + RVA_STATION_OF, Ordering::Release);

    if patches.len() == 3 {
        log("[ui] song/artist text hooks installed (getters + dictionary)");
    }
    (patches, notes)
}

unsafe extern "C" fn song_detour(entity: *const u64) -> u32 {
    answer(false, entity)
}

unsafe extern "C" fn artist_detour(entity: *const u64) -> u32 {
    answer(true, entity)
}

fn answer(artist: bool, entity: *const u64) -> u32 {
    let original = if artist {
        ARTIST_ORIG.load(Ordering::Acquire)
    } else {
        SONG_ORIG.load(Ordering::Acquire)
    };
    if original == 0 {
        return 0;
    }
    let call: GetterFn = unsafe { std::mem::transmute(original) };
    let stock = unsafe { call(entity) };

    let station = if entity.is_null() {
        0
    } else {
        station_of(entity)
    };
    let slot = active_slot(station);
    let custom = custom_label(slot, artist);
    if LOGGED_GETTERS.fetch_add(1, Ordering::Relaxed) < 64 {
        log(&format!(
            "[ui] getter {} entity=0x{:x} station=0x{station:08x} slot=0x{slot:08x} custom={}",
            if artist { "artist" } else { "song" },
            entity as usize,
            custom
                .map(|label| format!("0x{label:08x}"))
                .unwrap_or_else(|| "-".into())
        ));
    }
    custom.unwrap_or(stock)
}

fn station_of(entity: *const u64) -> u32 {
    let address = STATION_OF.load(Ordering::Acquire);
    if address == 0 {
        return 0;
    }
    let call: StationOfFn = unsafe { std::mem::transmute(address) };
    let mut station = 0u32;
    unsafe { call(&mut station, entity) };
    station
}

/// The station timeline is shared, so the active program's current slot is the
/// right answer for every entity tuned to this station. Only stations with a
/// custom library can hold our songs.
fn active_slot(station: u32) -> u32 {
    if !library::station_has_songs(station) {
        return 0;
    }
    let Some(station) = station_object(station) else {
        return 0;
    };
    let program = crate::radio::get_active_program(station);
    if program < 0x1_0000 {
        return 0;
    }
    let track = mem::u64(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    if track < 0x1_0000 {
        return 0;
    }
    mem::u32(track + 8).unwrap_or(0)
}

fn station_object(hash: u32) -> Option<usize> {
    let cache = STATION_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(station) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hash)
        .copied()
    {
        let meta = mem::u64(station + 0x360).unwrap_or(0) as usize;
        if meta >= 0x1_0000 && mem::u32(meta + 0x08) == Some(hash) {
            return Some(station);
        }
    }
    let station = library::find_station(crate::base(), hash)?;
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hash, station);
    Some(station)
}

fn custom_label(slot: u32, artist: bool) -> Option<u32> {
    if slot == 0 {
        return None;
    }
    let pool = POOL.get()?;
    let entry = pool.entries.iter().find(|entry| entry.slot == slot)?;
    Some(if artist {
        entry.artist_label
    } else {
        entry.title_label
    })
}

unsafe extern "C" fn dict_detour(dictionary: u32, hash: u32) -> usize {
    let mut custom_label = false;
    if let Some(pool) = POOL.get() {
        if let Ok(index) = pool.labels.binary_search_by_key(&hash, |label| label.hash) {
            custom_label = true;
            if ensure_text(pool, dictionary) {
                if LOGGED_SERVES.fetch_add(1, Ordering::Relaxed) < 8 {
                    log(&format!("[ui] served custom text label=0x{hash:08x}"));
                }
                return pool.labels[index].object;
            }
        }
    }
    if LOGGED_LOOKUPS.fetch_add(1, Ordering::Relaxed) < 64 {
        log(&format!(
            "[ui] dict hash=0x{hash:08x} custom={custom_label} template={}",
            TEMPLATE_VTABLE.load(Ordering::Acquire) != 0
        ));
    }

    let original = DICT_ORIG.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: DictLookupFn = unsafe { std::mem::transmute(original) };
    let answer = unsafe { call(dictionary, hash) };
    if answer != 0 && TEMPLATE_VTABLE.load(Ordering::Acquire) == 0 {
        capture_template(answer);
    }
    answer
}

/// The first stock dictionary answer gives us a real object with the native
/// vtable and text encoding. Until that happens our label answers 0; the wheel
/// asks again on the next frame, so a single blank frame is the only cost.
fn ensure_text(_pool: &Pool, _dictionary: u32) -> bool {
    if POOL_STATE.load(Ordering::Acquire) == 2 {
        return true;
    }
    if TEMPLATE_VTABLE.load(Ordering::Acquire) == 0 {
        return false;
    }
    let pool = match POOL.get() {
        Some(pool) => pool,
        None => return false,
    };
    if POOL_STATE
        .compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        initialize(pool);
    }
    POOL_STATE.load(Ordering::Acquire) == 2
}

fn capture_template(object: usize) -> bool {
    let mut head = [0u8; 16];
    if !mem::bytes(object, &mut head) {
        return false;
    }
    let vtable = u64::from_le_bytes(head[0..8].try_into().unwrap_or([0; 8])) as usize;
    let text = u64::from_le_bytes(head[8..16].try_into().unwrap_or([0; 8])) as usize;
    let base = crate::base();
    if base < 0x1_0000
        || vtable < base
        || vtable >= base + crate::title::TITLE_SIZE_OF_IMAGE as usize
    {
        return false;
    }
    let kind = text_kind(text);
    if kind == 0 {
        return false;
    }
    if TEMPLATE_VTABLE
        .compare_exchange(0, vtable, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        TEMPLATE_KIND.store(kind, Ordering::Release);
        log(&format!(
            "[ui] text template vtable=0x{vtable:x} encoding={}",
            if kind == 2 { "UTF-16" } else { "UTF-8" }
        ));
    }
    true
}

fn initialize(pool: &Pool) {
    let vtable = TEMPLATE_VTABLE.load(Ordering::Acquire);
    let kind = TEMPLATE_KIND.load(Ordering::Acquire);
    if vtable == 0 || kind == 0 {
        return;
    }
    for entry in &pool.entries {
        write_object(entry.title_object, entry.title_buffer, &entry.title, vtable, kind);
        write_object(
            entry.artist_object,
            entry.artist_buffer,
            &entry.artist,
            vtable,
            kind,
        );
    }
    log("[ui] fake text objects initialized");
}

fn write_object(object: usize, buffer: usize, text: &str, vtable: usize, kind: u8) {
    unsafe {
        std::ptr::write_bytes(object as *mut u8, 0, 0x10);
        std::ptr::write_unaligned(object as *mut u64, vtable as u64);
        std::ptr::write_unaligned((object + 8) as *mut u64, buffer as u64);
    }
    write_text(buffer, text, kind);
}

fn write_text(buffer: usize, text: &str, kind: u8) {
    unsafe {
        std::ptr::write_bytes(buffer as *mut u8, 0, BUFFER);
        if kind == 2 {
            let mut at = 0usize;
            for unit in text.encode_utf16() {
                if at + 2 >= BUFFER {
                    break;
                }
                std::ptr::write_unaligned((buffer + at) as *mut u16, unit);
                at += 2;
            }
        } else {
            let bytes = text.as_bytes();
            let take = bytes.len().min(BUFFER - 1);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, take);
        }
    }
}

/// 1 = UTF-8, 2 = UTF-16LE, 0 = unknown.
fn text_kind(address: usize) -> u8 {
    let mut bytes = [0u8; 128];
    if address < 0x1_0000 || !mem::bytes(address, &mut bytes) {
        return 0;
    }
    let mut text_len = 0usize;
    while text_len < bytes.len() && bytes[text_len] != 0 {
        if bytes[text_len] < 0x20 && bytes[text_len] != b'\t' {
            break;
        }
        text_len += 1;
    }
    if text_len >= 2 && text_len < bytes.len() && bytes[text_len] == 0 {
        return 1;
    }
    let mut units = 0usize;
    while units * 2 + 1 < bytes.len()
        && bytes[units * 2 + 1] == 0
        && bytes[units * 2] >= 0x20
    {
        units += 1;
    }
    if units > 0 && units * 2 + 1 < bytes.len() && bytes[units * 2] == 0 && bytes[units * 2 + 1] == 0
    {
        return 2;
    }
    0
}
