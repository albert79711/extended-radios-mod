//! Radio-wheel song/artist text for the custom library.
//!
//! The wheel does not look up the family-86 bank name. It asks the two native
//! getters `0x4C0BBD0` (song) and `0x4C0BD00` (artist); both call
//! `0x2462C30(program)` to get a numeric text id, format it as `%dS` / `%dA`,
//! and hash that string through the text dictionary (`0x4FFE10`). Stock songs
//! resolve because the game ships a dictionary entry for the id.
//!
//! We give every custom program a synthetic text id and serve the matching
//! `joaat("<id>S")` / `joaat("<id>A")` dictionary entries from the sidecar
//! title/artist. The active program's current slot hash (program+0x2F8 -> +8)
//! identifies the song, so the answer stays per entity: cars, NPC cars and
//! world radios all get the song that is actually playing at their station.
//!
//! The fake text object is the native `{vtable, const char *text}` model. We
//! copy the vtable from a real dictionary result and point +8 at our own text
//! buffer. No dictionary is written or extended.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::hook::{hook_entry_call, Patch};
use crate::{library, log, mem};

const RVA_TRACK_TEXT_ID: usize = 0x0246_2C30;
const RVA_DICT_LOOKUP: usize = 0x004F_FE10;
const PROGRAM_CURRENT_TRACK: usize = 0x2F8;

/// `0x2462C30`: push rsi; sub rsp,0x20; mov rax,[rcx]
const PROLOGUE_TRACK_TEXT: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x01];
/// `0x4FFE10`: push rsi; sub rsp,0x20; mov eax,ecx; not eax; test eax,0x3fffff
const PROLOGUE_DICT: &[u8] = &[
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xC8, 0xF7, 0xD0, 0xA9, 0xFF, 0xFF, 0x3F, 0x00,
];

const OBJECT: usize = 0x10;
const BUFFER: usize = 0x200;

type TrackTextFn = unsafe extern "C" fn(usize) -> u32;
type DictLookupFn = unsafe extern "C" fn(u32, u32) -> usize;

static TRACK_TEXT_ORIG: AtomicUsize = AtomicUsize::new(0);
static DICT_ORIG: AtomicUsize = AtomicUsize::new(0);

/// 0 = no pool, 1 = pool allocated, 2 = fake objects initialized.
static POOL_STATE: AtomicU8 = AtomicU8::new(0);
static TEMPLATE_VTABLE: AtomicUsize = AtomicUsize::new(0);
static TEMPLATE_KIND: AtomicU8 = AtomicU8::new(0);
static LOGGED_SERVES: AtomicUsize = AtomicUsize::new(0);

struct Label {
    hash: u32,
    object: usize,
}

struct Entry {
    slot: u32,
    text_id: u32,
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
            text_id: song.text_id,
            title_object,
            artist_object,
            title_buffer,
            artist_buffer,
            title: song.title,
            artist: song.artist,
        });
    }
    labels.sort_unstable_by_key(|label| label.hash);

    let song_count = entries.len();
    let label_count = labels.len();
    if POOL.set(Pool { labels, entries }).is_ok() {
        POOL_STATE.store(1, Ordering::Release);
        log(&format!(
            "[ui] prepared {song_count} songs and {label_count} text labels"
        ));
    }
}

/// Install the two text hooks. Returns patches for the caller's `write_live`.
pub(crate) fn patches(base: usize) -> (Vec<Patch>, Vec<String>) {
    let mut patches = Vec::new();
    let mut notes = Vec::new();

    match hook_entry_call(
        base + RVA_TRACK_TEXT_ID,
        PROLOGUE_TRACK_TEXT,
        track_text_detour as *const () as usize,
        "radio track text id",
    ) {
        Ok((patch, original)) => {
            TRACK_TEXT_ORIG.store(original, Ordering::Release);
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

    if patches.len() == 2 {
        log("[ui] song/artist text hooks installed (text-id + dictionary)");
    }
    (patches, notes)
}

unsafe extern "C" fn track_text_detour(program: usize) -> u32 {
    if let Some(text_id) = custom_text_id(program) {
        return text_id;
    }
    let original = TRACK_TEXT_ORIG.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    let call: TrackTextFn = unsafe { std::mem::transmute(original) };
    unsafe { call(program) }
}

unsafe extern "C" fn dict_detour(dictionary: u32, hash: u32) -> usize {
    if let Some(pool) = POOL.get() {
        if let Ok(index) = pool.labels.binary_search_by_key(&hash, |label| label.hash) {
            if ensure_text(pool, dictionary) {
                if LOGGED_SERVES.fetch_add(1, Ordering::Relaxed) < 8 {
                    log(&format!("[ui] served custom text label=0x{hash:08x}"));
                }
                return pool.labels[index].object;
            }
        }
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

fn custom_text_id(program: usize) -> Option<u32> {
    let pool = POOL.get()?;
    if program < 0x1_0000 {
        return None;
    }
    let track = mem::u64(program + PROGRAM_CURRENT_TRACK)? as usize;
    if track < 0x1_0000 {
        return None;
    }
    let slot = mem::u32(track + 8)?;
    pool.entries
        .iter()
        .find(|entry| entry.slot == slot)
        .map(|entry| entry.text_id)
}

/// The first stock dictionary answer gives us a real object with the native
/// vtable and text encoding. Until that happens our label answers 0; the wheel
/// asks again on the next frame, so a single blank frame is the only cost.
fn ensure_text(pool: &Pool, _dictionary: u32) -> bool {
    if POOL_STATE.load(Ordering::Acquire) == 2 {
        return true;
    }
    if TEMPLATE_VTABLE.load(Ordering::Acquire) == 0 {
        return false;
    }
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
