//! Install the clean custom-song library into the live audio-config tables.
//!
//! The audio config is loaded before the DLL, so the reachable copy is the
//! manager's runtime category table, not the RPF read. Category 0 holds the
//! family-86 handle rows:
//!
//! ```text
//! +0x10  data-region base
//! +0x18  u32 data size, u32 alternate-pair count
//! +0x28  alternate-pair table (8-byte {key, offset})
//! +0x90  u32 row capacity
//! +0x94  u32 row count
//! +0x98  10-byte row table {key, ref, tag}
//! +0xF1  valid flag (1)
//! ```
//!
//! `library.bin` (see `tools/build_runtime_library.py`) carries only the tail
//! records and rows. We allocate copies with the game allocator, append the
//! tail, and swap the category pointers. The stock bytes stay allocated and
//! unchanged, so every cached absolute pointer into the old data region stays
//! valid. New handles (`0x00200000 | row`) then resolve through the new table.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::{log, mem, CONFIG};

const RVA_GET_MANAGER: usize = 0x04DD_B100;
const RVA_GAME_ALLOC: usize = 0x04F9_7130;
/// `(handle, &ref)` from `0x144DD3330`; `(manager, ref) -> record` from
/// `0x144DD3390`; `AddTrack(station, wrapper_record, flags, extra)`.
const RVA_RESOLVE_REF: usize = 0x04DD_3330;
const RVA_RESOLVE_RECORD: usize = 0x04DD_3390;
const RVA_ADD_TRACK: usize = 0x014D_88E0;
const RVA_STATION_MGR: usize = 0x0AB5_CDF8;
/// `0x14764E3A0`: array of audio/config managers, indexed by the handle bits
/// 20..23. `0x144DDB100` is a bare `array[index]` load with no bounds check.
const RVA_MANAGERS: usize = 0x0764_E3A0;
const MGR_STATIONS: usize = 0x40;
const MGR_NUM_STATIONS: usize = 0x840;
const STATION_META: usize = 0x360;
const STATION_TRACK_MAP: usize = 0x3B8;
const STATION_TRACKMAP_COUNT: usize = 0x3C0;
const META_HASH: usize = 0x08;
/// Packed handle for the existing music group `0xB2` used by every custom wrapper.
const MUSIC_GROUP_HANDLE: u32 = 0x0020_00B2;
const GROUP_NODE_CAPACITY: usize = 0x00;
const GROUP_NODE_COUNT: usize = 0x04;
const GROUP_NODE_DATA: usize = 0x08;
const GROUP_NODE_ENTRY_STRIDE: usize = 16;

const CAT_STRIDE: usize = 0xF8;
const CAT_DATA_BASE: usize = 0x10;
const CAT_DATA_SIZE: usize = 0x18;
const CAT_ALT_TABLE: usize = 0x28;
/// 256-entry `{u32 base, u32 count}` directory into `CAT_ALT_TABLE`, keyed by
/// the low byte of the record key. The runtime binary-searches the directory's
/// slice of the alternate table when the manager's `+0xd6` bit 0 is set.
const CAT_ALT_DIRECTORY: usize = 0x58;
const ALT_BUCKETS: usize = 256;
const CAT_CAPACITY: usize = 0x90;
const CAT_COUNT: usize = 0x94;
const CAT_TABLE: usize = 0x98;
const CAT_VALID: usize = 0xF1;

const HEADER_MAGIC: &[u8; 4] = b"ERLX";
const HEADER_LEN: usize = 0x38;
const VERSION: u32 = 2;

/// 0 = not attempted, 1 = planned (dry run), 2 = installed, 3 = fatal.
/// Per-library progress: index currently being installed, phase 0=install,
/// 1=register, 2=done. The per-library plan is logged once with a bitset.
static NEXT_LIB: AtomicUsize = AtomicUsize::new(0);
static PHASE: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
static PLANNED: AtomicUsize = AtomicUsize::new(0);
static REGISTER_LOGGED: AtomicUsize = AtomicUsize::new(0);
static RETRIES: AtomicUsize = AtomicUsize::new(0);
/// Set when the initial one-shot install hit a fatal layout/limit error, so the
/// worker does not try to reconcile an uninstalled library.
static FAILED: AtomicUsize = AtomicUsize::new(0);
/// Signature of the previous stock-table read and how many consecutive reads
/// matched. The row resolver runs after the table is built; copying mid-pass
/// would freeze stock rows as unresolved.
static LAST_SIG: AtomicUsize = AtomicUsize::new(0);
static STABLE: AtomicUsize = AtomicUsize::new(0);
/// 0 = not dumped, 1 = managers dumped, 2 = category detail dumped.
static DUMPED: AtomicUsize = AtomicUsize::new(0);
/// Family-166 provider offsets per library; cached so a retry of the same
/// library does not append its provider records twice.
static F166_PROVIDERS: OnceLock<Mutex<Vec<Option<Vec<u32>>>>> = OnceLock::new();
/// Stock family-166 category layout captured before the first append. Expected
/// later layouts are derived from this, so a game reset/rebuild is detected by
/// the live category's data size, row count and alternate-pair count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct F166Layout {
    data_size: usize,
    rows: usize,
    alt_count: usize,
}

#[derive(Clone, Copy, Debug)]
struct F166Base {
    cat_index: usize,
    layout: F166Layout,
}

static F166_BASE: OnceLock<Mutex<Option<F166Base>>> = OnceLock::new();
/// Synthetic name ids served by the `0x48A40` name-lookup hook. Keeping them
/// out of the stock pool avoids reusing ids and scales to any song count.
const CUSTOM_NAME_BASE: u32 = 0x4000_0000;
static CUSTOM_NAMES: OnceLock<Vec<CString>> = OnceLock::new();

/// `[start, end)` of the live family-86 data copy that holds the appended
/// custom records. Used by the scheduler trace to classify a pointer as custom.
static CUSTOM_DATA_START: AtomicUsize = AtomicUsize::new(0);
static CUSTOM_DATA_END: AtomicUsize = AtomicUsize::new(0);

/// True when `ptr` points into the library's appended family-86 data.
pub(crate) fn is_custom_data(ptr: usize) -> bool {
    let start = CUSTOM_DATA_START.load(Ordering::Relaxed);
    let end = CUSTOM_DATA_END.load(Ordering::Relaxed);
    start != 0 && ptr >= start && ptr < end
}

/// First live row belonging to the appended custom records (stock row count).
static CUSTOM_ROW_BASE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn custom_row_base() -> usize {
    CUSTOM_ROW_BASE.load(Ordering::Relaxed)
}

/// Original stock family-86 data buffer and the live (possibly cloned) buffer.
/// Station objects cache metadata/root pointers into the stock buffer at Init
/// (`station+0x360`/`+0x380`), and the venue/station-set pointer map at
/// `manager+0xc90` is keyed by those stock pointers. After the installer swaps
/// in a cloned data buffer, lookups return pointers into the clone; a venue
/// station match compares the two and fails unless the clone pointer is mapped
/// back to the stock coordinate space.
static F86_STOCK_BASE: AtomicUsize = AtomicUsize::new(0);
static F86_STOCK_SIZE: AtomicUsize = AtomicUsize::new(0);
static F86_LIVE_BASE: AtomicUsize = AtomicUsize::new(0);
static F86_LIVE_SIZE: AtomicUsize = AtomicUsize::new(0);
/// Copy of the last installed family-86 full row table. A save reload can
/// replace the live table pointer/contents while leaving the data size, row
/// count and custom data tail intact; reconcile uses this snapshot to restore
/// the custom rows before re-registering station wrappers.
static F86_TABLE_SNAPSHOT: Mutex<Option<Vec<u8>>> = Mutex::new(None);
/// Pointer of the table buffer we last installed/restored. Repairing that
/// buffer in place keeps any game-side cached table pointer valid.
static F86_TABLE_PTR: AtomicUsize = AtomicUsize::new(0);

fn remember_family86_stock(data_base: usize, data_size: usize) {
    if data_base < 0x1_0000 || data_size == 0 {
        return;
    }
    if F86_STOCK_BASE
        .compare_exchange(0, data_base, Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        F86_STOCK_SIZE.store(data_size, Ordering::Release);
    }
}

fn remember_family86_live(data_base: usize, data_size: usize) {
    if data_base < 0x1_0000 || data_size == 0 {
        return;
    }
    F86_LIVE_BASE.store(data_base, Ordering::Release);
    F86_LIVE_SIZE.store(data_size, Ordering::Release);
}

/// Translate one pointer that addresses the live cloned family-86 data back to
/// the original stock buffer's coordinate space. Station objects cache stock
/// pointers (`station+0x360` metadata, `station+0x380` station root) and the
/// venue/station-set pointer maps are keyed by those stock pointers. Config
/// lookups after a clone return pointers into the live clone; normalizing them
/// to the stock coordinate space keeps pointer-identity comparisons working.
pub(crate) fn normalize_live_pointer(ptr: usize) -> usize {
    let stock_base = F86_STOCK_BASE.load(Ordering::Acquire);
    let stock_size = F86_STOCK_SIZE.load(Ordering::Acquire);
    let live_base = F86_LIVE_BASE.load(Ordering::Acquire);
    let live_size = F86_LIVE_SIZE.load(Ordering::Acquire);
    if stock_base == 0
        || stock_size == 0
        || live_base == 0
        || live_size == 0
        || live_base == stock_base
    {
        return ptr;
    }
    if ptr >= live_base && ptr < live_base.saturating_add(live_size) {
        let offset = ptr - live_base;
        if offset < stock_size {
            return stock_base + offset;
        }
    }
    ptr
}

/// Translate both station-root pointers used by the venue/station-set
/// comparison back to the original stock buffer's coordinate space.
pub(crate) fn normalize_venue_root_pointers(root: usize, target: usize) -> (usize, usize, bool) {
    let new_root = normalize_live_pointer(root);
    let new_target = normalize_live_pointer(target);
    let changed = new_root != root || new_target != target;
    (new_root, new_target, changed)
}

/// Called by the streamer's name lookup hook. Returns a stable NUL-terminated
/// path pointer for one of our synthetic ids.
pub(crate) fn custom_name(id: u32) -> Option<*const u8> {
    let index = id.checked_sub(CUSTOM_NAME_BASE)? as usize;
    CUSTOM_NAMES
        .get()
        .and_then(|names| names.get(index))
        .map(|name| name.as_ptr() as *const u8)
}
static LIBRARIES: OnceLock<Option<Vec<Library>>> = OnceLock::new();

struct Song {
    handle: u32,
    duration_ms: u32,
    name: String,
    title: String,
    artists: String,
    bpm_milli: u32,
    name_id: u32,
}

struct Library {
    station: u32,
    namespace: String,
    stock_data_size: usize,
    stock_rows: usize,
    template_key: u32,
    rows: Vec<u8>,
    data: Vec<u8>,
    songs: Vec<Song>,
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn resolve_path(path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    crate::SELF_PATH
        .get()
        .and_then(|self_path| self_path.parent())
        .map(|parent| parent.join(p))
        .unwrap_or_else(|| p.to_path_buf())
}

fn load_one(path: &Path) -> Option<Library> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) => {
            log(&format!("[library] cannot read {}: {e}", path.display()));
            return None;
        }
    };
    if raw.len() < HEADER_LEN || &raw[0..4] != HEADER_MAGIC {
        log(&format!(
            "[library] {} is not an ERLX library ({} bytes)",
            path.display(),
            raw.len()
        ));
        return None;
    }
    let version = read_u32(&raw, 4)?;
    if version != VERSION {
        log(&format!("[library] unsupported version {version}"));
        return None;
    }
    let station = read_u32(&raw, 8)?;
    let song_count = read_u32(&raw, 0x0C)? as usize;
    let data_len = read_u32(&raw, 0x10)? as usize;
    let row_count = read_u32(&raw, 0x14)? as usize;
    let template_key = read_u32(&raw, 0x18)?;
    let names_len = read_u32(&raw, 0x1C)? as usize;
    let rows_off = read_u32(&raw, 0x20)? as usize;
    let data_off = read_u32(&raw, 0x24)? as usize;
    let names_off = read_u32(&raw, 0x28)? as usize;
    let stock_data_size = read_u32(&raw, 0x2C)? as usize;
    let stock_rows = read_u32(&raw, 0x30)? as usize;
    let namespace_len = read_u32(&raw, 0x34)? as usize;

    if song_count == 0 || song_count > 4096 {
        log(&format!("[library] bad song count {song_count}"));
        return None;
    }
    let table_len = song_count * 40;
    if HEADER_LEN + table_len > raw.len()
        || names_off < HEADER_LEN + table_len
        || names_off.checked_add(names_len)? > raw.len()
        || rows_off < names_off + names_len
        || rows_off.checked_add(row_count * 10)? > raw.len()
        || data_off < rows_off + row_count * 10
        || data_off.checked_add(data_len)? > raw.len()
        || namespace_len > names_len
    {
        log("[library] section bounds are inconsistent");
        return None;
    }

    let namespace = if namespace_len > 0 {
        String::from_utf8_lossy(&raw[names_off..names_off + namespace_len]).into_owned()
    } else {
        "Core.RadioStation.flash_fm".to_string()
    };

    let mut songs = Vec::with_capacity(song_count);
    for i in 0..song_count {
        let at = HEADER_LEN + i * 40;
        let handle = read_u32(&raw, at)?;
        let duration_ms = read_u32(&raw, at + 4)?;
        let name_off = read_u32(&raw, at + 8)? as usize;
        let name_len = read_u32(&raw, at + 12)? as usize;
        let title_off = read_u32(&raw, at + 16)? as usize;
        let title_len = read_u32(&raw, at + 20)? as usize;
        let artist_off = read_u32(&raw, at + 24)? as usize;
        let artist_len = read_u32(&raw, at + 28)? as usize;
        let bpm_milli = read_u32(&raw, at + 32)?;
        let read_text = |off: usize, len: usize| -> Option<String> {
            if off + len > names_len {
                return None;
            }
            let start = names_off + off;
            Some(String::from_utf8_lossy(&raw[start..start + len]).into_owned())
        };
        let name = match read_text(name_off, name_len) {
            Some(name) => name,
            None => {
                log(&format!("[library] song {i} name is out of bounds"));
                return None;
            }
        };
        let title = read_text(title_off, title_len).unwrap_or_else(|| name.clone());
        let artists = read_text(artist_off, artist_len).unwrap_or_default();
        songs.push(Song {
            handle,
            duration_ms,
            name,
            title,
            artists,
            bpm_milli,
            name_id: 0,
        });
    }

    let library = Library {
        station,
        namespace,
        stock_data_size,
        stock_rows,
        template_key,
        rows: raw[rows_off..rows_off + row_count * 10].to_vec(),
        data: raw[data_off..data_off + data_len].to_vec(),
        songs,
    };
    log(&format!(
        "[library] loaded {} songs ({}) from {}: station=0x{:08x} \
         namespace={} stock_data=0x{:x} stock_rows={} data={} rows={} template=0x{:08x}",
        library.songs.len(),
        library
            .songs
            .iter()
            .take(3)
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(","),
        path.display(),
        library.station,
        library.namespace,
        library.stock_data_size,
        library.stock_rows,
        library.data.len(),
        library.rows.len() / 10,
        library.template_key,
    ));
    Some(library)
}

fn library_paths(cfg: &crate::Config) -> Vec<PathBuf> {
    if !cfg.library_dir.is_empty() {
        let dir = resolve_path(&cfg.library_dir);
        let mut direct = Vec::new();
        let mut nested = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            entries.sort();
            for path in entries {
                if path.is_file() && path.extension().is_some_and(|e| e == "bin") {
                    direct.push(path);
                } else if path.is_dir() {
                    if let Ok(children) = std::fs::read_dir(&path) {
                        let mut children: Vec<_> = children.flatten().map(|e| e.path()).collect();
                        children.sort();
                        for child in children {
                            if child.is_file() && child.extension().is_some_and(|e| e == "bin") {
                                nested.push(child);
                            }
                        }
                    }
                }
            }
        }
        // The per-station layout is authoritative. A legacy root library.bin
        // is only used when no station subfolder has one, so copying a new
        // bundle over an old one cannot load both and corrupt the row bases.
        if !nested.is_empty() {
            return nested;
        }
        if !direct.is_empty() {
            return direct;
        }
        log(&format!(
            "[library] no *.bin files in {}; falling back to library_path",
            dir.display()
        ));
    }
    if !cfg.library_path.is_empty() {
        return vec![resolve_path(&cfg.library_path)];
    }
    Vec::new()
}

fn load(cfg: &crate::Config) -> Option<Vec<Library>> {
    let paths = library_paths(cfg);
    if paths.is_empty() {
        log("[library] no library path or directory configured");
        return None;
    }
    let mut libraries = Vec::new();
    for path in paths {
        if let Some(library) = load_one(&path) {
            libraries.push(library);
        }
    }
    if libraries.is_empty() {
        log("[library] no usable library files");
        return None;
    }

    let mut name_base = 0usize;
    let mut names: Vec<CString> = Vec::new();
    for library in &mut libraries {
        for song in &mut library.songs {
            song.name_id = CUSTOM_NAME_BASE + name_base as u32;
            let path = format!("{}\\{}", library.namespace, song.name).replace('\0', "_");
            let path = CString::new(path).expect("sanitized name has no NUL");
            names.push(path);
            name_base += 1;
        }
    }
    let _ = CUSTOM_NAMES.set(names);

    log(&format!(
        "[library] {} station libraries, {} songs total",
        libraries.len(),
        libraries.iter().map(|l| l.songs.len()).sum::<usize>()
    ));
    let marker_slots: HashSet<u32> = libraries
        .iter()
        .flat_map(|library| library.songs.iter())
        .map(|song| joaat_exact(&format!("{}_SLOT", song.name)))
        .collect();
    log(&format!(
        "[library] marker slots {}/{} unique",
        marker_slots.len(),
        libraries.iter().map(|l| l.songs.len()).sum::<usize>()
    ));
    for library in &libraries {
        for song in library.songs.iter().take(20) {
            log(&format!(
                "[meta] {} -> title=\"{}\" artists=\"{}\" bpm={} dur={:.2}s",
                song.name,
                song.title,
                song.artists,
                if song.bpm_milli > 0 {
                    format!("{:.3}", song.bpm_milli as f64 / 1000.0)
                } else {
                    "?".to_string()
                },
                song.duration_ms as f64 / 1000.0,
            ));
        }
        if library.songs.len() > 20 {
            log(&format!(
                "[meta] ... {} more songs carry the same fields",
                library.songs.len() - 20
            ));
        }
    }
    Some(libraries)
}

/// True when this station has at least one custom song.
pub(crate) fn station_has_songs(station: u32) -> bool {
    LIBRARIES
        .get()
        .and_then(|libraries| libraries.as_ref())
        .is_some_and(|libraries| libraries.iter().any(|library| library.station == station))
}

/// The live program's `track+8` carries the slot key (`joaat("<name>_SLOT")`).
/// Return the custom song's BPM and duration so the marker parser detour can
/// build a native-shaped beat timeline for it.
pub(crate) fn marker_grid(slot: u32) -> Option<(String, u32, u32)> {
    let libraries = LIBRARIES.get()?.as_ref()?;
    for library in libraries {
        if let Some(song) = library
            .songs
            .iter()
            .find(|song| joaat_exact(&format!("{}_SLOT", song.name)) == slot)
        {
            return Some((song.name.clone(), song.bpm_milli, song.duration_ms));
        }
    }
    None
}

/// Map a live track's slot key back to the synthetic stream-name id. The
/// block scheduler receives only the stream id, so this lets the last-block
/// correction tell whether the active program is this custom track or a
/// preload of the next one.
pub(crate) fn custom_name_id_for_slot(slot: u32) -> Option<u32> {
    let libraries = LIBRARIES.get()?.as_ref()?;
    for library in libraries {
        if let Some(song) = library
            .songs
            .iter()
            .find(|song| joaat_exact(&format!("{}_SLOT", song.name)) == slot)
        {
            return Some(song.name_id);
        }
    }
    None
}

/// Loose AWC path for one custom leaf. Uses `library_awc_dir` (or the legacy
/// `serve_playlist_dir`) and checks both the flat folder and one station
/// subfolder. Used by the bank overlay to copy the AWC's own `0xBD` marker
/// bytes into the compiled child.
/// Leaf -> loose AWC path. Built once so reconcile/register/startup do not
/// rescan the mods folder for every song on every pass.
static AWC_FILES: OnceLock<HashMap<String, String>> = OnceLock::new();

fn awc_files() -> &'static HashMap<String, String> {
    AWC_FILES.get_or_init(|| {
        let mut map = HashMap::new();
        let Some(cfg) = CONFIG.get() else {
            return map;
        };
        let dir = if !cfg.library_awc_dir.is_empty() {
            resolve_path(&cfg.library_awc_dir)
        } else if !cfg.serve_playlist_dir.is_empty() {
            resolve_path(&cfg.serve_playlist_dir)
        } else {
            return map;
        };
        let mut add_file = |path: &Path, flat: bool| {
            if !path.is_file()
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("awc"))
            {
                return;
            }
            let Some(stem) = path.file_stem() else { return };
            let key = stem.to_string_lossy().to_ascii_lowercase();
            // Flat files take precedence over nested station folders.
            if flat {
                map.insert(key, path.to_string_lossy().into_owned());
            } else {
                map.entry(key)
                    .or_insert_with(|| path.to_string_lossy().into_owned());
            }
        };
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
            entries.sort();
            for entry in &entries {
                if entry.is_file() {
                    add_file(entry, false);
                }
            }
            for entry in &entries {
                if entry.is_dir() {
                    if let Ok(children) = std::fs::read_dir(entry) {
                        let mut children: Vec<_> =
                            children.flatten().map(|child| child.path()).collect();
                        children.sort();
                        for child in &children {
                            add_file(child, false);
                        }
                    }
                }
            }
        }
        // Re-insert the flat files so they win over nested ones regardless of
        // hash-map insertion order.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
            entries.sort();
            for entry in &entries {
                if entry.is_file() {
                    add_file(entry, true);
                }
            }
        }
        map
    })
}

pub(crate) fn awc_path(name: &str) -> Option<String> {
    let key = name.to_ascii_lowercase();
    awc_files().get(&key).cloned()
}

/// Compact display identity for one loaded song, used when the AWC path or the
/// scheduler names a custom bank so the log proves what the game is actually
/// playing rather than only the internal leaf.
pub(crate) fn describe(name: &str) -> Option<String> {
    let libraries = LIBRARIES.get()?.as_ref()?;
    for library in libraries {
        if let Some(song) = library
            .songs
            .iter()
            .find(|song| song.name.eq_ignore_ascii_case(name))
        {
            let bpm = if song.bpm_milli > 0 {
                format!("{:.3}", song.bpm_milli as f64 / 1000.0)
            } else {
                "?".to_string()
            };
            return Some(format!(
                "title=\"{}\" artists=\"{}\" bpm={} dur={:.2}s",
                song.title,
                song.artists,
                bpm,
                song.duration_ms as f64 / 1000.0
            ));
        }
    }
    None
}

/// One custom song as the UI text hooks see it. `slot` is the live kind-15
/// hash the active program carries; `text_id` is the synthetic id the game's
/// own `%dS`/`%dA` label formatter turns into the two dictionary hashes.
pub(crate) struct UiSong {
    pub slot: u32,
    pub text_id: u32,
    pub title_label: u32,
    pub artist_label: u32,
    pub title: String,
    pub artist: String,
}

/// Synthetic text-id base. Stock ids are far below this; the game formats
/// `<id>S` and `<id>A`, so these labels are collision-free in practice.
const UI_TEXT_ID_BASE: u32 = 9_900_000;

/// Snapshot of the loaded library for the UI text pool. Called once after the
/// library is parsed; the strings are stable for the process lifetime.
pub(crate) fn ui_songs() -> Vec<UiSong> {
    let Some(libraries) = LIBRARIES.get().and_then(|libraries| libraries.as_ref()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut index = 0usize;
    for library in libraries {
        for song in &library.songs {
            let text_id = UI_TEXT_ID_BASE + index as u32;
            index += 1;
            out.push(UiSong {
                // The builder and the game format these keys with uppercase
                // suffixes (`_SLOT`, `S`, `A`). joaat() lowercases for native
                // names, so use the exact variant here.
                slot: joaat_exact(&format!("{}_SLOT", song.name)),
                text_id,
                title_label: joaat_exact(&format!("{text_id}S")),
                artist_label: joaat_exact(&format!("{text_id}A")),
                title: song.title.clone(),
                artist: song.artists.clone(),
            });
        }
    }
    out
}

/// Game allocator `0x144F97130(size) -> pointer`; the table builder uses the
/// same call for its arrays.
pub(crate) fn alloc_game(size: usize) -> Option<usize> {
    let base = crate::base();
    if base < 0x1_0000 || size == 0 {
        return None;
    }
    type AllocFn = unsafe extern "C" fn(usize) -> usize;
    let alloc: AllocFn = unsafe { std::mem::transmute(base + RVA_GAME_ALLOC) };
    let ptr = unsafe { alloc(size) };
    (ptr >= 0x1_0000).then_some(ptr)
}

fn find_category() -> Option<usize> {
    let base = crate::base();
    if base < 0x1_0000 {
        return None;
    }
    type GetManagerFn = unsafe extern "C" fn(u32) -> usize;
    let get: GetManagerFn = unsafe { std::mem::transmute(base + RVA_GET_MANAGER) };
    let mgr = unsafe { get(2) };
    if mgr < 0x1_0000 {
        return None;
    }
    let cats = mem::u64(mgr + 0x58)? as usize;
    let cat_count = mem::u16(mgr + 0x60)? as usize;
    if cats < 0x1_0000 || cat_count == 0 || cat_count > 64 {
        return None;
    }
    Some(cats)
}

fn template_row(table: &[u8], key: u32) -> Option<[u8; 10]> {
    let mut fallback = None;
    for row in table.chunks_exact(10) {
        let row_key = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
        let tag = u16::from_le_bytes([row[8], row[9]]);
        if row_key == key && tag == 1 {
            return Some(row.try_into().unwrap());
        }
        if row_key == key && fallback.is_none() {
            fallback = Some(row.try_into().unwrap());
        }
    }
    fallback
}

/// First resolved provider row. Used only when the measured template key is
/// not linked by this build; the provider layout still resolves, so playback
/// works with that provider's duration.
fn fallback_provider(table: &[u8]) -> Option<[u8; 10]> {
    for row in table.chunks_exact(10) {
        let tag = u16::from_le_bytes([row[8], row[9]]);
        let data_ref = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
        if tag == 1 && data_ref != u32::MAX {
            return Some(row.try_into().unwrap());
        }
    }
    None
}

/// FNV-1a over the raw row table. Two equal consecutive reads mean the
/// resolver is no longer writing while we look.
fn table_signature(bytes: &[u8]) -> usize {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash as usize
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    Retry,
    Fatal,
}

/// `category+0xC0`: number of names in the category's string pool.
const CAT_NAME_COUNT: usize = 0xC0;
/// `category+0xC8`: `u32[count]` string offsets.
const CAT_NAME_OFFSETS: usize = 0xC8;
/// `category+0xD0`: string-pool base; a name is `pool + offsets[id]`.
const CAT_NAME_POOL: usize = 0xD0;

/// Family-166 records are 25-byte provider + 21-byte wave, laid out in that
/// order per song at the end of the data region.
const F166_RECORD_LEN: usize = 25 + 21;

fn joaat(name: &str) -> u32 {
    let mut hash = 0u32;
    for byte in name.bytes() {
        let c = byte.to_ascii_lowercase();
        hash = hash.wrapping_add(c as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

/// Exact Jenkins hash. `joaat` lowercases for the game's native names; config
/// keys and text labels are hashed as written (e.g. `name_SLOT`, `123S`).
fn joaat_exact(name: &str) -> u32 {
    let mut hash = 0u32;
    for byte in name.bytes() {
        hash = hash.wrapping_add(byte as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash
}

fn f166_live_layout(base: F166Base) -> Option<F166Layout> {
    let (cats, count) = manager_cats(1)?;
    if base.cat_index >= count {
        return None;
    }
    let cat = cats + base.cat_index * CAT_STRIDE;
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return None;
    }
    let size_q = mem::u64(cat + CAT_DATA_SIZE)?;
    Some(F166Layout {
        data_size: (size_q & 0xffff_ffff) as usize,
        rows: mem::u32(cat + CAT_COUNT)? as usize,
        alt_count: (size_q >> 32) as usize,
    })
}

fn f166_base() -> Option<F166Base> {
    F166_BASE
        .get()
        .and_then(|base| base.lock().ok().and_then(|base| *base))
}

/// Capture the stock family-166 layout once, before the first append. Later
/// retries and reconciles compare against this baseline.
fn remember_f166_base(cat_index: usize, layout: F166Layout) -> F166Base {
    let lock = F166_BASE.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(base) = *guard {
        base
    } else {
        let base = F166Base { cat_index, layout };
        *guard = Some(base);
        base
    }
}

/// Which library stage the live family-166 category currently represents, or
/// None when its layout no longer matches our append sequence.
fn f166_stage(base: F166Base, libraries: &[Library]) -> Option<usize> {
    let live = f166_live_layout(base)?;
    let mut layout = base.layout;
    if live == layout {
        return Some(0);
    }
    for (index, library) in libraries.iter().enumerate() {
        let songs = library.songs.len();
        layout.data_size = layout
            .data_size
            .checked_add(songs.checked_mul(F166_RECORD_LEN)?)?;
        layout.rows = layout.rows.checked_add(songs)?;
        layout.alt_count = layout.alt_count.checked_add(songs.checked_mul(2)?)?;
        if live == layout {
            return Some(index + 1);
        }
    }
    None
}

fn songs_before(libraries: &[Library], index: usize) -> Option<usize> {
    libraries
        .get(..index)?
        .iter()
        .try_fold(0usize, |total, library| {
            total.checked_add(library.songs.len())
        })
}

/// Deterministic family-166 provider offsets for one library, relative to the
/// category data base. The same offsets are produced whether the records were
/// just appended or were already present from an earlier install generation.
fn expected_f166_providers(
    base: F166Base,
    libraries: &[Library],
    index: usize,
) -> Option<Vec<u32>> {
    let prior_songs = songs_before(libraries, index)?;
    let songs = libraries.get(index)?.songs.len();
    let start = base
        .layout
        .data_size
        .checked_add(prior_songs.checked_mul(F166_RECORD_LEN)?)?;
    let end = start.checked_add(songs.checked_mul(F166_RECORD_LEN)?)?;
    if end > 0x00ff_ffff {
        return None;
    }
    (0..songs)
        .map(|i| u32::try_from(start + i * F166_RECORD_LEN).ok())
        .collect()
}

fn store_f166_plan(index: usize, plan: Vec<u32>, libraries_len: usize) {
    let plans = F166_PROVIDERS.get_or_init(|| Mutex::new(vec![None; libraries_len]));
    if let Ok(mut plans) = plans.lock() {
        if plans.len() < libraries_len {
            plans.resize(libraries_len, None);
        }
        if let Some(slot) = plans.get_mut(index) {
            *slot = Some(plan);
        }
    }
}

fn clear_f166_cache() {
    if let Some(plans) = F166_PROVIDERS.get() {
        if let Ok(mut plans) = plans.lock() {
            for slot in plans.iter_mut() {
                *slot = None;
            }
        }
    }
}

fn publish_custom_range(
    data_base: usize,
    data_size: usize,
    base_data_size: usize,
    base_rows: usize,
) {
    CUSTOM_DATA_START.store(data_base + base_data_size, Ordering::Release);
    CUSTOM_DATA_END.store(data_base + data_size, Ordering::Release);
    CUSTOM_ROW_BASE.store(base_rows, Ordering::Release);
}

fn clear_custom_range() {
    CUSTOM_DATA_START.store(0, Ordering::Release);
    CUSTOM_DATA_END.store(0, Ordering::Release);
    CUSTOM_ROW_BASE.store(0, Ordering::Release);
}

/// Append a custom provider/wave pair per song to manager 1 category 0. The
/// loader has already converted the wave ordinals to normal-row handles, so we
/// write those directly and do not need the serialized locations table.
fn install_f166_batch(
    libraries: &[Library],
    template_ref: u32,
    dry: bool,
) -> Result<Vec<Vec<u32>>, Outcome> {
    let Some((kind, index, data_base, address)) = find_ref_base(template_ref) else {
        log("[library] family-166 provider ref no longer resolves");
        return Err(Outcome::Retry);
    };
    if kind != 1 {
        log(&format!(
            "[library] family-166 provider ref resolved in manager {kind}, expected 1"
        ));
        return Err(Outcome::Fatal);
    }
    let Some((cats, _)) = manager_cats(kind) else {
        return Err(Outcome::Retry);
    };
    let cat = cats + index * CAT_STRIDE;
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return Err(Outcome::Retry);
    }
    let (
        Some(data),
        Some(size_q),
        Some(table),
        Some(count),
        Some(capacity),
        Some(alt_count),
        Some(alt_table),
    ) = (
        mem::u64(cat + CAT_DATA_BASE),
        mem::u64(cat + CAT_DATA_SIZE),
        mem::u64(cat + CAT_TABLE),
        mem::u32(cat + CAT_COUNT),
        mem::u32(cat + CAT_CAPACITY),
        mem::u32(cat + CAT_DATA_SIZE + 4),
        mem::u64(cat + CAT_ALT_TABLE),
    )
    else {
        return Err(Outcome::Retry);
    };
    let data = data as usize;
    let table = table as usize;
    let alt_table = alt_table as usize;
    let data_size = (size_q & 0xffff_ffff) as usize;
    let count = count as usize;
    let capacity = capacity as usize;
    let alt_count = alt_count as usize;
    if data != data_base || data < 0x1_0000 || table < 0x1_0000 || alt_table < 0x1_0000 {
        return Err(Outcome::Retry);
    }
    // Family-166 rows are not the family-86 row count; the category is
    // identified by the resolved template provider, not by a shared count.

    let Some(name_count) = mem::u32(cat + CAT_NAME_COUNT) else {
        return Err(Outcome::Retry);
    };
    let name_count = name_count as usize;
    if name_count == 0 {
        log("[library] family-166 name pool is empty");
        return Err(Outcome::Retry);
    }

    // Template provider and its wave.
    let mut provider = [0u8; 25];
    let mut wave = [0u8; 21];
    if !mem::bytes(address, &mut provider) {
        return Err(Outcome::Retry);
    }
    if provider[..5] != [0x08, 0x0b, 0x00, 0x01, 0x02] {
        log("[library] family-166 template provider changed shape");
        return Err(Outcome::Fatal);
    }
    let wave_handle = u32::from_le_bytes([provider[21], provider[22], provider[23], provider[24]]);
    let wave_row = (wave_handle & 0x7ffff) as usize;
    if wave_handle >> 20 != 1 || wave_row >= count {
        log(&format!(
            "[library] family-166 template wave handle 0x{wave_handle:08x} is not a normal row"
        ));
        return Err(Outcome::Fatal);
    }
    let mut wave_entry = [0u8; 10];
    if !mem::bytes(table + wave_row * 10, &mut wave_entry) {
        return Err(Outcome::Retry);
    }
    let wave_ref = u32::from_le_bytes([wave_entry[4], wave_entry[5], wave_entry[6], wave_entry[7]]);
    if wave_ref == u32::MAX || !mem::bytes(data + wave_ref as usize, &mut wave) {
        log("[library] family-166 template wave record is not readable");
        return Err(Outcome::Fatal);
    }
    if wave[..2] != [0x0c, 0x00] {
        log("[library] family-166 template wave changed shape");
        return Err(Outcome::Fatal);
    }

    // Synthetic name ids: the stream name lookup hook serves these paths, so
    // the stock name pool is never touched. This scales past the 4990 stock
    // names and cannot break a stock sound.
    let songs: usize = libraries.iter().map(|lib| lib.songs.len()).sum();
    if songs == 0 {
        log("[library] family-166 batch has no songs");
        return Err(Outcome::Fatal);
    }
    let mut all_provider_keys = Vec::with_capacity(libraries.len());
    for lib in libraries {
        let keys: Vec<u32> = lib
            .rows
            .chunks_exact(10)
            .filter(|row| u16::from_le_bytes([row[8], row[9]]) == 1)
            .map(|row| u32::from_le_bytes([row[0], row[1], row[2], row[3]]))
            .collect();
        if keys.len() != lib.songs.len() {
            log(&format!(
                "[library] family-166 found {} provider marker rows for {} songs",
                keys.len(),
                lib.songs.len()
            ));
            return Err(Outcome::Fatal);
        }
        all_provider_keys.push(keys);
    }
    let first_song = libraries
        .iter()
        .flat_map(|lib| {
            lib.songs
                .iter()
                .map(move |song| (lib.namespace.as_str(), song))
        })
        .next();
    let first_path = first_song
        .map(|(namespace, song)| format!("{}\\{}", namespace, song.name))
        .unwrap_or_default();

    let new_data_size = data_size + songs * F166_RECORD_LEN;
    let new_count = count + songs;
    let new_alt_count = songs
        .checked_mul(2)
        .and_then(|pairs| alt_count.checked_add(pairs))
        .ok_or(Outcome::Fatal)?;
    if new_data_size > 0x00ff_ffff {
        log(&format!(
            "[library] family-166 data size 0x{new_data_size:x} exceeds the 24-bit ref limit"
        ));
        return Err(Outcome::Fatal);
    }
    if new_count > 0x7ffff {
        log(&format!(
            "[library] family-166 row count {new_count} exceeds the 19-bit handle limit"
        ));
        return Err(Outcome::Fatal);
    }

    if dry {
        log(&format!(
            "[library] family-166 dry run: cat=0x{cat:x} data=0x{data:x} size=0x{data_size:x} \
             rows={count} cap={capacity} alt={alt_count}@0x{alt_table:x} names={name_count}"
        ));
        log(&format!(
            "[library] family-166 dry run: would append {} records, {} rows, {} alt pairs \
             (sorted index + rebuilt directory); first name id 0x{:08x} path {:?}",
            songs,
            songs,
            songs * 2,
            first_song.map_or(0, |(_, song)| song.name_id),
            first_path
        ));
        return Ok(vec![Vec::new(); libraries.len()]);
    }
    let _ = remember_f166_base(
        index,
        F166Layout {
            data_size,
            rows: count,
            alt_count,
        },
    );
    let mut new_data = vec![0u8; new_data_size];
    let mut new_table = vec![0u8; new_count * 10];
    let mut stock_alt = vec![0u8; alt_count * 8];
    if !mem::bytes(data, &mut new_data[..data_size])
        || !mem::bytes(table, &mut new_table[..count * 10])
        || !mem::bytes(alt_table, &mut stock_alt)
    {
        log("[library] could not read the family-166 stock tables");
        return Err(Outcome::Retry);
    }
    let mut alt_pairs: Vec<(u32, u32)> = stock_alt
        .chunks_exact(8)
        .map(|entry| {
            (
                u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]),
                u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]),
            )
        })
        .collect();

    let mut all_providers = Vec::with_capacity(libraries.len());
    let mut global_song = 0usize;
    for (lib_index, lib) in libraries.iter().enumerate() {
        let provider_keys = &all_provider_keys[lib_index];
        let mut providers = Vec::with_capacity(lib.songs.len());
        for (i, song) in lib.songs.iter().enumerate() {
            let provider_offset = data_size + global_song * F166_RECORD_LEN;
            let wave_offset = provider_offset + 25;
            let new_wave_row = count + global_song;
            let name_id = song.name_id;
            let wave_key = joaat_exact(&song.name);

            let mut new_provider = provider;
            new_provider[15..19].copy_from_slice(&song.duration_ms.to_le_bytes());
            new_provider[21..25]
                .copy_from_slice(&(0x0010_0000u32 | new_wave_row as u32).to_le_bytes());
            new_data[provider_offset..provider_offset + 25].copy_from_slice(&new_provider);

            let mut new_wave = wave;
            new_wave[2..6].copy_from_slice(&(name_id as u32).to_le_bytes());
            new_wave[6..10].copy_from_slice(&wave_key.to_le_bytes());
            new_data[wave_offset..wave_offset + 21].copy_from_slice(&new_wave);

            let row_at = new_wave_row * 10;
            new_table[row_at..row_at + 4].copy_from_slice(&wave_key.to_le_bytes());
            new_table[row_at + 4..row_at + 8].copy_from_slice(&(wave_offset as u32).to_le_bytes());
            new_table[row_at + 8..row_at + 10].copy_from_slice(&1u16.to_le_bytes());

            alt_pairs.push((provider_keys[i], provider_offset as u32));
            alt_pairs.push((wave_key, wave_offset as u32));
            providers.push(provider_offset as u32);
            global_song += 1;
        }
        all_providers.push(providers);
    }

    // The key index is grouped by key low byte, then sorted by full key inside
    // each bucket, and the 256-entry directory points at those bucket slices.
    // The legacy installer appended pairs unsorted behind the directory, so
    // key lookup could not find custom providers/waves through this path.
    alt_pairs.sort_unstable_by_key(|&(key, _)| (key & 0xff, key >> 8));
    if alt_pairs.len() != new_alt_count {
        log(&format!(
            "[library] family-166 alt pair count {} != expected {new_alt_count}",
            alt_pairs.len()
        ));
        return Err(Outcome::Fatal);
    }
    let mut new_alt = Vec::with_capacity(new_alt_count * 8);
    for &(key, offset) in &alt_pairs {
        new_alt.extend_from_slice(&key.to_le_bytes());
        new_alt.extend_from_slice(&offset.to_le_bytes());
    }
    let mut counts = [0u32; ALT_BUCKETS];
    for &(key, _) in &alt_pairs {
        counts[(key & 0xff) as usize] = counts[(key & 0xff) as usize].saturating_add(1);
    }
    let mut new_dir = Vec::with_capacity(ALT_BUCKETS * 8);
    let mut base = 0u32;
    for &count in &counts {
        new_dir.extend_from_slice(&base.to_le_bytes());
        new_dir.extend_from_slice(&count.to_le_bytes());
        base = base.saturating_add(count);
    }
    if base as usize != new_alt_count {
        log("[library] family-166 alternate directory count mismatch");
        return Err(Outcome::Fatal);
    }

    let (Some(new_data_ptr), Some(new_table_ptr), Some(new_alt_ptr), Some(new_dir_ptr)) = (
        alloc_game(new_data_size),
        alloc_game(new_table.len()),
        alloc_game(new_alt.len()),
        alloc_game(new_dir.len()),
    ) else {
        log("[library] family-166 game allocator returned null");
        return Err(Outcome::Fatal);
    };
    unsafe {
        std::ptr::copy_nonoverlapping(new_data.as_ptr(), new_data_ptr as *mut u8, new_data.len());
        std::ptr::copy_nonoverlapping(
            new_table.as_ptr(),
            new_table_ptr as *mut u8,
            new_table.len(),
        );
        std::ptr::copy_nonoverlapping(new_alt.as_ptr(), new_alt_ptr as *mut u8, new_alt.len());
        std::ptr::copy_nonoverlapping(new_dir.as_ptr(), new_dir_ptr as *mut u8, new_dir.len());
    }

    let size_word = (new_alt_count as u64) << 32 | new_data_size as u64;
    if !mem::write_u64(cat + CAT_DATA_BASE, new_data_ptr as u64)
        || !mem::write_u64(cat + CAT_TABLE, new_table_ptr as u64)
        || !mem::write_u64(cat + CAT_ALT_TABLE, new_alt_ptr as u64)
        || !mem::write_u64(cat + CAT_ALT_DIRECTORY, new_dir_ptr as u64)
        || !mem::write_u64(cat + CAT_DATA_SIZE, size_word)
        || !mem::write_u32(cat + CAT_CAPACITY, new_count as u32)
        || !mem::write_u32(cat + CAT_COUNT, new_count as u32)
    {
        log("[library] family-166 category fields are not writable");
        return Err(Outcome::Fatal);
    }
    log(&format!(
        "[library] family-166 installed: data=0x{new_data_ptr:x} (0x{new_data_size:x}) \
         table=0x{new_table_ptr:x} rows={new_count} alt=0x{new_alt_ptr:x} ({new_alt_count}, \
         sorted + directory=0x{new_dir_ptr:x}) names={name_count} libraries={} songs={songs} \
         first_id=0x{:08x} first_path={:?}",
        libraries.len(),
        first_song.map_or(0, |(_, song)| song.name_id),
        first_path
    ));
    Ok(all_providers)
}

fn install_all(libraries: &[Library], dry: bool) -> Outcome {
    let Some(first) = libraries.first() else {
        return Outcome::Fatal;
    };
    let Some(cat) = find_category() else {
        return Outcome::Retry;
    };
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return Outcome::Retry;
    }
    let (Some(data_base), Some(size_q), Some(table), Some(count)) = (
        mem::u64(cat + CAT_DATA_BASE),
        mem::u64(cat + CAT_DATA_SIZE),
        mem::u64(cat + CAT_TABLE),
        mem::u32(cat + CAT_COUNT),
    ) else {
        return Outcome::Retry;
    };
    let data_base = data_base as usize;
    let table = table as usize;
    let data_size = (size_q & 0xffff_ffff) as usize;
    let count = count as usize;
    if data_base < 0x1_0000 || table < 0x1_0000 {
        return Outcome::Retry;
    }
    remember_family86_stock(data_base, data_size);
    remember_family86_live(data_base, data_size);

    // Compute the canonical final layout and verify that every library was
    // built for the cumulative stage immediately before it.
    let base_data_size = first.stock_data_size;
    let base_rows = first.stock_rows;
    let mut new_data_size = base_data_size;
    let mut new_count = base_rows;
    for (index, lib) in libraries.iter().enumerate() {
        if lib.stock_data_size != new_data_size || lib.stock_rows != new_count {
            log(&format!(
                "[library] library {index} layout does not follow the previous stage: \
                 stock_data=0x{:x} (want 0x{new_data_size:x}) stock_rows={} (want {new_count})",
                lib.stock_data_size, lib.stock_rows
            ));
            return Outcome::Fatal;
        }
        let Some(next_data) = new_data_size.checked_add(lib.data.len()) else {
            return Outcome::Fatal;
        };
        let Some(next_rows) = new_count.checked_add(lib.rows.len() / 10) else {
            return Outcome::Fatal;
        };
        new_data_size = next_data;
        new_count = next_rows;
    }
    if new_data_size > 0x00ff_ffff {
        log(&format!(
            "[library] new data size 0x{new_data_size:x} exceeds the 24-bit ref limit"
        ));
        return Outcome::Fatal;
    }
    if new_count > 0x7ffff {
        log(&format!(
            "[library] new row count {new_count} exceeds the 19-bit handle limit"
        ));
        return Outcome::Fatal;
    }

    // Retry after a completed write: the canonical category is already in
    // place. Refresh the cached row snapshot rather than allocating another clone.
    if data_size == new_data_size && count == new_count {
        let mut table_bytes = vec![0u8; count * 10];
        if !mem::bytes(table, &mut table_bytes) {
            return Outcome::Retry;
        }
        if !family86_tail_matches(libraries, libraries.len(), data_base, base_data_size) {
            log("[library] canonical layout matches but the custom data tail is invalid");
            return Outcome::Fatal;
        }
        F86_TABLE_PTR.store(table, Ordering::Release);
        *F86_TABLE_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(table_bytes);
        remember_family86_live(data_base, data_size);
        return Outcome::Done;
    }
    if data_size != base_data_size || count != base_rows {
        log(&format!(
            "[library] category 0 does not match the stock starting point: \
             data=0x{data_size:x} (want 0x{base_data_size:x}) rows={count} (want {base_rows})"
        ));
        return Outcome::Fatal;
    }
    if libraries
        .iter()
        .any(|lib| lib.data.len() > 0x0fff_ffff || lib.rows.len() / 10 > 0x40000)
    {
        log("[library] library tail is larger than the 24-bit/19-bit limits");
        return Outcome::Fatal;
    }

    for (index, lib) in libraries.iter().enumerate() {
        let bit = 1usize << index.min(63);
        if PLANNED.fetch_or(bit, Ordering::AcqRel) & bit == 0 {
            log(&format!(
                "[library] {}: library {}/{} station=0x{:08x} namespace={} \
                 data 0x{data_base:x}+0x{data_size:x} -> +0x{new_data_size:x} (+{}); \
                 rows {count} -> {new_count} (+{}); template=0x{:08x}",
                if dry { "dry run" } else { "install" },
                index + 1,
                libraries.len(),
                lib.station,
                lib.namespace,
                lib.data.len(),
                lib.rows.len() / 10,
                lib.template_key,
            ));
        }
    }

    // Stock data and table first: a template provider row comes from the live
    // table, not from the serialized resource.
    let mut stock_table = vec![0u8; count * 10];
    if !mem::bytes(table, &mut stock_table) {
        log("[library] could not read the stock row table");
        return Outcome::Retry;
    }
    let named_template = template_row(&stock_table, first.template_key);
    let named_ref = named_template
        .map(|row| u32::from_le_bytes([row[4], row[5], row[6], row[7]]))
        .unwrap_or(u32::MAX);
    let sig = table_signature(&stock_table);
    let changed = LAST_SIG.swap(sig, Ordering::AcqRel) != sig;
    let settled = if changed {
        STABLE.store(0, Ordering::Release);
        false
    } else {
        STABLE.fetch_add(1, Ordering::AcqRel) + 1 >= 2
    };
    if !settled {
        if RETRIES.fetch_add(1, Ordering::AcqRel) % 5 == 0 {
            log(&format!(
                "[library] row table settling (template=0x{named_ref:08x} settled={settled}); will retry"
            ));
        }
        return Outcome::Retry;
    }
    let template = match named_template {
        Some(row) if named_ref != u32::MAX => row,
        _ => match fallback_provider(&stock_table) {
            Some(row) => {
                let key = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
                log(&format!(
                    "[library] template key 0x{:08x} is not linked; using provider row 0x{key:08x}",
                    first.template_key
                ));
                row
            }
            None => {
                if RETRIES.fetch_add(1, Ordering::AcqRel) % 5 == 0 {
                    log("[library] no resolved provider row yet; will retry");
                }
                return Outcome::Retry;
            }
        },
    };
    let template_ref = u32::from_le_bytes([template[4], template[5], template[6], template[7]]);
    if DUMPED.swap(1, Ordering::AcqRel) == 0 {
        dump_managers();
    }
    if let Some((kind, index, data, address)) = find_ref_base(template_ref) {
        log(&format!(
            "[library] template ref 0x{template_ref:08x} resolves in manager {kind} \
             cat {index}: base=0x{data:x} record=0x{address:x} head={}",
            hex_at(address, 16)
        ));
        if DUMPED.swap(2, Ordering::AcqRel) < 2 {
            dump_category(kind, index, template_ref);
        }
    } else {
        log(&format!(
            "[library] template ref 0x{template_ref:08x} does not resolve in any manager base"
        ));
    }

    let total_libraries = libraries.len();
    let providers = if let Some(base) = f166_base() {
        match f166_stage(base, libraries) {
            Some(stage) if stage == total_libraries => {
                // These provider records survived a family-86 reset/reinstall.
                let mut all = Vec::with_capacity(total_libraries);
                for index in 0..total_libraries {
                    let Some(expected) = expected_f166_providers(base, libraries, index) else {
                        log("[library] family-166 provider offsets exceed the 24-bit ref limit");
                        return Outcome::Fatal;
                    };
                    all.push(expected);
                }
                all
            }
            Some(0) => match install_f166_batch(libraries, template_ref, dry) {
                Ok(plans) => plans,
                Err(outcome) => return outcome,
            },
            Some(stage) => {
                if RETRIES.fetch_add(1, Ordering::AcqRel) % 5 == 0 {
                    log(&format!(
                        "[library] family-166 category is in an unknown partial stage {stage}/{total_libraries}; will retry"
                    ));
                }
                return Outcome::Retry;
            }
            None => {
                if RETRIES.fetch_add(1, Ordering::AcqRel) % 5 == 0 {
                    log("[library] family-166 category layout changed; will retry");
                }
                return Outcome::Retry;
            }
        }
    } else {
        match install_f166_batch(libraries, template_ref, dry) {
            Ok(plans) => plans,
            Err(outcome) => return outcome,
        }
    };
    if !dry {
        if providers.len() != total_libraries {
            log(&format!(
                "[library] family-166 installed {} provider batches for {} libraries",
                providers.len(),
                total_libraries
            ));
            return Outcome::Fatal;
        }
        for (index, lib) in libraries.iter().enumerate() {
            if providers[index].len() != lib.songs.len() {
                log(&format!(
                    "[library] family-166 installed {} providers for {} songs in library {index}",
                    providers[index].len(),
                    lib.songs.len()
                ));
                return Outcome::Fatal;
            }
            store_f166_plan(index, providers[index].clone(), total_libraries);
        }
    }
    let unresolved_stock = stock_table
        .chunks_exact(10)
        .filter(|row| u32::from_le_bytes([row[4], row[5], row[6], row[7]]) == u32::MAX)
        .count();
    if dry {
        log(&format!(
            "[library] dry run: stock rows settled; template row b=0x{template_ref:08x} tag={}, \
             unresolved stock rows={unresolved_stock}/{count}",
            u16::from_le_bytes([template[8], template[9]]),
        ));
        return Outcome::Done;
    }

    let mut new_table = Vec::with_capacity(new_count * 10);
    new_table.extend_from_slice(&stock_table);
    for (lib_index, lib) in libraries.iter().enumerate() {
        let mut provider_index = 0usize;
        let lib_providers = &providers[lib_index];
        for row in lib.rows.chunks_exact(10) {
            let tag = u16::from_le_bytes([row[8], row[9]]);
            if tag == 1 {
                let offset = lib_providers.get(provider_index).copied().unwrap_or(0);
                provider_index += 1;
                let mut patched = [0u8; 10];
                patched[..4].copy_from_slice(&row[..4]);
                patched[4..8].copy_from_slice(&offset.to_le_bytes());
                patched[8..10].copy_from_slice(&1u16.to_le_bytes());
                new_table.extend_from_slice(&patched);
            } else {
                new_table.extend_from_slice(row);
            }
        }
    }

    let mut new_data = vec![0u8; new_data_size];
    if !mem::bytes(data_base, &mut new_data[..data_size]) {
        log("[library] could not read the stock data region");
        return Outcome::Retry;
    }
    let mut at = data_size;
    for lib in libraries {
        let end = at + lib.data.len();
        new_data[at..end].copy_from_slice(&lib.data);
        at = end;
    }

    let (Some(new_data_ptr), Some(new_table_ptr)) =
        (alloc_game(new_data_size), alloc_game(new_table.len()))
    else {
        log("[library] game allocator returned null");
        return Outcome::Fatal;
    };
    unsafe {
        std::ptr::copy_nonoverlapping(new_data.as_ptr(), new_data_ptr as *mut u8, new_data.len());
        std::ptr::copy_nonoverlapping(
            new_table.as_ptr(),
            new_table_ptr as *mut u8,
            new_table.len(),
        );
    }

    // Stock lookups remain valid at every intermediate step: the new copies
    // start with identical bytes and only grow. Publish the count last.
    let size_word = (size_q & 0xffff_ffff_0000_0000) | new_data_size as u64;
    if !mem::write_u64(cat + CAT_DATA_BASE, new_data_ptr as u64)
        || !mem::write_u64(cat + CAT_DATA_SIZE, size_word)
        || !mem::write_u64(cat + CAT_TABLE, new_table_ptr as u64)
        || !mem::write_u32(cat + CAT_CAPACITY, new_count as u32)
        || !mem::write_u32(cat + CAT_COUNT, new_count as u32)
    {
        log("[library] category fields are not writable");
        return Outcome::Fatal;
    }
    publish_custom_range(new_data_ptr, new_data_size, base_data_size, base_rows);
    remember_family86_live(new_data_ptr, new_data_size);
    log(&format!(
        "[library] installed: data=0x{new_data_ptr:x} (0x{new_data_size:x}) \
         table=0x{new_table_ptr:x} rows={new_count} libraries={total_libraries} \
         template b=0x{:08x} tag={} unresolved stock rows={unresolved_stock}/{count}",
        u32::from_le_bytes([template[4], template[5], template[6], template[7]]),
        u16::from_le_bytes([template[8], template[9]]),
    ));
    F86_TABLE_PTR.store(new_table_ptr, Ordering::Release);
    *F86_TABLE_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(new_table);
    Outcome::Done
}

pub(crate) fn find_station(base: usize, wanted: u32) -> Option<usize> {
    let mgr = mem::u64(base + RVA_STATION_MGR)? as usize;
    if mgr < 0x1_0000 {
        return None;
    }
    let num = mem::u32(mgr + MGR_NUM_STATIONS)? as usize;
    if num == 0 || num > 256 {
        return None;
    }
    for i in 0..num {
        let station = mem::u64(mgr + MGR_STATIONS + i * 8)? as usize;
        if station < 0x1_0000 {
            continue;
        }
        let meta = mem::u64(station + STATION_META).unwrap_or(0) as usize;
        if meta < 0x1_0000 {
            continue;
        }
        if mem::u32(meta + META_HASH) == Some(wanted) {
            return Some(station);
        }
    }
    None
}

fn hex_at(address: usize, len: usize) -> String {
    let mut bytes = vec![0u8; len];
    if !mem::bytes(address, &mut bytes) {
        return "<unreadable>".into();
    }
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Read a NUL-terminated ASCII string, capped at `max` bytes.
fn text_at(address: usize, max: usize) -> String {
    let mut bytes = vec![0u8; max];
    if !mem::bytes(address, &mut bytes) {
        return "<unreadable>".into();
    }
    let len = bytes.iter().position(|b| *b == 0).unwrap_or(max);
    bytes[..len]
        .iter()
        .map(|b| {
            if b.is_ascii_graphic() || *b == b' ' {
                *b as char
            } else {
                '.'
            }
        })
        .collect()
}

/// Resolve a wrapper handle through the config manager. `0x04DD3330` maps a
/// packed handle to a category-relative record reference and `0x04DD3390`
/// returns the live record pointer.
fn resolve_handle_record(mgr: usize, handle: u32) -> Option<usize> {
    let base = crate::base();
    if base < 0x1_0000 {
        return None;
    }
    type ResolveRefFn = unsafe extern "C" fn(u32, *mut u32);
    type ResolveRecordFn = unsafe extern "C" fn(usize, u32) -> usize;
    let resolve_ref: ResolveRefFn = unsafe { std::mem::transmute(base + RVA_RESOLVE_REF) };
    let resolve_record: ResolveRecordFn = unsafe { std::mem::transmute(base + RVA_RESOLVE_RECORD) };
    let mut data_ref = u32::MAX;
    unsafe { resolve_ref(handle, &mut data_ref) };
    if data_ref == u32::MAX {
        return None;
    }
    let record = unsafe { resolve_record(mgr, data_ref) };
    (record >= 0x1_0000).then_some(record)
}

/// The station track map is keyed by the kind-1C record's `+8` key
/// (`0x2be42a81`), not by the wrapper's group handle (`0x002000b2`).
fn music_group_node_key(manager: usize) -> Option<u32> {
    let record = resolve_handle_record(manager, MUSIC_GROUP_HANDLE)?;
    let key = mem::u32(record + 8)?;
    (key != 0).then_some(key)
}

/// Resolve one wrapper handle and register it through the title's own
/// `AddTrack`, exactly as the station-init loop does for stock entries.
fn register_one(mgr: usize, station: usize, handle: u32) -> Option<usize> {
    let base = crate::base();
    type AddTrackFn = unsafe extern "C" fn(usize, usize, u32, u32, u8, u8);
    let add_track: AddTrackFn = unsafe { std::mem::transmute(base + RVA_ADD_TRACK) };
    let record = resolve_handle_record(mgr, handle)?;
    if record < 0x1_0000 {
        log(&format!("[library] handle 0x{handle:08x} has no record"));
        return None;
    }
    // Stock metadata entries carry 0 in the third word; station init derives
    // the same zero flags from it. AddTrack takes six arguments: the last two
    // are per-entry flag bytes. Passing only four left them as stack garbage.
    unsafe { add_track(station, record, 0, 0, 0, 0) };
    Some(record)
}

fn manager_cats(kind: u32) -> Option<(usize, usize)> {
    let base = crate::base();
    if base < 0x1_0000 {
        return None;
    }
    let mgr = mem::u64(base + RVA_MANAGERS + kind as usize * 8)? as usize;
    if mgr < 0x1_0000 {
        return None;
    }
    let cats = mem::u64(mgr + 0x58)? as usize;
    let count = mem::u16(mgr + 0x60)? as usize;
    (cats >= 0x1_0000 && count > 0 && count <= 64).then_some((cats, count))
}

/// Read-only: dump one category's struct words, row table and the provider/wave
/// records it holds. Used to learn the family-166 runtime layout.
fn dump_category(kind: u32, index: usize, provider_ref: u32) {
    let Some((cats, _)) = manager_cats(kind) else {
        return;
    };
    let cat = cats + index * CAT_STRIDE;
    let rows = mem::u32(cat + CAT_COUNT).unwrap_or(0) as usize;
    let cap = mem::u32(cat + CAT_CAPACITY).unwrap_or(0);
    let data = mem::u64(cat + CAT_DATA_BASE).unwrap_or(0) as usize;
    let size_q = mem::u64(cat + CAT_DATA_SIZE).unwrap_or(0);
    let size = (size_q & 0xffff_ffff) as usize;
    let alt_count = (size_q >> 32) as usize;
    let table = mem::u64(cat + CAT_TABLE).unwrap_or(0) as usize;
    let alt_table = mem::u64(cat + CAT_ALT_TABLE).unwrap_or(0) as usize;
    log(&format!(
        "[library] catdump mgr {kind} cat {index}: rows={rows} cap={cap} \
         data=0x{data:x} size=0x{size:x} table=0x{table:x} alt={alt_count}@0x{alt_table:x}"
    ));
    for base in [0x00usize, 0x40, 0x80, 0xC0] {
        let mut words = String::new();
        let count = if base == 0xC0 { 7 } else { 8 };
        for i in 0..count {
            let at = base + i * 8;
            words.push_str(&format!(
                " +{at:02x}=0x{:016x}",
                mem::u64(cat + at).unwrap_or(0)
            ));
        }
        log(&format!("[library] catdump   {words}"));
    }
    // Follow every pointer-looking word in the first 0xD0 bytes once, so a
    // separate auxiliary array (and its count) shows up in the same run.
    for at in (0x00usize..0xD0).step_by(8) {
        let p = mem::u64(cat + at).unwrap_or(0) as usize;
        if (0x1_0000..0x0000_7fff_ffff_ffff).contains(&p) {
            let head = hex_at(p, 16);
            if head != "<unreadable>" {
                log(&format!(
                    "[library] catdump   probe +{at:02x} -> 0x{p:x} {head}"
                ));
            }
        }
    }
    if table < 0x1_0000 || rows == 0 || rows > 4_000_000 {
        return;
    }
    let head_rows = rows.min(6);
    let mut head = vec![0u8; head_rows * 10];
    if mem::bytes(table, &mut head) {
        for (i, row) in head.chunks_exact(10).enumerate() {
            log(&format!(
                "[library] catdump   row[{i}]={}",
                row.iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
    }
    // Full scan for the template provider and its wave; 10-byte {key, ref, tag}.
    let mut buf = vec![0u8; rows * 10];
    if !mem::bytes(table, &mut buf) {
        return;
    }
    let mut provider_row = None;
    let mut wave_row = None;
    for (i, row) in buf.chunks_exact(10).enumerate() {
        let key = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
        if key == 0xA9EF_8616 {
            provider_row = Some((i, row));
        }
        if key == 0xB8E3_A66D {
            wave_row = Some((i, row));
        }
    }
    // Alternate table: 8-byte index pairs, count at +0x1c, table at +0x28.
    if alt_table >= 0x1_0000 && alt_count > 0 && alt_count < 4_000_000 {
        let mut alt = vec![0u8; alt_count * 8];
        if mem::bytes(alt_table, &mut alt) {
            for i in 0..alt_count.min(4) {
                let key = u32::from_le_bytes(alt[i * 8..i * 8 + 4].try_into().unwrap());
                let off = u32::from_le_bytes(alt[i * 8 + 4..i * 8 + 8].try_into().unwrap());
                log(&format!(
                    "[library] catdump   alt[{i}] key=0x{key:08x} off=0x{off:08x}"
                ));
            }
            for target in [0xA9EF_8616u32, 0xB8E3_A66Du32] {
                let mut found = None;
                for (i, entry) in alt.chunks_exact(8).enumerate() {
                    if u32::from_le_bytes(entry[..4].try_into().unwrap()) == target {
                        found = Some((i, entry));
                        break;
                    }
                }
                if let Some((i, entry)) = found {
                    let key = u32::from_le_bytes(entry[..4].try_into().unwrap());
                    let off = u32::from_le_bytes(entry[4..].try_into().unwrap());
                    log(&format!(
                        "[library] catdump   alt key 0x{key:08x} row[{i}] off=0x{off:08x}"
                    ));
                } else {
                    log(&format!(
                        "[library] catdump   alt key 0x{target:08x} not found"
                    ));
                }
            }
        }
    }
    // Normal rows around the stock template wave ordinal (offline value 179762).
    for index in [179_759usize, 179_760, 179_761, 179_762, 179_763, 179_764] {
        if index >= rows {
            break;
        }
        let mut row = [0u8; 10];
        if mem::bytes(table + index * 10, &mut row) {
            let key = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
            let dref = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
            let tag = u16::from_le_bytes([row[8], row[9]]);
            log(&format!(
                "[library] catdump   wave-ordinal row[{index}] key=0x{key:08x} \
                 ref=0x{dref:08x} tag={tag} bytes={}",
                row.iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
    }
    // Name table: manager+0x68 ranges and category+0xA0 values. `name_by_id`
    // maps a stream id through these; the wave key's alternate index and the
    // normal row index are the two candidates.
    if let Some(mgr) = crate::base()
        .checked_add(RVA_MANAGERS + kind as usize * 8)
        .and_then(mem::u64)
        .map(|p| p as usize)
        .filter(|p| *p >= 0x1_0000)
    {
        let mut words = String::new();
        for at in (0x40usize..0x100).step_by(8) {
            words.push_str(&format!(
                " +{at:02x}=0x{:016x}",
                mem::u64(mgr + at).unwrap_or(0)
            ));
        }
        log(&format!("[library] catdump   mgr {kind} fields{words}"));
        let ranges = mem::u64(mgr + 0x68).unwrap_or(0) as usize;
        let range_count = mem::u16(mgr + 0x70).unwrap_or(0) as usize;
        log(&format!(
            "[library] catdump   name ranges=0x{ranges:x} count={range_count}"
        ));
        if ranges >= 0x1_0000 && range_count > 0 && range_count < 256 {
            for i in 0..range_count {
                let entry = ranges + i * 8;
                let category = mem::u32(entry).unwrap_or(0);
                let base = mem::u32(entry + 4).unwrap_or(0);
                log(&format!(
                    "[library] catdump    range[{i}] cat={category} base=0x{base:x} ({base})"
                ));
            }
        }
    }
    // Name pool: count at +0xC0, u32 offsets at +0xC8, string base at +0xD0.
    let name_count = mem::u32(cat + 0xC0).unwrap_or(0) as usize;
    let name_offsets = mem::u64(cat + 0xC8).unwrap_or(0) as usize;
    let name_pool = mem::u64(cat + 0xD0).unwrap_or(0) as usize;
    log(&format!(
        "[library] catdump   names count={name_count} offsets=0x{name_offsets:x} \
         pool=0x{name_pool:x}"
    ));
    let mut used = vec![false; name_count];
    let mut wave_count = 0usize;
    for row in buf.chunks_exact(10) {
        let dref = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
        let tag = u16::from_le_bytes([row[8], row[9]]);
        if tag != 1 || dref == u32::MAX || data < 0x1_0000 {
            continue;
        }
        let address = data + dref as usize;
        let mut head = [0u8; 2];
        if !mem::bytes(address, &mut head) || head != [0x0c, 0x00] {
            continue;
        }
        wave_count += 1;
        if let Some(id) = mem::u32(address + 2) {
            let id = id as usize;
            if id < name_count {
                used[id] = true;
            }
        }
    }
    let used_count = used.iter().filter(|u| **u).count();
    let free: Vec<usize> = used
        .iter()
        .enumerate()
        .filter(|(_, u)| !**u)
        .map(|(i, _)| i)
        .take(24)
        .collect();
    log(&format!(
        "[library] catdump   wave records={wave_count} used name ids={used_count}/{name_count} \
         first free={free:?}"
    ));
    if name_offsets >= 0x1_0000 && name_pool >= 0x1_0000 && name_count > 0 {
        for id in [0usize, 1, 2, 3, 4250, 4989] {
            if id < name_count {
                if let Some(off) = mem::u32(name_offsets + id * 4) {
                    log(&format!(
                        "[library] catdump   name[{id}] off=0x{off:x} text={:?}",
                        text_at(name_pool + off as usize, 64)
                    ));
                }
            }
        }
    }
    for (label, found) in [("provider", provider_row), ("wave", wave_row)] {
        if let Some((i, row)) = found {
            let key = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
            let dref = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
            let tag = u16::from_le_bytes([row[8], row[9]]);
            log(&format!(
                "[library] catdump   {label} row[{i}] key=0x{key:08x} ref=0x{dref:08x} \
                 tag={tag} bytes={}",
                row.iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
            if data >= 0x1_0000 {
                log(&format!(
                    "[library] catdump    {label} record({}B)={}",
                    if label == "provider" { 25 } else { 21 },
                    hex_at(
                        data + dref as usize,
                        if label == "provider" { 25 } else { 21 }
                    )
                ));
            }
        }
    }
    if provider_ref != u32::MAX && data >= 0x1_0000 {
        log(&format!(
            "[library] catdump   raw provider 25B at base+0x{provider_ref:08x}={}",
            hex_at(data + provider_ref as usize, 25)
        ));
    }
}

/// Read-only: list every non-null manager and its categories once. Manager 2
/// is the family-86 table we patch; the family-166 provider/wave data is in a
/// different manager/category, identified here before it is touched.
fn dump_managers() {
    let base = crate::base();
    if base < 0x1_0000 {
        return;
    }
    for kind in 0u32..10 {
        let ptr = mem::u64(base + RVA_MANAGERS + kind as usize * 8).unwrap_or(0) as usize;
        if ptr < 0x1_0000 {
            continue;
        }
        let cats = mem::u64(ptr + 0x58).unwrap_or(0) as usize;
        let count = mem::u16(ptr + 0x60).unwrap_or(0) as usize;
        log(&format!(
            "[library] manager {kind} ptr=0x{ptr:x} cats=0x{cats:x} count={count}"
        ));
        if cats < 0x1_0000 || count == 0 || count > 64 {
            continue;
        }
        for i in 0..count.min(16) {
            let cat = cats + i * CAT_STRIDE;
            let valid = mem::u8(cat + CAT_VALID).unwrap_or(0);
            let rows = mem::u32(cat + CAT_COUNT).unwrap_or(0);
            let cap = mem::u32(cat + CAT_CAPACITY).unwrap_or(0);
            let data = mem::u64(cat + CAT_DATA_BASE).unwrap_or(0) as usize;
            let data_size = mem::u64(cat + CAT_DATA_SIZE).unwrap_or(0) & 0xffff_ffff;
            let table = mem::u64(cat + CAT_TABLE).unwrap_or(0) as usize;
            let f08 = mem::u64(cat + 0x08).unwrap_or(0) as usize;
            let a0 = mem::u64(cat + 0xA0).unwrap_or(0) as usize;
            log(&format!(
                "[library]  mgr {kind} cat {i} valid={valid} rows={rows} cap={cap} \
                 data=0x{data:x} size=0x{data_size:x} table=0x{table:x} \
                 f08=0x{f08:x} a0=0x{a0:x}"
            ));
            if data >= 0x1_0000 {
                log(&format!("[library]    data head={}", hex_at(data, 16)));
            }
        }
    }
}

/// Find the manager/category whose data base + `data_ref` holds a family-166
/// provider record. Diagnostic for locating the provider/wave table.
fn find_ref_base(data_ref: u32) -> Option<(u32, usize, usize, usize)> {
    let base = crate::base();
    if base < 0x1_0000 {
        return None;
    }
    for kind in 0u32..10 {
        let mgr = mem::u64(base + RVA_MANAGERS + kind as usize * 8).unwrap_or(0) as usize;
        if mgr < 0x1_0000 {
            continue;
        }
        let cats = mem::u64(mgr + 0x58).unwrap_or(0) as usize;
        let count = mem::u16(mgr + 0x60).unwrap_or(0) as usize;
        if cats < 0x1_0000 || count == 0 || count > 64 {
            continue;
        }
        for i in 0..count {
            let cat = cats + i * CAT_STRIDE;
            if mem::u8(cat + CAT_VALID) != Some(1) {
                continue;
            }
            let data = mem::u64(cat + CAT_DATA_BASE).unwrap_or(0) as usize;
            if data < 0x1_0000 {
                continue;
            }
            let address = data + data_ref as usize;
            let mut head = [0u8; 5];
            if mem::bytes(address, &mut head) && head == [0x08, 0x0b, 0x00, 0x01, 0x02] {
                return Some((kind, i, data, address));
            }
        }
    }
    None
}

/// Poll after startup. Station init can finish before the config row table is
/// resolved, and the station is initialized only once, so this cannot hang off
/// the init hook: wait for the rows, patch the category, then register the
/// wrappers against the already-initialized station.
///
/// When `library_reconcile=on`, keep the worker alive after the initial install
/// and periodically verify the live tables and station wrapper vectors.
pub(crate) fn start() {
    let Some(cfg) = CONFIG.get() else { return };
    if !cfg.library_enable {
        return;
    }
    std::thread::spawn(|| {
        loop {
            if !progress() {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let Some(cfg) = CONFIG.get() else { return };
        if !cfg.library_reconcile || cfg.library_dry_run {
            return;
        }
        if FAILED.load(Ordering::Acquire) != 0 || DONE.load(Ordering::Acquire) != 1 {
            return;
        }
        let Some(libraries) = LIBRARIES.get().and_then(|libraries| libraries.as_ref()) else {
            return;
        };
        let interval = Duration::from_secs(cfg.library_reconcile_seconds.max(1));
        log(&format!(
            "[reconcile] armed: interval={}s libraries={} songs={}",
            interval.as_secs(),
            libraries.len(),
            libraries
                .iter()
                .map(|library| library.songs.len())
                .sum::<usize>(),
        ));
        let mut state = ReconcileLog::default();
        loop {
            std::thread::sleep(interval);
            reconcile_once(libraries, &mut state);
        }
    });
}

fn progress() -> bool {
    let Some(cfg) = CONFIG.get() else {
        return false;
    };
    if !cfg.library_enable || DONE.load(Ordering::Acquire) == 1 {
        return false;
    }
    let base = crate::base();
    if base < 0x1_0000 {
        return true;
    }
    let libraries = LIBRARIES.get_or_init(|| load(cfg));
    let Some(libraries) = libraries.as_ref() else {
        return false;
    };
    let _ = F166_PROVIDERS.get_or_init(|| Mutex::new(vec![None; libraries.len()]));
    crate::ui::prepare();

    while NEXT_LIB.load(Ordering::Acquire) < libraries.len() {
        let index = NEXT_LIB.load(Ordering::Acquire);
        let lib = &libraries[index];

        // Station init runs once, early (before the row resolver finishes), and
        // it is what makes the stock rows meaningful: every stock track it
        // registers resolved through this table. Wait for that init, then copy.
        let Some(station) = find_station(base, lib.station) else {
            return true;
        };
        let trackmap = mem::u32(station + STATION_TRACKMAP_COUNT).unwrap_or(0);
        if trackmap == 0 {
            return true;
        }

        if PHASE.load(Ordering::Acquire) == 0 {
            if index == 0 {
                match install_all(libraries, cfg.library_dry_run) {
                    Outcome::Done if cfg.library_dry_run => {
                        NEXT_LIB.store(libraries.len(), Ordering::Release);
                        continue;
                    }
                    Outcome::Done => PHASE.store(1, Ordering::Release),
                    Outcome::Retry => return true,
                    Outcome::Fatal => {
                        log(&format!(
                            "[library] fatal install failure on station 0x{:08x}; stopping all libraries",
                            lib.station
                        ));
                        FAILED.store(1, Ordering::Release);
                        DONE.store(1, Ordering::Release);
                        return false;
                    }
                }
            } else {
                // The canonical clone contains every library; only registration
                // remains per station.
                PHASE.store(1, Ordering::Release);
            }
        }

        if PHASE.load(Ordering::Acquire) != 1 {
            return false;
        }
        let bit = 1usize << index.min(63);
        if REGISTER_LOGGED.fetch_or(bit, Ordering::AcqRel) & bit == 0 {
            log(&format!(
                "[library] station 0x{station:x} initialized (trackmap count={trackmap}); registering {}",
                lib.namespace
            ));
        }
        if !register_library(lib, station) {
            return true;
        }
        PHASE.store(0, Ordering::Release);
        NEXT_LIB.store(index + 1, Ordering::Release);
    }
    log(&format!(
        "[library] all {} station libraries installed",
        libraries.len()
    ));
    DONE.store(1, Ordering::Release);
    false
}

#[derive(Clone, Copy, Debug)]
struct Family86State {
    stage: usize,
    data_base: usize,
    table: usize,
    data_size: usize,
    rows: usize,
}

enum Family86Check {
    Unavailable,
    Unknown { data_size: usize, rows: usize },
    Valid(Family86State),
}

#[derive(Default)]
struct ReconcileLog {
    last: HashMap<String, (String, Instant)>,
    table_stale_checks: u32,
}

impl ReconcileLog {
    fn log(&mut self, key: &str, line: String) {
        let now = Instant::now();
        if let Some((previous, at)) = self.last.get(key) {
            if *previous == line && now.duration_since(*at) < Duration::from_secs(30) {
                return;
            }
        }
        log(&line);
        self.last.insert(key.to_string(), (line, now));
    }

    fn note(&mut self, key: &str) {
        self.last.remove(key);
    }
}

fn family86_tail_matches(
    libraries: &[Library],
    count: usize,
    data_base: usize,
    base_data_size: usize,
) -> bool {
    let Some(mut at) = data_base.checked_add(base_data_size) else {
        return false;
    };
    let mut buf = Vec::new();
    for library in libraries.iter().take(count) {
        if library.data.is_empty() {
            continue;
        }
        buf.resize(library.data.len(), 0);
        if !mem::bytes(at, &mut buf) || buf.as_slice() != library.data.as_slice() {
            return false;
        }
        let Some(next) = at.checked_add(library.data.len()) else {
            return false;
        };
        at = next;
    }
    true
}

/// Compare the live family-86 category against the known install stages:
/// stock (0), any prefix of installed libraries, or the full library set.
fn check_family86(libraries: &[Library]) -> Family86Check {
    let Some(cat) = find_category() else {
        return Family86Check::Unavailable;
    };
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return Family86Check::Unavailable;
    }
    let (Some(data_base), Some(size_q), Some(table), Some(count)) = (
        mem::u64(cat + CAT_DATA_BASE),
        mem::u64(cat + CAT_DATA_SIZE),
        mem::u64(cat + CAT_TABLE),
        mem::u32(cat + CAT_COUNT),
    ) else {
        return Family86Check::Unavailable;
    };
    let data_base = data_base as usize;
    let table = table as usize;
    let data_size = (size_q & 0xffff_ffff) as usize;
    let rows = count as usize;
    if data_base < 0x1_0000 || table < 0x1_0000 {
        return Family86Check::Unavailable;
    }
    let Some(first) = libraries.first() else {
        return Family86Check::Unavailable;
    };
    let base_data_size = first.stock_data_size;
    let mut exp_data = base_data_size;
    let mut exp_rows = first.stock_rows;
    if data_size == exp_data && rows == exp_rows {
        return Family86Check::Valid(Family86State {
            stage: 0,
            data_base,
            table,
            data_size,
            rows,
        });
    }
    for (index, library) in libraries.iter().enumerate() {
        if library.stock_data_size != exp_data || library.stock_rows != exp_rows {
            return Family86Check::Unknown { data_size, rows };
        }
        let Some(next_data) = exp_data.checked_add(library.data.len()) else {
            return Family86Check::Unknown { data_size, rows };
        };
        let Some(next_rows) = exp_rows.checked_add(library.rows.len() / 10) else {
            return Family86Check::Unknown { data_size, rows };
        };
        exp_data = next_data;
        exp_rows = next_rows;
        if data_size == exp_data && rows == exp_rows {
            if family86_tail_matches(libraries, index + 1, data_base, base_data_size) {
                return Family86Check::Valid(Family86State {
                    stage: index + 1,
                    data_base,
                    table,
                    data_size,
                    rows,
                });
            }
            return Family86Check::Unknown { data_size, rows };
        }
    }
    Family86Check::Unknown { data_size, rows }
}

fn resolve_template_ref(lib: &Library) -> Option<u32> {
    let cat = find_category()?;
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return None;
    }
    let table = mem::u64(cat + CAT_TABLE)? as usize;
    let count = mem::u32(cat + CAT_COUNT)? as usize;
    if table < 0x1_0000 || count == 0 || count > 1_000_000 {
        return None;
    }
    let mut table_bytes = vec![0u8; count.checked_mul(10)?];
    if !mem::bytes(table, &mut table_bytes) {
        return None;
    }
    let named = template_row(&table_bytes, lib.template_key);
    let named_ref = named
        .map(|row| u32::from_le_bytes([row[4], row[5], row[6], row[7]]))
        .unwrap_or(u32::MAX);
    let row = match named {
        Some(row) if named_ref != u32::MAX => row,
        _ => fallback_provider(&table_bytes)?,
    };
    let template_ref = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
    (template_ref != u32::MAX).then_some(template_ref)
}

/// Find the group node in `station+0x3B8` keyed by the packed `0xB2` handle.
/// `Err` means the map itself is not readable yet; `Ok(None)` means the map is
/// valid but the group node is absent.
fn find_group_node(station: usize, key: u32) -> Result<Option<usize>, ()> {
    let map = mem::u64(station + STATION_TRACK_MAP).ok_or(())? as usize;
    let buckets = mem::u32(station + STATION_TRACKMAP_COUNT).ok_or(())? as usize;
    if map < 0x1_0000 || buckets == 0 || buckets > 65_536 {
        return Err(());
    }
    let find_bucket = |bucket: usize| -> Option<usize> {
        let mut node = mem::u64(map + bucket * 8)? as usize;
        let mut depth = 0usize;
        while node >= 0x1_0000 && depth < 256 {
            if mem::u32(node)? == key {
                return Some(mem::u64(node + 8)? as usize);
            }
            node = mem::u64(node + 0x10)? as usize;
            depth += 1;
        }
        None
    };
    let direct = key as usize % buckets;
    if let Some(value) = find_bucket(direct) {
        return Ok((value >= 0x1_0000).then_some(value));
    }
    // Fall back to a full bucket scan in case a future title build changes the
    // bucket index function. The station map is small.
    for bucket in 0..buckets {
        if bucket == direct {
            continue;
        }
        if let Some(value) = find_bucket(bucket) {
            return Ok((value >= 0x1_0000).then_some(value));
        }
    }
    Ok(None)
}

/// Resolve a custom wrapper handle from the library's serialized row slice and
/// the live cloned data base. This does not depend on the live family-86 row
/// table still holding our row bytes, so wrapper registration/re-registration
/// stays usable during a save-load rewrite.
fn wrapper_pointer(state: &Family86State, lib: &Library, handle: u32) -> Option<usize> {
    if (handle & !0x7ffff) != 0x0020_0000 {
        return None;
    }
    let row = (handle & 0x7ffff) as usize;
    let local = row.checked_sub(lib.stock_rows)?;
    let entry = lib.rows.get(local * 10..local * 10 + 10)?;
    let tag = u16::from_le_bytes([entry[8], entry[9]]);
    if tag != 2 {
        return None;
    }
    let ref_word = u32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
    if ref_word == u32::MAX || ref_word as usize >= state.data_size {
        return None;
    }
    state.data_base.checked_add(ref_word as usize)
}

fn wrapper_row_detail(state: &Family86State, lib: &Library, handle: u32) -> String {
    let row = (handle & 0x7ffff) as usize;
    let mut live = [0u8; 10];
    let live_ok = row < state.rows && mem::bytes(state.table + row * 10, &mut live);
    let local = row.saturating_sub(lib.stock_rows);
    let cached = lib
        .rows
        .get(local * 10..local * 10 + 10)
        .map(|bytes| {
            bytes
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|| "<none>".into());
    format!(
        "row={row} local={local} table=0x{:x} data=0x{:x} rows={} live={} cached=[{cached}]",
        state.table,
        state.data_base,
        state.rows,
        if live_ok {
            live.iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            "<unreadable>".into()
        }
    )
}

fn family86_table_snapshot_intact(state: &Family86State, libraries: &[Library]) -> bool {
    let snapshot = F86_TABLE_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(snapshot) = snapshot.as_ref() else {
        return true;
    };
    if snapshot.len() != state.rows.saturating_mul(10) {
        return false;
    }
    for lib in libraries {
        if lib.rows.is_empty() {
            continue;
        }
        let Some(start) = lib.stock_rows.checked_mul(10) else {
            return false;
        };
        let Some(end) = start.checked_add(lib.rows.len()) else {
            return false;
        };
        if end > snapshot.len() {
            return false;
        }
        let mut live = vec![0u8; lib.rows.len()];
        if !mem::bytes(state.table + start, &mut live) || live != snapshot[start..end] {
            return false;
        }
    }
    true
}

enum TableRestore {
    InPlace,
    Repointed(Family86State),
}

fn restore_family86_table(state: &Family86State, libraries: &[Library]) -> Option<TableRestore> {
    let snapshot = F86_TABLE_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    let snapshot = snapshot.as_ref()?;
    if snapshot.len() != state.rows.checked_mul(10)? {
        return None;
    }
    let cached_ptr = F86_TABLE_PTR.load(Ordering::Acquire);
    if state.table == cached_ptr && cached_ptr >= 0x1_0000 {
        // The game reloads the config table in place during a save load. Copy
        // our custom row slices back without changing the table pointer, so
        // any game-side pointer cached across the reload stays valid.
        for lib in libraries {
            if lib.rows.is_empty() {
                continue;
            }
            let start = lib.stock_rows.checked_mul(10)?;
            let end = start.checked_add(lib.rows.len())?;
            if end > snapshot.len() {
                return None;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    snapshot[start..end].as_ptr(),
                    (state.table + start) as *mut u8,
                    end - start,
                );
            }
        }
        return Some(TableRestore::InPlace);
    }
    // The category points somewhere else now; install one fresh copy and
    // remember that buffer for subsequent in-place repairs.
    let ptr = alloc_game(snapshot.len())?;
    unsafe {
        std::ptr::copy_nonoverlapping(snapshot.as_ptr(), ptr as *mut u8, snapshot.len());
    }
    let cat = find_category()?;
    if !mem::write_u64(cat + CAT_TABLE, ptr as u64)
        || !mem::write_u32(cat + CAT_CAPACITY, state.rows as u32)
        || !mem::write_u32(cat + CAT_COUNT, state.rows as u32)
    {
        return None;
    }
    F86_TABLE_PTR.store(ptr, Ordering::Release);
    Some(TableRestore::Repointed(Family86State {
        stage: state.stage,
        data_base: state.data_base,
        table: ptr,
        data_size: state.data_size,
        rows: state.rows,
    }))
}

/// Restore custom row slices right after the game's config-source presence
/// toggle. Save reload runs `0x023FF400` -> `0x025ABC60` (source unloaded) and
/// `0x023FF210` -> `0x025ABC60` (source reloaded); the unload path calls
/// `0x019804F0(mode=0)` -> `0x025A0050`, which writes `-1` into the ref field of
/// custom rows in place. The table pointer and data tail stay intact, so an
/// immediate in-place copy keeps cached pointers valid. Only act when the live
/// category points at our canonical table buffer; resets/repoints stay on the
/// reconcile fallback.
pub(crate) fn restore_after_config_reload() {
    let cached_ptr = F86_TABLE_PTR.load(Ordering::Acquire);
    if cached_ptr == 0 {
        return;
    }
    let Some(libraries) = LIBRARIES.get().and_then(|libraries| libraries.as_ref()) else {
        return;
    };
    let Some(cat) = find_category() else {
        return;
    };
    if mem::u8(cat + CAT_VALID) != Some(1) {
        return;
    }
    let (Some(data_base), Some(size_q), Some(table), Some(count)) = (
        mem::u64(cat + CAT_DATA_BASE),
        mem::u64(cat + CAT_DATA_SIZE),
        mem::u64(cat + CAT_TABLE),
        mem::u32(cat + CAT_COUNT),
    ) else {
        return;
    };
    let table = table as usize;
    if table != cached_ptr {
        return;
    }
    let state = Family86State {
        stage: libraries.len(),
        data_base: data_base as usize,
        table,
        data_size: (size_q & 0xffff_ffff) as usize,
        rows: count as usize,
    };
    if family86_table_snapshot_intact(&state, libraries) {
        return;
    }
    if let Some(TableRestore::InPlace) = restore_family86_table(&state, libraries) {
        static LOGGED: AtomicUsize = AtomicUsize::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            log(&format!(
                "[reconcile] config-source toggle invalidated custom rows; restored cached rows in place at 0x{table:x} (rows={})",
                state.rows
            ));
        }
    }
}

fn reconcile_station(
    station: usize,
    index: usize,
    lib: &Library,
    fam: &Family86State,
    group_key: u32,
    state: &mut ReconcileLog,
) {
    let node = match find_group_node(station, group_key) {
        Ok(node) => node,
        Err(()) => {
            state.log(
                &format!("station-map-{}-{index}", lib.station),
                format!(
                    "[reconcile] station 0x{:08x} track map not readable yet; will retry",
                    lib.station
                ),
            );
            return;
        }
    };
    let mut present = HashSet::new();
    let mut node_count = 0usize;
    if let Some(node_ptr) = node {
        let Some(count) = mem::u32(node_ptr + GROUP_NODE_COUNT) else {
            state.log(
                &format!("station-node-{}-{index}", lib.station),
                format!(
                    "[reconcile] station 0x{:08x} group node is not readable; will retry",
                    lib.station
                ),
            );
            return;
        };
        let count = count as usize;
        let capacity = mem::u32(node_ptr + GROUP_NODE_CAPACITY).unwrap_or(0) as usize;
        if count > 100_000 || (capacity > 0 && count > capacity.saturating_add(1024)) {
            state.log(
                &format!("station-node-{}-{index}", lib.station),
                format!(
                    "[reconcile] station 0x{:08x} group node has suspicious size count={count} cap={capacity}; will retry",
                    lib.station
                ),
            );
            return;
        }
        if count > 0 {
            let data = mem::u64(node_ptr + GROUP_NODE_DATA).unwrap_or(0) as usize;
            if data < 0x1_0000 {
                state.log(
                    &format!("station-node-{}-{index}", lib.station),
                    format!(
                        "[reconcile] station 0x{:08x} group node data pointer is invalid; will retry",
                        lib.station
                    ),
                );
                return;
            }
            for i in 0..count {
                let Some(ptr) = mem::u64(data + i * GROUP_NODE_ENTRY_STRIDE) else {
                    state.log(
                        &format!("station-node-{}-{index}", lib.station),
                        format!(
                            "[reconcile] station 0x{:08x} group wrapper vector is unreadable; will retry",
                            lib.station
                        ),
                    );
                    return;
                };
                if ptr >= 0x1_0000 {
                    present.insert(ptr as usize);
                }
            }
            node_count = count;
        }
    }

    let mut total = 0usize;
    let mut missing = Vec::new();
    for song in &lib.songs {
        if awc_path(&song.name).is_none() {
            continue;
        }
        total += 1;
        let Some(wrapper) = wrapper_pointer(fam, lib, song.handle) else {
            let detail = wrapper_row_detail(fam, lib, song.handle);
            state.log(
                &format!("wrapper-row-{}-{index}", lib.station),
                format!(
                    "[reconcile] station 0x{:08x} wrapper row for handle 0x{:08x} is not readable; will retry ({detail})",
                    lib.station, song.handle
                ),
            );
            return;
        };
        if !present.contains(&wrapper) {
            missing.push(wrapper);
        }
    }
    let key = format!("station-wrappers-{}-{index}", lib.station);
    if total == 0 || missing.is_empty() {
        state.note(&key);
        return;
    }
    state.log(
        &key,
        format!(
            "[reconcile] station 0x{:08x} group 0x{:08x}: {} of {total} custom wrappers missing (node={}); calling AddTrack for missing wrappers",
            lib.station,
            group_key,
            missing.len(),
            if node.is_some() {
                format!("present count={node_count}")
            } else {
                "absent".to_string()
            },
        ),
    );
    let base = crate::base();
    if base < 0x1_0000 {
        return;
    }
    type AddTrackFn = unsafe extern "C" fn(usize, usize, u32, u32, u8, u8);
    let add_track: AddTrackFn = unsafe { std::mem::transmute(base + RVA_ADD_TRACK) };
    for wrapper in missing {
        unsafe { add_track(station, wrapper, 0, 0, 0, 0) };
    }
}

fn reconcile_once(libraries: &[Library], state: &mut ReconcileLog) {
    let base = crate::base();
    if base < 0x1_0000 {
        return;
    }
    let mut fam = match check_family86(libraries) {
        Family86Check::Unavailable => {
            state.log(
                "cat-unavailable",
                "[reconcile] family-86 category not readable yet; will retry".into(),
            );
            return;
        }
        Family86Check::Unknown { data_size, rows } => {
            state.log(
                "cat-unknown",
                format!(
                    "[reconcile] family-86 category state is not a known library stage (data=0x{data_size:x} rows={rows}); waiting"
                ),
            );
            return;
        }
        Family86Check::Valid(fam) => fam,
    };
    let total_libraries = libraries.len();
    if fam.stage < total_libraries {
        state.log(
            "cat-reset",
            format!(
                "[reconcile] family-86 category reset/partial: stage {}/{total_libraries} data=0x{:x} rows={}; reinstalling canonical clone",
                fam.stage, fam.data_size, fam.rows
            ),
        );
        if fam.stage != 0 {
            state.log(
                "cat-partial",
                format!(
                    "[reconcile] family-86 is in unexpected partial stage {}/{total_libraries}; waiting",
                    fam.stage
                ),
            );
            return;
        }
        clear_f166_cache();
        clear_custom_range();
        LAST_SIG.store(0, Ordering::Release);
        STABLE.store(0, Ordering::Release);
        match install_all(libraries, false) {
            Outcome::Done => {}
            Outcome::Retry => {
                state.log(
                    "cat-retry",
                    "[reconcile] canonical install still settling; will retry".into(),
                );
                return;
            }
            Outcome::Fatal => {
                state.log(
                    "cat-fatal",
                    "[reconcile] fatal canonical install failure; will retry".into(),
                );
                return;
            }
        }
        match check_family86(libraries) {
            Family86Check::Valid(restored) if restored.stage == total_libraries => {
                fam = restored;
                log(&format!(
                    "[reconcile] family-86 restored: stage {total_libraries}/{total_libraries} data=0x{:x} rows={}",
                    fam.data_size, fam.rows
                ));
                state.note("cat-reset");
                state.note("cat-unknown");
            }
            _ => {
                state.log(
                    "cat-verify",
                    "[reconcile] family-86 reinstall did not reach the expected final stage; will retry".into(),
                );
                return;
            }
        }
    } else {
        state.note("cat-unknown");
    }

    let Some(fbase) = f166_base() else {
        state.log(
            "f166-base",
            "[reconcile] family-166 baseline missing; will retry".into(),
        );
        return;
    };
    match f166_stage(fbase, libraries) {
        Some(stage) if stage == total_libraries => {
            state.note("f166-reset");
            state.note("f166-unknown");
        }
        Some(0) => {
            state.log(
                "f166-reset",
                format!(
                    "[reconcile] family-166 category reset: stage 0/{total_libraries}; appending canonical batch"
                ),
            );
            clear_f166_cache();
            let Some(template_ref) = resolve_template_ref(&libraries[0]) else {
                state.log(
                    "f166-template",
                    "[reconcile] family-166 template ref unavailable; will retry".into(),
                );
                return;
            };
            match install_f166_batch(libraries, template_ref, false) {
                Ok(plans) => {
                    if plans.len() != total_libraries
                        || plans
                            .iter()
                            .zip(libraries)
                            .any(|(plan, lib)| plan.len() != lib.songs.len())
                    {
                        state.log(
                            "f166-count",
                            "[reconcile] family-166 returned an unexpected provider batch".into(),
                        );
                        return;
                    }
                    for (index, plan) in plans.into_iter().enumerate() {
                        store_f166_plan(index, plan, total_libraries);
                    }
                }
                Err(Outcome::Retry) => {
                    state.log(
                        "f166-retry",
                        "[reconcile] family-166 canonical install not ready; will retry".into(),
                    );
                    return;
                }
                Err(Outcome::Fatal) => {
                    state.log(
                        "f166-fatal",
                        "[reconcile] fatal family-166 canonical install failure; will retry".into(),
                    );
                    return;
                }
                Err(Outcome::Done) => return,
            }
            match f166_stage(fbase, libraries) {
                Some(final_stage) if final_stage == total_libraries => {
                    log(&format!(
                        "[reconcile] family-166 restored: stage {final_stage}/{total_libraries}"
                    ));
                    state.note("f166-reset");
                    state.note("f166-unknown");
                }
                _ => {
                    state.log(
                        "f166-verify",
                        "[reconcile] family-166 reinstall did not reach the expected final stage; will retry"
                            .into(),
                    );
                    return;
                }
            }
        }
        Some(_) => {
            state.log(
                "f166-unknown",
                "[reconcile] family-166 category is in an unexpected partial stage; waiting".into(),
            );
            return;
        }
        None => {
            state.log(
                "f166-unknown",
                "[reconcile] family-166 category state is not a known library stage; waiting"
                    .into(),
            );
            return;
        }
    }

    if fam.stage == total_libraries && !family86_table_snapshot_intact(&fam, libraries) {
        state.table_stale_checks = state.table_stale_checks.saturating_add(1);
        if state.table_stale_checks < 2 {
            state.log(
                "f86-table-wait",
                format!(
                    "[reconcile] family-86 table custom rows invalid; waiting for rewrite to settle ({}/2)",
                    state.table_stale_checks
                ),
            );
            return;
        }
        let old_table = fam.table;
        match restore_family86_table(&fam, libraries) {
            Some(TableRestore::InPlace) => {
                state.table_stale_checks = 0;
                log(&format!(
                    "[reconcile] family-86 table custom rows invalid; restored cached rows in place at 0x{old_table:x} (rows={})",
                    fam.rows
                ));
                state.note("f86-table");
                state.note("f86-table-wait");
            }
            Some(TableRestore::Repointed(fixed)) => {
                fam = fixed;
                state.table_stale_checks = 0;
                log(&format!(
                    "[reconcile] family-86 table custom rows invalid; restored cached table at 0x{:x} (old=0x{old_table:x}, rows={})",
                    fam.table, fam.rows
                ));
                state.note("f86-table");
                state.note("f86-table-wait");
            }
            None => {
                state.log(
                    "f86-table",
                    "[reconcile] family-86 table custom rows invalid and cached table restore failed; will retry".into(),
                );
                return;
            }
        }
    } else {
        state.table_stale_checks = 0;
        state.note("f86-table-wait");
    }

    let base_data_size = libraries
        .first()
        .map_or(fam.data_size, |library| library.stock_data_size);
    let base_rows = libraries
        .first()
        .map_or(fam.rows, |library| library.stock_rows);
    publish_custom_range(fam.data_base, fam.data_size, base_data_size, base_rows);
    remember_family86_live(fam.data_base, fam.data_size);

    let Some(manager) = get_manager() else {
        state.log(
            "manager-missing",
            "[reconcile] audio-config manager is not available yet; will retry".into(),
        );
        return;
    };
    let Some(group_key) = music_group_node_key(manager) else {
        state.log(
            "group-key-missing",
            "[reconcile] music group record key could not be resolved; will retry".into(),
        );
        return;
    };
    for (index, library) in libraries.iter().enumerate() {
        let Some(station) = find_station(base, library.station) else {
            state.log(
                &format!("station-missing-{}", library.station),
                format!(
                    "[reconcile] station 0x{:08x} not found yet; will retry",
                    library.station
                ),
            );
            continue;
        };
        reconcile_station(station, index, library, &fam, group_key, state);
    }
}

fn register_library(lib: &Library, station: usize) -> bool {
    // Only register songs that have a loose AWC. A registered bank without a
    // file would make the streamer request a missing `songN.awc`.
    let available: Vec<&Song> = lib
        .songs
        .iter()
        .filter(|song| awc_path(&song.name).is_some())
        .collect();
    if available.len() < lib.songs.len() {
        log(&format!(
            "[library] {}/{} songs have a loose AWC for station 0x{:08x}",
            available.len(),
            lib.songs.len(),
            lib.station
        ));
    }
    if available.is_empty() {
        log(&format!(
            "[library] no loose AWC files for station 0x{:08x}; nothing registered",
            lib.station
        ));
        return true;
    }
    let Some(manager) = get_manager() else {
        return false;
    };
    let mut ok = 0usize;
    let mut first_record = 0usize;
    for song in &available {
        if let Some(record) = register_one(manager, station, song.handle) {
            ok += 1;
            if first_record == 0 {
                first_record = record;
            }
        }
    }
    if first_record >= 0x1_0000 {
        let group = mem::u32(first_record + 8).unwrap_or(0);
        log(&format!(
            "[library] wrapper=0x{first_record:x} head={} group=0x{group:08x}",
            hex_at(first_record, 16),
        ));
    }
    log(&format!(
        "[library] registered {ok}/{} custom wrappers on station 0x{:08x}; \
         first={} ({} ms) last={} ({} ms)",
        available.len(),
        lib.station,
        available.first().map_or("?", |s| s.name.as_str()),
        available.first().map_or(0, |s| s.duration_ms),
        available.last().map_or("?", |s| s.name.as_str()),
        available.last().map_or(0, |s| s.duration_ms),
    ));
    true
}

fn get_manager() -> Option<usize> {
    let base = crate::base();
    if base < 0x1_0000 {
        return None;
    }
    type GetManagerFn = unsafe extern "C" fn(u32) -> usize;
    let get: GetManagerFn = unsafe { std::mem::transmute(base + RVA_GET_MANAGER) };
    let mgr = unsafe { get(2) };
    (mgr >= 0x1_0000).then_some(mgr)
}
