//! Extended Radios runtime DLL.
//!
//! Targets the Xbox `game_scarlett_master.exe` 1.0.2.1 build under larp/CNF (or another
//! mod host that loads `mods\*.dll`). The shipping `preset=library` installs custom
//! audio-config records into the live tables, serves loose AWCs and exposes marker/UI
//! hooks, while stock songs and game archives stay untouched. Diagnostic presets and
//! trace switches remain available for debugging; `extended-radios.log` is written beside
//! the DLL.

#![allow(non_snake_case, static_mut_refs, dead_code, clippy::missing_safety_doc)]

mod config_probe;
mod config_scan;
mod hook;
mod library;
mod mem;
mod radio;
mod title;
mod ui;

use std::collections::HashSet;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HMODULE, SYSTEMTIME, TRUE};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{CreateThread, GetCurrentProcessId};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Donor handles are loaded from `donors.txt` beside the test playlist.
///
/// Every donor must be a *single-slot* wrapper. Station pool entries are not
/// all songs: many are multi-song program blocks. Appending one of those makes
/// the target station play the whole foreign block, and leaves inside it that
/// have no synthetic file fall through to their native audio. The resolver
/// (`devtools/resolve_donors.py`) keeps only wrappers with one slot and one bank,
/// and the playlist generator creates a file for every one of them.

pub(crate) static SELF_PATH: OnceLock<PathBuf> = OnceLock::new();
static BASE: AtomicUsize = AtomicUsize::new(0);
static LOG_LOCK: Mutex<()> = Mutex::new(());
static LOG_LINES: AtomicU32 = AtomicU32::new(0);
/// 0 = not checked, 1 = INI read, 2 = no INI beside the DLL (defaults in use).
static INI_STATE: AtomicUsize = AtomicUsize::new(0);

/// One-line run profile. Explicit keys in the INI override it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Off,
    Copy,
    Append,
    Foreign,
    Audio,
    Awc,
    Redirect,
    HostProbe,
    Serve,
    Map,
    /// Append the configured foreign donor to the target station and serve the
    /// station's playlist files in place of that donor's AWC.
    Custom,
    /// Read-only: locate the decoded family-86/166 audio-config buffers in
    /// memory. No station, metadata or AWC changes.
    Config,
    /// Install the clean custom-song library into the live audio-config
    /// tables and append its wrapper handles to the target station. This is
    /// the no-donor route: every song has its own bank/slot/wrapper record.
    Library,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaExperiment {
    Off,
    Copy,
    Append,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub preset: Preset,
    pub dump_on_start: bool,
    pub trace_add_track: bool,
    pub trace_update: bool,
    pub trace_update_all: bool,
    pub trace_track_lookup: bool,
    /// Log every hash→key and name-by-id lookup with its caller. Diagnostic for
    /// building synthetic pool entries (`preset=map`).
    pub trace_lookups: bool,
    pub trace_submixes: bool,
    /// Log the per-sound state machine for custom sounds only (`0x4F99710`).
    /// Capture point for the station-switch jumpback.
    pub trace_voice: bool,
    pub trace_audio_chain: bool,
    /// Log the scheduler's candidate expansion and the draw-time history
    /// checks (`0x245F090`, `0x1140BB0`, `0x1140C40`). Bounded output.
    pub trace_sched: bool,
    /// Log the wave/bank name passed to the AWC filename builder (0x48BA0).
    pub trace_awc: bool,
    /// Also log every file path the device resolver (0x48C90) is asked for.
    /// Hot on a streaming title; short experiments only.
    pub trace_awc_paths: bool,
    /// Log resident/SFX bank requests too, not just `.RadioStation.` paths.
    pub trace_awc_all: bool,
    pub player_poll_ms: u64,
    pub heartbeat_seconds: u64,
    pub experiment_meta: MetaExperiment,
    /// Pool-entry hashes to append in `Append` mode. Empty means "four copies
    /// of Flash FM's entry[0]" (the original mechanics test).
    pub experiment_entries: Vec<u32>,
    /// Optional file of `0xhandle leaf` donor lines. Relative paths are
    /// resolved inside `serve_playlist_dir`; `custom` defaults to `donors.txt`.
    pub experiment_entries_file: String,
    /// Append mode normally keeps the station's native pool entries. Turning
    /// this off is a fast test switch: the relocated metadata contains only the
    /// donor entries, so every scheduled program is a synthetic one.
    pub experiment_meta_keep_native: bool,
    /// How many times each configured entry is inserted in `Append` mode.
    pub experiment_meta_copies: u32,
    pub redump_seconds: u64,
    pub max_lines: u32,
    /// Opt-in write test: replace the name handed to the AWC builder when it
    /// contains `redirect_awc_from` with `redirect_awc_to` (without `.awc`).
    pub redirect_awc: bool,
    pub redirect_awc_from: String,
    pub redirect_awc_to: String,
    /// Opt-in write test at the load boundary: rewrite the channel ids inside
    /// the loaded AWC to `joaat(requested bank name)`. The engine looks the
    /// song up by that id, so a redirected donor file otherwise plays silence.
    pub patch_awc_id: bool,
    /// One-shot diagnostic: ask the title's device layer to open the probe DLL
    /// under several path forms, to find a prefix that reaches the mods folder.
    pub probe_host_paths: bool,
    /// Serve the redirected AWC from a loose file instead of the mounted RPF.
    /// The title's device layer accepts absolute and `mods\`-relative host paths.
    pub serve_awc: bool,
    pub serve_awc_path: String,
    /// Production custom-radio path: append `foreign` donor entries to the
    /// target station, then serve one loose AWC per donor playback from
    /// `serve_playlist_dir`, round-robin.
    pub serve_playlist: bool,
    /// Experimental: pass `mods\...` relative paths to the device open instead
    /// of absolute host paths. The title accepts both; relative paths use the
    /// mods device bookkeeping and are being tested for stream teardown.
    pub playlist_relative: bool,
    pub serve_playlist_dir: String,
    pub serve_playlist_leaf: String,
    /// Comma-separated path fragments; when non-empty at least one must match.
    pub serve_playlist_match: String,
    /// Comma-separated path fragments that must *not* be served (e.g. the
    /// target station's own folder, so stock songs are untouched).
    pub serve_playlist_exclude: String,
    pub serve_playlist_station: u32,
    pub serve_playlist_folder: String,
    /// Read-only memory scan for the decoded family-86/166 config buffers.
    pub scan_configs: bool,
    /// Seconds after hook install at which to run each scan.
    pub scan_configs_at: Vec<u64>,
    /// Log decoded RPF reads, aggregated per entry object. Identifies the
    /// family-86/166 members by their cumulative byte count.
    pub trace_config_reads: bool,
    /// Dump the audio-config manager's runtime category tables.
    pub trace_config_tables: bool,
    /// Donor pool entry appended in `Custom` mode (Emotion 98.3 entry[1]).
    pub custom_donor: u32,
    /// One-shot diagnostic: after the first player poll, dump the station's
    /// post-Init track map and registry. This shows whether appended donors
    /// actually reached the runtime structures.
    pub dump_post_init: bool,
    /// Comma-separated source station folders to keep in `[awc]`/`[playlist]`
    /// logs (e.g. `flash_fm,back_country_radio`). Empty = log every source.
    pub trace_source_station: String,
    /// `donor_slots.txt` rows: `<slot_hash> <bank_leaf>`. Used to recognize a
    /// donor when it becomes the player's current slot.
    pub donor_slots: Vec<(u32, String)>,
    /// `leaves.txt`: every bank leaf covered by a synthetic donor file. Used to
    /// mark `[playlist]` serve lines accurately when leaves overlap native songs.
    pub donor_leaves: Vec<String>,
    /// Install the clean custom-song library (no donor carriers).
    pub library_enable: bool,
    /// `library.bin` produced by `tools/build_runtime_library.py`.
    pub library_path: String,
    /// Directory of per-station `library.bin` files. Preferred over
    /// `library_path` when set; each file names its own station.
    pub library_dir: String,
    /// Folder holding one `<leaf>.awc` per custom song.
    pub library_awc_dir: String,
    /// Legacy single-station selector. Ignored for library_dir; retained so
    /// old INIs keep parsing.
    pub library_station: u32,
    /// Log the planned sizes/rows but do not write any memory.
    pub library_dry_run: bool,
    /// Periodically verify the live library tables and each station's group
    /// `0xB2` wrapper vector, repairing what the game restored/rebuilt.
    pub library_reconcile: bool,
    /// Seconds between reconcile checks when `library_reconcile` is on.
    pub library_reconcile_seconds: u64,
    /// Experimental: replace the custom track's compiled `0xBD` bank child with
    /// the DLL's sparse section array before the native marker parser runs.
    /// Off by default; the vector bridge remains the fallback.
    pub marker_bank_write: bool,
    /// Mark custom song titles in the radio wheel. The prefix is applied only
    /// to text served from our library, never to stock songs.
    pub ui_custom_song_marker: bool,
    /// Text prepended to custom song titles when `ui_custom_song_marker` is on.
    pub ui_custom_song_prefix: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            preset: Preset::Off,
            dump_on_start: true,
            trace_add_track: true,
            trace_update: true,
            trace_update_all: false,
            trace_track_lookup: false,
            trace_lookups: false,
            trace_submixes: false,
            trace_voice: false,
            trace_audio_chain: false,
            trace_sched: false,
            trace_awc: false,
            trace_awc_paths: false,
            trace_awc_all: false,
            player_poll_ms: 250,
            heartbeat_seconds: 5,
            experiment_meta: MetaExperiment::Off,
            experiment_entries: Vec::new(),
            experiment_entries_file: String::new(),
            experiment_meta_keep_native: true,
            experiment_meta_copies: 1,
            redump_seconds: 0,
            max_lines: 200_000,
            redirect_awc: false,
            redirect_awc_from: String::new(),
            redirect_awc_to: String::new(),
            patch_awc_id: false,
            probe_host_paths: false,
            serve_awc: false,
            serve_awc_path: "mods\\extended-radios\\test.awc".into(),
            serve_playlist: false,
            playlist_relative: false,
            serve_playlist_dir: String::new(),
            serve_playlist_leaf: "i_guess_thats_why_they_call_it_the_blues".into(),
            serve_playlist_match: String::new(),
            serve_playlist_exclude: String::new(),
            serve_playlist_station: 0x8929_0E4E,
            serve_playlist_folder: "flash_fm".into(),
            scan_configs: false,
            scan_configs_at: vec![5, 20, 60],
            trace_config_reads: false,
            trace_config_tables: false,
            custom_donor: 0x0020_28C6,
            dump_post_init: false,
            trace_source_station: String::new(),
            donor_slots: Vec::new(),
            donor_leaves: Vec::new(),
            library_enable: false,
            library_path: String::new(),
            library_dir: String::new(),
            library_awc_dir: String::new(),
            library_station: 0x8929_0E4E,
            library_dry_run: false,
            library_reconcile: false,
            library_reconcile_seconds: 2,
            marker_bank_write: false,
            ui_custom_song_marker: true,
            ui_custom_song_prefix: "[c] ".into(),
        }
    }
}

pub(crate) static CONFIG: OnceLock<Config> = OnceLock::new();

#[inline]
pub(crate) fn base() -> usize {
    BASE.load(Relaxed)
}

/// One line at a time, capped so a forgotten trace option cannot fill the disk.
pub(crate) fn log(line: &str) {
    let cap = CONFIG.get().map_or(200_000, |c| c.max_lines);
    if LOG_LINES.fetch_add(1, Relaxed) >= cap {
        return;
    }
    let Some(path) = SELF_PATH.get() else { return };
    let file = path.with_file_name("extended-radios.log");
    let _held = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}  {line}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        );
    }
}

/// Presets only set defaults; every key in the INI can still override them.
fn apply_preset(c: &mut Config) {
    match c.preset {
        Preset::Off => {}
        Preset::Copy => c.experiment_meta = MetaExperiment::Copy,
        Preset::Append => {
            c.experiment_meta = MetaExperiment::Append;
            c.experiment_entries.clear();
            c.experiment_meta_copies = 1;
        }
        Preset::Foreign => {
            c.experiment_meta = MetaExperiment::Append;
            c.experiment_entries = vec![0x0020_28C6];
            c.experiment_meta_copies = 8;
            c.trace_audio_chain = true;
            c.trace_awc = true;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
        }
        Preset::Audio => {
            c.trace_audio_chain = true;
            c.trace_awc = true;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
        }
        // No metadata write: only the AWC filename/bank trace. This is the
        // profile that answers "what file does the streamer ask for?".
        Preset::Awc => {
            c.trace_audio_chain = false;
            c.trace_awc = true;
            c.trace_awc_paths = false;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
        }
        // Fast write test: every Flash FM AWC request becomes Fame is a Gun.
        // Tune to Flash and the current/next preloaded segment should be the
        // other song; no file is written. Explicit redirect keys override it.
        Preset::Redirect => {
            c.trace_audio_chain = false;
            c.trace_awc = true;
            c.trace_awc_paths = false;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
            c.redirect_awc = true;
            // No trailing backslash: Flash also uses `flash_fm_unlockables\`
            // for bonus tracks, and the old prefix silently skipped it.
            c.redirect_awc_from = "Core.RadioStation.flash_fm".into();
            c.redirect_awc_to = "Core.RadioStation.flash_fm\\fame_is_a_gun".into();
            // The donated file still carries Fame's channel id; the title looks
            // the song up by the requested name's id, so rewrite it in memory.
            c.patch_awc_id = true;
            c.trace_awc_paths = true;
        }
        // No write. On the first radio stream open, try to open the probe DLL
        // through the title's device layer under several path forms; the one
        // that returns a real size names the loose-file prefix for the mods
        // folder.
        Preset::HostProbe => {
            c.trace_awc = true;
            c.trace_awc_paths = false;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
            c.probe_host_paths = true;
        }
        // Redirect Flash to Fame, but open the AWC from a loose file under the
        // mods folder. The parser hook still rewrites the id per song, so the
        // file can be a stock copy.
        Preset::Serve => {
            c.trace_awc = true;
            c.trace_awc_paths = false;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = true;
            c.redirect_awc = true;
            c.redirect_awc_from = "Core.RadioStation.flash_fm".into();
            c.redirect_awc_to = "Core.RadioStation.flash_fm\\fame_is_a_gun".into();
            c.patch_awc_id = true;
            c.serve_awc = true;
        }
        // No write. Dump the station metadata and trace the full lookup chain
        // (entry hash -> config key -> kind-1C slot -> name id -> name string),
        // so synthetic pool entries can be built offline from one run.
        Preset::Map => {
            c.dump_on_start = true;
            c.trace_add_track = true;
            c.trace_track_lookup = true;
            c.trace_lookups = true;
            c.trace_update = true;
            c.trace_awc = true;
            c.trace_awc_paths = false;
        }
        // Read-only config probe: no station changes, just find the decoded
        // family-86/166 buffers and report their addresses and ownership.
        Preset::Config => {
            c.experiment_meta = MetaExperiment::Off;
            c.serve_playlist = false;
            c.serve_awc = false;
            c.redirect_awc = false;
            c.patch_awc_id = false;
            c.dump_on_start = false;
            c.trace_add_track = false;
            c.trace_update = false;
            c.trace_update_all = false;
            c.trace_track_lookup = false;
            c.trace_lookups = false;
            c.trace_submixes = false;
            c.trace_audio_chain = false;
            c.trace_awc = false;
            c.trace_awc_paths = false;
            c.trace_awc_all = false;
            c.scan_configs = true;
            c.trace_config_reads = true;
            c.trace_config_tables = true;
        }
        // Production path: append foreign single-song donors to Flash FM and
        // serve the matching loose AWC whenever one is scheduled. No stock song
        // is replaced: the donor plays natively on its own station, and the
        // redirect is gated to the target station.
        Preset::Custom => {
            c.experiment_meta = MetaExperiment::Append;
            c.experiment_entries.clear();
            c.experiment_entries_file = "donors.txt".into();
            c.experiment_meta_copies = 1;
            c.serve_playlist = true;
            // Serve any donor folder except Flash's own stock folder, so the
            // list can use carriers from any station. Unlockables live in
            // `flash_fm_unlockables`, which the trailing separator keeps out.
            c.serve_playlist_leaf.clear();
            c.serve_playlist_match.clear();
            c.serve_playlist_exclude = "core.radiostation.flash_fm\\".into();
            // Every per-leaf file already declares the right channel id.
            c.patch_awc_id = false;
            c.trace_awc = true;
            c.trace_awc_paths = false;
            c.dump_on_start = false;
            c.trace_add_track = true;
            c.trace_update = true;
            c.trace_lookups = false;
        }
        // Clean custom songs: install the family-86 tail records and rows into
        // the live category table, then append their wrapper handles to Flash
        // FM's metadata. No donor carrier and no stock song replacement.
        Preset::Library => {
            c.library_enable = true;
            c.library_station = 0x8929_0E4E;
            c.serve_playlist = true;
            c.serve_playlist_leaf.clear();
            c.serve_playlist_match.clear();
            c.serve_playlist_exclude.clear();
            // Bank leaves are unique (`songN`); serve them from any request
            // path so preloading works before the player tunes in.
            c.serve_playlist_station = 0;
            c.trace_awc = false;
            c.trace_add_track = false;
            c.trace_update = false;
            c.dump_on_start = false;
        }
    }
}

/// Read a donor file. Each non-comment line starts with `0x<handle>`; the
/// optional second word is the bank leaf used by the playlist generator.
fn read_entry_file(path: &Path) -> Vec<u32> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .map(|token| token.trim_start_matches("0x").trim_start_matches("0X"))
        .filter_map(|token| u32::from_str_radix(token, 16).ok())
        // A program may span several leaves, so donors.txt repeats its handle.
        // Append each handle once; the playlist build still sees every leaf.
        .filter(|handle| seen.insert(*handle))
        .take(512)
        .collect()
}

/// Read `<slot-hash-hex> <bank-leaf>` rows used to recognize donor playback.
fn read_slot_file(path: &Path) -> Vec<(u32, String)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let key = parts.next()?;
            let leaf = parts.next()?;
            let key = key.trim_start_matches("0x").trim_start_matches("0X");
            let key = u32::from_str_radix(key, 16).ok()?;
            Some((key, leaf.to_string()))
        })
        .take(512)
        .collect()
}

fn read_leaf_file(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .map(|line| line.to_ascii_lowercase())
        .take(4096)
        .collect()
}

fn load_config() -> Config {
    let mut c = Config::default();
    let Some(path) = SELF_PATH.get() else {
        return c;
    };
    let ini = path.with_file_name("extended-radios.ini");
    let Ok(text) = std::fs::read_to_string(&ini) else {
        INI_STATE.store(2, Relaxed);
        return c;
    };
    INI_STATE.store(1, Relaxed);
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    for line in text.lines() {
        let line = line.split(';').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=') {
            pairs.push((k.trim(), v.trim()));
        }
    }
    // `preset` is applied first so explicit keys below act as overrides.
    for (k, v) in &pairs {
        if *k == "preset" {
            c.preset = match v.to_ascii_lowercase().as_str() {
                "copy" => Preset::Copy,
                "append" => Preset::Append,
                "foreign" => Preset::Foreign,
                "audio" => Preset::Audio,
                "awc" => Preset::Awc,
                "redirect" => Preset::Redirect,
                "hostprobe" => Preset::HostProbe,
                "serve" => Preset::Serve,
                "map" => Preset::Map,
                "custom" => Preset::Custom,
                "library" => Preset::Library,
                "config" | "configscan" => Preset::Config,
                _ => Preset::Off,
            };
            apply_preset(&mut c);
        }
    }
    for (k, v) in &pairs {
        let k = *k;
        let v = *v;
        if k == "preset" {
            continue;
        }
        let on = v.eq_ignore_ascii_case("on") || v == "1" || v.eq_ignore_ascii_case("true");
        let off = v.eq_ignore_ascii_case("off") || v == "0" || v.eq_ignore_ascii_case("false");
        match k {
            "dump_on_start" if on => c.dump_on_start = true,
            "dump_on_start" if off => c.dump_on_start = false,
            "dump_post_init" if on => c.dump_post_init = true,
            "dump_post_init" if off => c.dump_post_init = false,
            "trace_source_station" => c.trace_source_station = v.to_string(),
            "trace_add_track" if on => c.trace_add_track = true,
            "trace_add_track" if off => c.trace_add_track = false,
            "trace_update" if on => c.trace_update = true,
            "trace_update" if off => c.trace_update = false,
            "trace_update_all" if on => c.trace_update_all = true,
            "trace_update_all" if off => c.trace_update_all = false,
            "trace_track_lookup" if on => c.trace_track_lookup = true,
            "trace_track_lookup" if off => c.trace_track_lookup = false,
            "trace_lookups" if on => c.trace_lookups = true,
            "trace_lookups" if off => c.trace_lookups = false,
            "trace_submixes" if on => c.trace_submixes = true,
            "trace_submixes" if off => c.trace_submixes = false,
            "trace_voice" if on => c.trace_voice = true,
            "trace_voice" if off => c.trace_voice = false,
            "trace_audio_chain" if on => c.trace_audio_chain = true,
            "trace_audio_chain" if off => c.trace_audio_chain = false,
            "trace_sched" if on => c.trace_sched = true,
            "trace_sched" if off => c.trace_sched = false,
            "trace_awc" if on => c.trace_awc = true,
            "trace_awc" if off => c.trace_awc = false,
            "trace_awc_paths" if on => c.trace_awc_paths = true,
            "trace_awc_paths" if off => c.trace_awc_paths = false,
            "trace_awc_all" if on => c.trace_awc_all = true,
            "trace_awc_all" if off => c.trace_awc_all = false,
            "player_poll_ms" => c.player_poll_ms = v.parse().unwrap_or(c.player_poll_ms),
            "heartbeat_seconds" => c.heartbeat_seconds = v.parse().unwrap_or(c.heartbeat_seconds),
            "experiment_meta_entries" => {
                c.experiment_entries = v
                    .split(|ch: char| ch == ',' || ch.is_whitespace())
                    .map(|t| t.trim().trim_start_matches("0x").trim_start_matches("0X"))
                    .filter(|t| !t.is_empty())
                    .filter_map(|t| u32::from_str_radix(t, 16).ok())
                    .take(64)
                    .collect();
            }
            "experiment_meta_entries_file" => c.experiment_entries_file = v.to_string(),
            "experiment_meta_keep_native" if on => c.experiment_meta_keep_native = true,
            "experiment_meta_keep_native" if off => c.experiment_meta_keep_native = false,
            "experiment_meta_copies" => c.experiment_meta_copies = v.parse().unwrap_or(1).min(64),
            "experiment_meta" => {
                c.experiment_meta = if v.eq_ignore_ascii_case("copy") {
                    MetaExperiment::Copy
                } else if v.eq_ignore_ascii_case("append") {
                    MetaExperiment::Append
                } else {
                    MetaExperiment::Off
                };
            }
            "redump_seconds" => c.redump_seconds = v.parse().unwrap_or(0),
            "max_lines" => c.max_lines = v.parse().unwrap_or(c.max_lines),
            "redirect_awc" if on => c.redirect_awc = true,
            "redirect_awc" if off => c.redirect_awc = false,
            "redirect_awc_from" => c.redirect_awc_from = v.to_string(),
            "redirect_awc_to" => c.redirect_awc_to = v.to_string(),
            "patch_awc_id" if on => c.patch_awc_id = true,
            "patch_awc_id" if off => c.patch_awc_id = false,
            "probe_host_paths" if on => c.probe_host_paths = true,
            "probe_host_paths" if off => c.probe_host_paths = false,
            "serve_awc" if on => c.serve_awc = true,
            "serve_awc" if off => c.serve_awc = false,
            "serve_awc_path" => c.serve_awc_path = v.to_string(),
            "serve_playlist" if on => c.serve_playlist = true,
            "serve_playlist" if off => c.serve_playlist = false,
            "playlist_relative" if on => c.playlist_relative = true,
            "playlist_relative" if off => c.playlist_relative = false,
            "serve_playlist_dir" => c.serve_playlist_dir = v.to_string(),
            "serve_playlist_leaf" => c.serve_playlist_leaf = v.to_string(),
            "serve_playlist_match" => c.serve_playlist_match = v.to_string(),
            "serve_playlist_exclude" => c.serve_playlist_exclude = v.to_string(),
            "serve_playlist_folder" => c.serve_playlist_folder = v.to_string(),
            "scan_configs" if on => c.scan_configs = true,
            "scan_configs" if off => c.scan_configs = false,
            "trace_config_reads" if on => c.trace_config_reads = true,
            "trace_config_reads" if off => c.trace_config_reads = false,
            "trace_config_tables" if on => c.trace_config_tables = true,
            "trace_config_tables" if off => c.trace_config_tables = false,
            "scan_configs_at" => {
                c.scan_configs_at = v
                    .split(|ch: char| ch == ',' || ch.is_whitespace())
                    .filter_map(|t| t.trim().parse::<u64>().ok())
                    .take(16)
                    .collect();
            }
            "serve_playlist_station" => {
                let t = v.trim_start_matches("0x").trim_start_matches("0X");
                if let Ok(x) = u32::from_str_radix(t, 16) {
                    c.serve_playlist_station = x;
                }
            }
            "custom_donor" => {
                let t = v.trim_start_matches("0x").trim_start_matches("0X");
                if let Ok(x) = u32::from_str_radix(t, 16) {
                    c.custom_donor = x;
                    if c.preset == Preset::Custom {
                        c.experiment_entries = vec![x];
                    }
                }
            }
            "library_enable" if on => c.library_enable = true,
            "library_enable" if off => c.library_enable = false,
            "library_path" => c.library_path = v.to_string(),
            "library_dir" => c.library_dir = v.to_string(),
            "library_awc_dir" => c.library_awc_dir = v.to_string(),
            "library_dry_run" if on => c.library_dry_run = true,
            "library_dry_run" if off => c.library_dry_run = false,
            "library_reconcile" if on => c.library_reconcile = true,
            "library_reconcile" if off => c.library_reconcile = false,
            "library_reconcile_seconds" => {
                c.library_reconcile_seconds = v.parse::<u64>().unwrap_or(c.library_reconcile_seconds).max(1)
            }
            "marker_bank_write" if on => c.marker_bank_write = true,
            "marker_bank_write" if off => c.marker_bank_write = false,
            "ui_custom_song_marker" if on => c.ui_custom_song_marker = true,
            "ui_custom_song_marker" if off => c.ui_custom_song_marker = false,
            "ui_custom_song_prefix" => c.ui_custom_song_prefix = v.to_string(),
            "library_station" => {
                let t = v.trim_start_matches("0x").trim_start_matches("0X");
                if let Ok(x) = u32::from_str_radix(t, 16) {
                    c.library_station = x;
                }
            }
            _ => {}
        }
    }
    if c.library_enable {
        let parent = SELF_PATH.get().and_then(|p| p.parent());
        let path_explicit = !c.library_path.is_empty();
        let dir_explicit = !c.library_dir.is_empty();
        if !path_explicit && !dir_explicit {
            let root = parent
                .map(|p| p.join("extended-radios"))
                .unwrap_or_default();
            // Prefer the per-station folder layout when it exists; otherwise
            // use the legacy single-file path so old bundles keep working.
            if !root.is_empty() && Path::new(&root).is_dir() {
                c.library_dir = root.display().to_string();
            } else {
                c.library_path = parent
                    .map(|p| p.join("extended-radios").join("library.bin"))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
            }
        }
        if c.library_awc_dir.is_empty() {
            c.library_awc_dir = parent
                .map(|p| p.join("extended-radios"))
                .map(|p| p.display().to_string())
                .unwrap_or_default();
        }
        // One loose `<leaf>.awc` per song, served by the existing device hook.
        // Leave the station filter at 0: the custom leaves are unique, and
        // preloading happens before the player is tuned.
        if c.serve_playlist && c.serve_playlist_dir.is_empty() {
            c.serve_playlist_dir = c.library_awc_dir.clone();
        }
    }
    if c.serve_playlist {
        if c.serve_playlist_dir.is_empty() {
            if let Some(self_path) = SELF_PATH.get() {
                if let Some(parent) = self_path.parent() {
                    let nested = parent
                        .join("extended-radios")
                        .join(&c.serve_playlist_folder);
                    let flat = parent.join(&c.serve_playlist_folder);
                    c.serve_playlist_dir = if nested.is_dir() { nested } else { flat }
                        .display()
                        .to_string();
                }
            }
        }
        let count = crate::radio::playlist_count(&c.serve_playlist_dir);
        if count == 0 {
            // No files yet: do not modify the station at all.
            c.experiment_meta = MetaExperiment::Off;
        }
        if c.experiment_entries.is_empty() && !c.experiment_entries_file.is_empty() {
            let file = Path::new(&c.experiment_entries_file);
            let file = if file.is_absolute() {
                file.to_path_buf()
            } else {
                Path::new(&c.serve_playlist_dir).join(file)
            };
            c.experiment_entries = read_entry_file(&file);
        }
        c.donor_slots = read_slot_file(&Path::new(&c.serve_playlist_dir).join("donor_slots.txt"));
        c.donor_leaves =
            read_leaf_file(&Path::new(&c.serve_playlist_dir).join("leaves.txt"));
        if c.preset == Preset::Custom && c.experiment_entries.is_empty() {
            // An empty/missing donor file must not fall back to appending
            // copies of a stock entry.
            c.experiment_meta = MetaExperiment::Off;
        }
    }
    c
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    module: HMODULE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
        unsafe { DisableThreadLibraryCalls(module) };
        let path = title::module_path(module);
        let _ = SELF_PATH.set(path);
        // The thread starts once the loader lock is released.
        unsafe {
            CreateThread(
                std::ptr::null(),
                0,
                Some(worker),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
        }
    }
    TRUE
}

unsafe extern "system" fn worker(_: *mut c_void) -> u32 {
    let config = load_config();
    let _ = CONFIG.set(config.clone());

    if let Some(path) = SELF_PATH.get() {
        let file = path.with_file_name("extended-radios.log");
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&file);
    }
    log(&format!(
        "Extended Radios {VERSION} loaded (pid {}); ini={} ({}) preset={:?} experiment_meta={:?}; config dump_on_start={} add_track={} update={} update_all={} lookup={} lookups={} submixes={} voice={} audio_chain={} sched={} awc={} awc_paths={} awc_all={} patch_id={} host_probe={} serve={} poll={}ms heartbeat={}s redump={}s post_init={} source_filter=\"{}\" donor_slots={} donor_leaves={}",
        unsafe { GetCurrentProcessId() },
        SELF_PATH
            .get()
            .map(|p| p.with_file_name("extended-radios.ini").display().to_string())
            .unwrap_or_else(|| "?".into()),
        match INI_STATE.load(Relaxed) {
            1 => "read",
            2 => "not found, using defaults",
            _ => "not checked",
        },
        config.preset,
        config.experiment_meta,
        config.dump_on_start,
        config.trace_add_track,
        config.trace_update,
        config.trace_update_all,
        config.trace_track_lookup,
        config.trace_lookups,
        config.trace_submixes,
        config.trace_voice,
        config.trace_audio_chain,
        config.trace_sched,
        config.trace_awc,
        config.trace_awc_paths,
        config.trace_awc_all,
        config.patch_awc_id,
        config.probe_host_paths,
        config.serve_awc,
        config.player_poll_ms,
        config.heartbeat_seconds,
        config.redump_seconds,
        config.dump_post_init,
        config.trace_source_station,
        config.donor_slots.len(),
        config.donor_leaves.len(),
    ));
    if config.scan_configs {
        log(&format!(
            "[config] armed: read-only family-86/166 memory scan at {:?}s",
            config.scan_configs_at
        ));
    }
    if config.serve_playlist {
        log(&format!(
            "playlist: dir=\"{}\" station=0x{:08x} leaf=\"{}\" match=\"{}\" exclude=\"{}\" files={} donors={} donors_file=\"{}\" relative={}",
            config.serve_playlist_dir,
            config.serve_playlist_station,
            config.serve_playlist_leaf,
            config.serve_playlist_match,
            config.serve_playlist_exclude,
            radio::playlist_count(&config.serve_playlist_dir),
            config.experiment_entries.len(),
            config.experiment_entries_file,
            config.playlist_relative,
        ));
        if config.preset == Preset::Custom && config.experiment_entries.is_empty() {
            log("playlist: no donor handles loaded (check donors.txt); metadata append is disabled");
        }
    }
    if config.library_enable {
        log(&format!(
            "library: dir=\"{}\" path=\"{}\" awc_dir=\"{}\" dry_run={} reconcile={} reconcile_seconds={}",
            config.library_dir, config.library_path, config.library_awc_dir,
            config.library_dry_run, config.library_reconcile,
            config.library_reconcile_seconds,
        ));
    }
    if config.redirect_awc {
        log(&format!(
            "[experiment] redirect armed: AWC name containing \"{}\" -> \"{}\"",
            config.redirect_awc_from, config.redirect_awc_to
        ));
    }
    if config.experiment_meta != MetaExperiment::Off {
        log(&format!(
            "[experiment] armed: {:?} Flash FM's metadata during its init \
             (the lookup table is preserved; nothing is written in place); entries={} copies={}",
            config.experiment_meta,
            if config.experiment_entries.is_empty() {
                "4 x entry[0]".to_string()
            } else {
                config
                    .experiment_entries
                    .iter()
                    .map(|h| format!("0x{h:08x}"))
                    .collect::<Vec<_>>()
                    .join(",")
            },
            config.experiment_meta_copies,
        ));
    }

    // The runtime maps the title some time after the DLL loads.
    let mut title = 0usize;
    for _ in 0..1200 {
        if let Some(base) = unsafe { title::find_title() } {
            title = base;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if title == 0 {
        log("title NOT found within five minutes (another title build?): probe stays read-only and idle");
        return 0;
    }
    BASE.store(title, Relaxed);
    log(&format!(
        "title found at 0x{title:X}; expected game_scarlett_master.exe 1.0.2.1 (timestamp 0x{:08X}, image 0x{:X})",
        title::TITLE_TIMESTAMP, title::TITLE_SIZE_OF_IMAGE
    ));

    // The title can be mapped before its code pages are decrypted/ready, and a
    // packed copy may carry the same PE header. Retry until the validated image
    // yields at least one hook; a partial install is accepted as-is.
    let mut installed = 0usize;
    let mut last_line = String::new();
    for attempt in 0..60usize {
        let line = match radio::install(title) {
            Ok(line) => line,
            Err(e) => format!("error: {e}"),
        };
        let count = line
            .split_whitespace()
            .next()
            .and_then(|word| word.parse::<usize>().ok())
            .unwrap_or(0);
        if attempt == 0 || line != last_line {
            log(&format!("[install] attempt {attempt}: {line}"));
        }
        last_line = line;
        if count > 0 {
            installed = count;
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
        if let Some(base) = unsafe { title::find_title() } {
            if base != title {
                title = base;
                BASE.store(title, Relaxed);
                log(&format!("[install] title image moved to 0x{title:X}"));
            }
        }
    }
    if installed == 0 {
        log("radio hooks still not installed after retries; probe stays idle");
        return 0;
    }

    config_scan::start();
    config_probe::start_tables();
    library::start();

    if config.dump_on_start {
        radio::dump_manager_once(title);
    }

    let mut last_manager_try = Instant::now();
    let mut last_poll = Instant::now();
    let mut last_heartbeat = Instant::now();
    let mut last_redump = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let now = Instant::now();

        if config.player_poll_ms > 0
            && now.duration_since(last_poll) >= Duration::from_millis(config.player_poll_ms)
        {
            last_poll = now;
            radio::poll_player(title);
        }

        // The manager pointer appears a few seconds in; keep trying until the
        // first successful walk, then never repeat unless redump_seconds is set.
        if config.dump_on_start
            && radio::last_manager() == 0
            && now.duration_since(last_manager_try) >= Duration::from_secs(2)
        {
            last_manager_try = now;
            radio::dump_manager_once(title);
        }

        if config.heartbeat_seconds > 0
            && now.duration_since(last_heartbeat) >= Duration::from_secs(config.heartbeat_seconds)
        {
            last_heartbeat = now;
            log(&radio::heartbeat(title));
        }

        if config.redump_seconds > 0
            && now.duration_since(last_redump) >= Duration::from_secs(config.redump_seconds)
        {
            last_redump = now;
            radio::dump_manager(title);
        }
    }
}
