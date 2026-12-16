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
use std::ffi::CString;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::hook::{
    hook_entry, hook_entry_call, hook_entry_call_body, redirect_call, tail_call_chain, write_live,
    Patch, Regs,
};
use crate::mem;
use crate::{log, CONFIG};

// ---- RVAs from the preferred base 0x140000000 (Xbox 1.0.2.1) ----
pub const RVA_STATION_MGR: usize = 0x0AB5_CDF8;
pub const RVA_RADIO_AUDIO_ENTITY: usize = 0x0AA2_82E0;
pub const RVA_INIT_STATIONS: usize = 0x01DF_F060;
pub const RVA_STATION_INIT: usize = 0x0242_ECB0;
pub const RVA_STATION_UPDATE: usize = 0x050E_55F0;
pub const RVA_ADD_TRACK: usize = 0x014D_88E0;
/// `audRadioStation::AddTrack` ends here: `register(station, kind1C_record)`.
/// Key `[record+8]` is the registry node key; called once per accepted entry.
pub const RVA_REGISTER_TRACK: usize = 0x0133_AC30;
pub const RVA_SET_OUTPUT_VOLUMES: usize = 0x04EE_DE30;
/// Per-sound stream state machine (`rcx` = the 0xB0 sound object; `[+0xC]` is
/// its state: 1 start, 2 playing, 3 stopping, 4 done). The station-switch
/// jumpback capture point: a re-prime here moves a sound back to state 1 or
/// rewinds its block pointer.
pub const RVA_SOUND_STATE: usize = 0x04F9_9710;
pub const RVA_LOOKUP_RECORD: usize = 0x04DD_3550;
/// `(hash, &key)`: group/entry hash -> config record key.
pub const RVA_LOOKUP_HASH: usize = 0x04DD_3330;
/// Internals of `0x144DD3330`: `(handle, &{u32,u32,u16}) -> bool` resolves a
/// packed handle through the config manager's 10-byte entry table.
pub const RVA_RESOLVE_HANDLE: usize = 0x04E6_6290;
/// `(index) -> manager *`: `2` is the audio-config manager.
pub const RVA_GET_MANAGER: usize = 0x04DD_B100;
/// `(id) -> const char *name`: the streamer's bank-name lookup.
pub const RVA_NAME_BY_ID: usize = 0x0004_8D80;
/// Public entry: a five-byte `jmp 0x48D80`; patched so custom name ids can be
/// served without touching the stock name pool.
pub const RVA_NAME_BY_ID_PUBLIC: usize = 0x0004_8A40;
/// Station-set/venue root membership test: `(stock root, live candidate root)`.
/// Station objects cache the stock family-86 pointer; config lookups after the
/// library clones resolve the same record inside the live clone. This compares
/// raw pointers through the manager's pointer-keyed map (`manager+0xc90`), so
/// the two coordinate spaces must be normalized when a clone is installed.
pub const RVA_VENUE_ROOT_MATCH: usize = 0x07AF_9A0;
/// `(manager, metadata_record_ptr) -> audRadioStation *`: linear scan of the
/// manager's station array comparing `station+0x360` (the stock metadata
/// pointer cached at Init) with the resolved metadata record pointer. After
/// the family-86 clone, callers resolve the record inside the live clone, so
/// the metadata pointer needs the same normalization as the station root.
pub const RVA_STATION_BY_METADATA: usize = 0x053C_F6B0;
/// The `call 0x144DD3550` inside `AddTrack`; wrapping it captures the kind-15
/// slot record the group key resolves to.
pub const RVA_ADD_TRACK_SLOT_CALL: usize = 0x014D_8929;
/// The per-sound stream builder; `rcx` is a 0xB0-byte object whose `+4` is the
/// name id the AWC path is built from.
pub const RVA_STREAM_SOUND: usize = 0x00FC_1B0;
/// Runtime stream-definition table: `{base, ...}` at +0x9AB80F8 and a u16 count
/// at +0x9AB8100 (see `0x144F99660`). Entries are 0xB0 bytes.
pub const RVA_STREAM_TABLE: usize = 0x09AB_80F8;
pub const RVA_STREAM_COUNT: usize = 0x09AB_8100;
/// `call 0xFC120` inside the sound state machine (`0x4F99773`): picks a free
/// voice/event slot for the sound and returns false when none is available.
pub const RVA_SOUND_VOICE_ALLOC_CALL: usize = 0x04F9_9773;
/// Lock-free free-slot ring used by `0xFC120`: capacity, head and tail counters.
/// `head == tail` makes the allocator return false without calling `0xFC1B0`.
pub const RVA_SOUND_VOICE_QUEUE_CAP: usize = 0x09AB_8170;
pub const RVA_SOUND_VOICE_QUEUE_HEAD: usize = 0x09AB_8174;
pub const RVA_SOUND_VOICE_QUEUE_TAIL: usize = 0x09AB_8178;
/// `0x43B23B0(bank, event)`: turns an event time (`event+0x18`) into the AWC
/// block index and registers the block sound(s). For custom streams the
/// upstream timebase fallback can supply the full track duration instead of
/// the playback position, selecting only the final block.
pub const RVA_STREAM_BLOCK_SCHEDULE: usize = 0x043B_23B0;

static LOOKUP_TYPED_ORIG: AtomicUsize = AtomicUsize::new(0);
static SOUND_VOICE_ALLOC_ORIG: AtomicUsize = AtomicUsize::new(0);

type TypedLookupFn = unsafe extern "C" fn(usize, u32, u32) -> usize;

/// Tail wrapper for `AddTrack`'s `0x144DD3550(config, key, 0x1C)`: dump the
/// returned kind-15 record so its fields can be matched to the streamer's name
/// id. Diagnostic only; returns the original pointer untouched.
unsafe extern "C" fn log_slot_record(config: usize, key: u32, kind: u32) -> usize {
    let orig = LOOKUP_TYPED_ORIG.load(Ordering::Relaxed);
    if orig == 0 {
        return 0;
    }
    let f: TypedLookupFn = unsafe { std::mem::transmute(orig) };
    let ret = unsafe { f(config, key, kind) };
    if CONFIG.get().is_some_and(|c| c.trace_lookups) && ret > 0x10000 {
        log(&format!(
            "[slotrec] key=0x{key:08x} kind=0x{kind:x} ret=0x{ret:x} bytes={}",
            read_hex(ret, 0x40)
        ));
    }
    ret
}
/// `audRadioStationManager::GetPlayerRadioStation`: rcx = manager, returns the
/// station object the local player is tuned to (0 when on foot / radio off).
/// 0x00127200 + mov 0x1c0(rax),rax after the manager lookup.
pub const RVA_GET_PLAYER_STATION: usize = 0x0012_7200;
/// `GetCurrentStationHash`: writes the player's station hash through rcx.
pub const RVA_GET_STATION_HASH: usize = 0x04C0_7EE0;
/// `GetTimePlayed(hash) -> f32`; `GetTimeRemaining(hash) -> f32`.
pub const RVA_GET_TIME_PLAYED: usize = 0x04C0_8E80;
pub const RVA_GET_TIME_REMAINING: usize = 0x04C0_8ED0;
pub const RVA_GET_TRACK_DURATION: usize = 0x04C0_8F70;
/// Picks the station's active program/segment from the vector at
/// `station+0x18` (count at `station+0x14`). `GetTimePlayed`,
/// `GetTrackDuration` and `GetTrackDuration`'s `+0x2F8` read all operate on
/// the returned object, not on the station object itself.
pub const RVA_GET_ACTIVE_PROGRAM: usize = 0x0510_3000;
/// Formats the AWC filename: `sprintf_s(out, 0x100, "%s%s.awc", dir, name)`.
/// `r8` is the stored bank name read from the audio-config kind-12 record.
/// Called from the wave-pack loaders, so this is the live AWC request point.
pub const RVA_BUILD_AWC_NAME: usize = 0x0048_BA0;
/// Resolves a formatted virtual path against the mounted devices (35 call
/// sites; a general file finder). Only traced with `trace_awc_paths=on`.
pub const RVA_FIND_FILE: usize = 0x0048_C90;
/// Return point of the AWC loader's call to the device finder:
/// `call 0x48C90; test rax,rax; je ...; mov rcx,[rax]; mov rdx,[rax+8]`.
/// At this instruction `rax` is the resolved file record `{object, size}` that
/// the loader hands to the wave-pack vtable, so patching here runs before the
/// AWC is parsed. The replaced bytes are plain `mov`s (no relative branch), so
/// they can be replayed from the hook thunk.
pub const RVA_AWC_LOADED: usize = 0x0048_88A;
/// The streaming bank reader opens `<dir><bank>.awc` here (`call 0x142A89670`)
/// with the built path in `rdx`, a status-out in `rcx`, and a data-out in `r8`.
/// This is the caller the live `[awc] bank=... caller=RVA 0xfc226` lines name.
pub const RVA_AWC_STREAM_OPEN_CALL: usize = 0x00FC_242;
pub const RVA_DEVICE_OPEN: usize = 0x02A8_9670;
/// Generic resource-header parser. For an `ADAT` file the caller passes a
/// pointer to a slot whose first qword is the loaded buffer (`mov rdi,[rcx]`).
/// This runs before the stream/channel table is walked, so it is the last point
/// where the id inside the file can be changed. Radio bank loader: `0x10FF10`.
pub const RVA_ADAT_PARSE: usize = 0x0011_07C0;
/// Scheduler: expand the chosen kind-1C group's wrapper vector into 24-byte
/// slot candidates.
pub const RVA_SCHED_EXPAND: usize = 0x0245_F090;
/// Scheduler: weighted draw over the slot candidates. `r9` is the candidate
/// vector `{cap, count, data}`.
pub const RVA_SCHED_DRAW: usize = 0x0114_0970;
/// Draw-time "slot already played" check; returns bool.
pub const RVA_SCHED_SLOT_HISTORY: usize = 0x0114_0BB0;
/// Draw-time "bank identity recently played" check; returns bool.
pub const RVA_SCHED_BANK_HISTORY: usize = 0x0114_0C40;
/// The two calls inside `0x1140970`.
pub const RVA_SCHED_SLOT_HISTORY_CALL: usize = 0x0114_0A4E;
pub const RVA_SCHED_BANK_HISTORY_CALL: usize = 0x0114_0AA9;
/// Track marker parser (`0x18718E0`): reads `[track+0x318]->+0x48` and walks
/// the AWC `0xBD` records into the mood/beat timelines. Diagnostic entry hook.
pub const RVA_MARKER_PARSE: usize = 0x0187_18E0;
/// The marker parser resolves `joaat("markers")` from a type-8 audio metadata
/// record, not from the AWC `0xBD` chunk directly (the live loose-AWC path
/// bypasses the ADAT parser). These helpers reproduce its first steps so the
/// log can show why a custom track takes the early-out at `0x1871C09`.
pub const RVA_TRACK_HANDLE_KEY: usize = 0x04DD_3330;
pub const RVA_METADATA_OBJECT: usize = 0x00E1_0050;
pub const RVA_OBJECT_BY_KEY: usize = 0x08EC_090;
/// `0x144ED7230(raw_type8, out) -> parsed cursor`: the same parser the marker
/// prelude runs before reading the marker-bank index at `cursor+4`.
pub const RVA_METADATA_PARSE: usize = 0x04ED_7230;
pub const RVA_MARKER_REF: usize = 0x04FF_FA90;
pub const RVA_MARKER_CHILD: usize = 0x012D_8280;
pub const RVA_MARKER_TIMEBASE: usize = 0x04F1_3090;
/// Compiled metadata bank registry: `[0x14A9246E8 + slot*0x868]`, where the
/// slot is the signed `u16` at `marker+0xB4`. Each bank's `+0x08` is its data
/// block. `0x141F133F0(block+0x30, index)` returns the 8-byte child records for
/// one stream id; the tag byte is the low byte of the requested hash (`0xBD`
/// for markers, `0x76` for format/timebase).
pub const RVA_METADATA_BANK_TABLE: usize = 0x0A92_46E8;
pub const RVA_METADATA_CHILD_RECORDS: usize = 0x04F1_33F0;
pub const RVA_METADATA_CHILD_SELECT: usize = 0x04F1_3310;
pub const METADATA_BANK_STRIDE: usize = 0x868;
/// `0x141F745B0(&vector, capacity)`: grows an 8-byte-element vector. The beat
/// timeline lives at `program+0xC8` as `{capacity, count, data}` and the native
/// `BEAT` handler uses exactly this helper, so the detour can append sections
/// through the title's own allocator.
pub const RVA_VECTOR_GROW8: usize = 0x01F7_45B0;
const ENTRY_MARKER_PARSE: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];

type GetPlayerStationFn = unsafe extern "C" fn(usize) -> usize;
type GetTimeFn = unsafe extern "C" fn(u32) -> f32;
type GetActiveProgramFn = unsafe extern "C" fn(usize) -> usize;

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
const ENTRY_REGISTER_TRACK: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28,
];
const ENTRY_SET_OUTPUT_VOLUMES: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38,
];
const ENTRY_LOOKUP_RECORD: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
const ENTRY_SCHED_EXPAND: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x53];
const ENTRY_SCHED_DRAW: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56];
const ENTRY_LOOKUP_HASH: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x30];
const ENTRY_NAME_BY_ID: &[u8] = &[0x56, 0x48, 0x83, 0xEC, 0x20];
// `0x7AF9A0`: cmp rcx, rdx; je +0x1f (three-byte cmp + two-byte je).
const ENTRY_VENUE_ROOT_MATCH: &[u8] = &[0x48, 0x39, 0xD1, 0x74, 0x1F];
// `0x53CF6B0`: test rdx, rdx; je +0x2a.
const ENTRY_STATION_BY_METADATA: &[u8] = &[0x48, 0x85, 0xD2, 0x74, 0x2A];
const ENTRY_STREAM_SOUND: &[u8] = &[0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x50, 0x01, 0x00, 0x00];
// `0x4F99710`: push rsi; push rdi; sub rsp,0x28.
const ENTRY_SOUND_STATE: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x28];
// Both helpers start with the same prologue: push r15, r14, rsi, rdi, rbx.
const ENTRY_BUILD_AWC_NAME: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53];
// `mov rcx,[rax]; mov rdx,[rax+8]` at 0x4888A, right after the AWC load's
// finder call and its null check.
const ENTRY_AWC_LOADED: &[u8] = &[0x48, 0x8B, 0x08, 0x48, 0x8B, 0x50, 0x08];
// 0x1107C0: push r14; push rsi; push rdi; push rbp; push rbx; sub rsp,0x20.
const ENTRY_ADAT_PARSE: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20];
// `0x25ABC60`: push r15; push r14; push r12; ... (config-source presence toggle).
const ENTRY_CONFIG_SOURCE_TOGGLE: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54];
const RVA_CONFIG_SOURCE_TOGGLE: usize = 0x025A_BC60;
// `0x43B23B0`: push r15; push r14; push r13; push r12; ... (block scheduler).
const ENTRY_STREAM_BLOCK_SCHEDULE: &[u8] = &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54];

// `audRadioStation` offsets (verified against bbc-mods and this build's init/update code).
const STATION_META: usize = 0x360;
const STATION_PROGRAM_COUNT: usize = 0x14;
const STATION_PROGRAMS: usize = 0x18;
/// On the active program object, not on the station object.
const PROGRAM_CURRENT_TRACK: usize = 0x2F8;
const STATION_TRACK_MAP: usize = 0x3B8;
const STATION_TRACK_MAP_COUNT: usize = 0x3C0;
/// Track registry used by `AddTrack`: `[station+0x3D0]` is the bucket array,
/// `station+0x3D8` the bucket count, nodes are keyed by `kind1C+8`.
const STATION_REGISTRY: usize = 0x3D0;
const STATION_REGISTRY_COUNT: usize = 0x3D8;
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

/// `station -> (current track pointer, time the pointer last changed)`. The
/// elapsed time at the next change is the track's real airtime, including the
/// donor program's early cut, without calling into the title from the hook.
static LAST_TRACK: Mutex<Option<HashMap<usize, (usize, Instant)>>> = Mutex::new(None);
static SEEN_STATIONS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
static SEEN_TRACK_ADDS: Mutex<Option<HashSet<(usize, usize)>>> = Mutex::new(None);
static TRACK_HASHES: Mutex<Option<HashSet<(u32, u32)>>> = Mutex::new(None);
/// `submix id -> (last raw volume bits, last logged gain, last log time)`.
/// The raw 4-float matrix is rewritten every audio buffer (one non-zero lane),
/// so only material gain changes are logged, at most four times a second.
static SUBMIX_LAST: Mutex<Option<HashMap<u32, (u32, f32, Instant)>>> = Mutex::new(None);
static LAST_MANAGER: AtomicUsize = AtomicUsize::new(0);

/// The station object the local player is tuned to, refreshed by the worker.
static PLAYER_STATION: AtomicUsize = AtomicUsize::new(0);
static PLAYER_HASH: AtomicU32 = AtomicU32::new(0);
static PLAYER_PROGRAM: AtomicUsize = AtomicUsize::new(0);
static PLAYER_TRACK: AtomicUsize = AtomicUsize::new(0);
/// Live slot hash and playback position for the local player's current track.
/// Updated by the player poll; the custom block-time correction reads these
/// when the streamer supplies the bogus duration fallback as event time.
static PLAYER_SLOT: AtomicU32 = AtomicU32::new(0);
static PLAYER_POS_MS: AtomicU64 = AtomicU64::new(0);
/// Total times each hook ran, so the heartbeat can prove the hooks are alive
/// even when a quiet station produces no state change.
static HOOK_INIT_STATIONS: AtomicU64 = AtomicU64::new(0);
static HOOK_STATION_INIT: AtomicU64 = AtomicU64::new(0);
static HOOK_STATION_UPDATE: AtomicU64 = AtomicU64::new(0);
static HOOK_ADD_TRACK: AtomicU64 = AtomicU64::new(0);
static HOOK_REGISTER_TRACK: AtomicU64 = AtomicU64::new(0);
static SKIPPED_STATIONS: AtomicUsize = AtomicUsize::new(0);
static SEEN_REG_KEYS: Mutex<Option<HashSet<(usize, u32)>>> = Mutex::new(None);
static EXPERIMENT_DONE: AtomicUsize = AtomicUsize::new(0);
static EXPERIMENT_WAIT_LOGGED: AtomicUsize = AtomicUsize::new(0);
/// Bank names seen at the AWC filename builder. The title may ask repeatedly
/// for the same pack, so each distinct name is logged once (or until the cap).
static SEEN_AWC_NAMES: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static SEEN_AWC_PATHS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static HOOK_BUILD_AWC: AtomicU64 = AtomicU64::new(0);
static HOOK_FIND_FILE: AtomicU64 = AtomicU64::new(0);
/// Leaked C string handed to the AWC builder when a redirect matches. The
/// pointer is process-lifetime; the title may read it from any thread.
static REDIRECT_TO: AtomicUsize = AtomicUsize::new(0);
static SEEN_REDIRECTS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// Last name the AWC builder was asked for (before any redirect), used to
/// compute the channel id the title expects for that song.
static LAST_AWC_REQUEST: Mutex<Option<String>> = Mutex::new(None);
static HOOK_AWC_LOADED: AtomicU64 = AtomicU64::new(0);
static HOOK_AWC_STREAM: AtomicU64 = AtomicU64::new(0);
static SEEN_AWC_RECORDS: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
static SEEN_AWC_STREAMS: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static HOOK_ADAT_PARSE: AtomicU64 = AtomicU64::new(0);
static HOOK_MARKER_PARSE: AtomicU64 = AtomicU64::new(0);
static MARKER_PARSE_ORIG: AtomicUsize = AtomicUsize::new(0);
static VENUE_ROOT_MATCH_ORIG: AtomicUsize = AtomicUsize::new(0);
static STATION_BY_METADATA_ORIG: AtomicUsize = AtomicUsize::new(0);
static CONFIG_SOURCE_TOGGLE_ORIG: AtomicUsize = AtomicUsize::new(0);
static VENUE_MATCH_NORMALIZED: AtomicU64 = AtomicU64::new(0);
static VENUE_MATCH_SUCCEEDED: AtomicU64 = AtomicU64::new(0);
static METADATA_LOOKUP_NORMALIZED: AtomicU64 = AtomicU64::new(0);
static METADATA_LOOKUP_SUCCEEDED: AtomicU64 = AtomicU64::new(0);
static MARKER_INJECTED: AtomicU64 = AtomicU64::new(0);
static SEEN_ADAT_PARSE: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
/// `(hash, caller)` pairs already logged by the hash→key lookup.
static SEEN_LOOKUP_HASHES: Mutex<Option<HashSet<(u32, u64)>>> = Mutex::new(None);
/// `(id, caller)` pairs already logged by the name-by-id lookup.
static SEEN_NAME_IDS: Mutex<Option<HashSet<(u32, u64)>>> = Mutex::new(None);
/// Donor-handle lookups seen during playback, independent of the trace flags.
static SEEN_DONOR_LOOKUPS: Mutex<Option<HashSet<(u32, u64)>>> = Mutex::new(None);
/// One-shot post-Init track-map/registry dump.
static POST_INIT_DUMPED: AtomicUsize = AtomicUsize::new(0);

/// Flash FM's config record is 392 bytes (0x188). The first 0x124 bytes are the
/// header and the 19 entries; the remaining 0x64 bytes are **not slack**: they
/// are a serialized lookup table whose location is derived from the count.
/// `audRadioStation::AddTrack` reads the bucket count at `0x40 + 12*count`, so
/// writing entries there and bumping the count corrupts the table (probe 0.5.1
/// crashed with 0x80000003 doing exactly that).
const EXPERIMENT_STATION: u32 = 0x8929_0E4E;
const EXPERIMENT_RECORD_SIZE: usize = 0x188;
const EXPERIMENT_COUNT: usize = 19;
const EXPERIMENT_APPEND: usize = 4;

/// Where the serialized lookup table starts and what it contains. Everything is
/// relative to the metadata record; the table is read by `0xF3D620`.
struct MetaTables {
    used: usize,
    bucket_count: usize,
    chain_at: usize,
    chain_count: usize,
    end: usize,
}

fn meta_tables(meta: usize, count: usize, record_size: usize) -> Option<MetaTables> {
    let used = META_TRACKS.checked_add(count.checked_mul(META_TRACK_STRIDE)?)?;
    if used + 8 > record_size {
        return None;
    }
    let bucket_count = u32_at(meta + used)? as usize;
    if bucket_count > 64 {
        return None;
    }
    let chain_at = used + 4 + bucket_count * 8;
    if chain_at + 8 > record_size {
        return None;
    }
    let chain_count = u32_at(meta + chain_at)? as usize;
    if chain_count > 64 {
        return None;
    }
    let end = chain_at + 4 + chain_count * META_TRACK_STRIDE;
    if end > record_size {
        return None;
    }
    Some(MetaTables {
        used,
        bucket_count,
        chain_at,
        chain_count,
        end,
    })
}

fn log_meta_tables(tag: &str, meta: usize, count: usize) {
    // The runtime does not expose the record length; this bound only keeps the
    // probe reads inside one plausible heap blob. The computed `end` is the
    // record length the title itself derives from the count and table sizes.
    let Some(t) = meta_tables(meta, count, 0x1000) else {
        log(&format!("[{tag}] meta_tables unreadable (count={count})"));
        return;
    };
    let mut chain = String::new();
    for i in 0..t.chain_count.min(4) {
        let at = meta + t.chain_at + 4 + i * META_TRACK_STRIDE;
        chain.push_str(&format!(
            " {{0x{:08x},{},0x{:02x}}}",
            u32_at(at).unwrap_or(0),
            u32_at(at + 4).unwrap_or(0),
            u32_at(at + 8).unwrap_or(0) & 0xff,
        ));
    }
    log(&format!(
        "[{tag}] meta_tables used=0x{:x} bucket_count={} chain_at=0x{:x} chain_count={} end=0x{:x}{}",
        t.used, t.bucket_count, t.chain_at, t.chain_count, t.end, chain,
    ));
}

/// Relocates Flash FM's metadata into a buffer we own, optionally appending
/// `EXPERIMENT_APPEND` copies of entry[0] **between the entries and the
/// lookup table**, then repoints `station+0x360`. The table is copied intact,
/// so the title's `AddTrack` reads a valid bucket/chain block at the new
/// position. `Copy` mode skips the append and only proves relocation is safe.
fn run_meta_experiment(station: usize, hash: u32) {
    let Some(config) = CONFIG.get() else { return };
    let mode = config.experiment_meta;
    if mode == crate::MetaExperiment::Off || hash != EXPERIMENT_STATION {
        return;
    }
    if EXPERIMENT_DONE.load(Ordering::Acquire) != 0 {
        return;
    }
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    if meta < 0x10000 {
        // The metadata block may not be attached on the very first init call.
        // Do not burn the one-shot here; retry on the next init.
        if EXPERIMENT_WAIT_LOGGED.swap(1, Ordering::AcqRel) == 0 {
            log("[experiment] meta not ready yet; will retry on the next init");
        }
        return;
    }
    if EXPERIMENT_DONE.swap(1, Ordering::AcqRel) != 0 {
        return;
    }
    let count = u32_at(meta + META_TRACK_COUNT).unwrap_or(0) as usize;
    if count != EXPERIMENT_COUNT {
        log(&format!(
            "[experiment] count={count} (expected {EXPERIMENT_COUNT}); skipped"
        ));
        return;
    }
    let Some(tables) = meta_tables(meta, count, EXPERIMENT_RECORD_SIZE) else {
        log("[experiment] lookup table does not match the expected layout; skipped");
        return;
    };
    if tables.end != EXPERIMENT_RECORD_SIZE {
        log(&format!(
            "[experiment] table ends at 0x{:x}, expected 0x{EXPERIMENT_RECORD_SIZE:x}; skipped",
            tables.end
        ));
        return;
    }
    let mut header = vec![0u8; tables.used];
    if !mem::bytes(meta, &mut header) {
        log("[experiment] could not read the metadata header; skipped");
        return;
    }
    let mut extras: Vec<[u8; META_TRACK_STRIDE]> = Vec::new();
    if mode == crate::MetaExperiment::Append {
        if config.experiment_entries.is_empty() {
            let entry: [u8; META_TRACK_STRIDE] = header
                [META_TRACKS..META_TRACKS + META_TRACK_STRIDE]
                .try_into()
                .unwrap_or([0; META_TRACK_STRIDE]);
            for _ in 0..EXPERIMENT_APPEND * config.experiment_meta_copies.max(1) as usize {
                extras.push(entry);
            }
        } else {
            for hash in &config.experiment_entries {
                let mut entry = [0u8; META_TRACK_STRIDE];
                entry[..4].copy_from_slice(&hash.to_le_bytes());
                // Flash FM's entries all carry 0xffffffff / 0 in the tail
                // fields; that is observed data, not an invented value.
                entry[4..8].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
                for _ in 0..config.experiment_meta_copies.max(1) {
                    extras.push(entry);
                }
            }
        }
    }
    let extra = extras.len();
    // A replace test keeps the old record count/table indices valid but
    // overwrites every native entry with a donor. Shrinking the entry array
    // would leave the preserved lookup table pointing past its own count, which
    // makes the station register no programs at all (observed as silence).
    let replace = mode == crate::MetaExperiment::Append
        && !config.experiment_meta_keep_native
        && !extras.is_empty();
    let new_count = if replace {
        count.max(extra)
    } else {
        count + extra
    };
    let new_used = META_TRACKS + new_count * META_TRACK_STRIDE;
    let new_len = new_used + tables.end - tables.used;
    let mut tail = vec![0u8; tables.end - tables.used];
    if !mem::bytes(meta + tables.used, &mut tail) {
        log("[experiment] could not read the lookup table; skipped");
        return;
    }
    let mut buffer = vec![0u8; new_len];
    buffer[..tables.used].copy_from_slice(&header);
    buffer[new_used..new_used + tail.len()].copy_from_slice(&tail);
    if replace {
        for i in 0..new_count {
            let entry = &extras[i % extra];
            let at = META_TRACKS + i * META_TRACK_STRIDE;
            buffer[at..at + META_TRACK_STRIDE].copy_from_slice(entry);
        }
    } else {
        for (i, entry) in extras.iter().enumerate() {
            let at = META_TRACKS + (count + i) * META_TRACK_STRIDE;
            buffer[at..at + META_TRACK_STRIDE].copy_from_slice(entry);
        }
    }
    if extra > 0 {
        buffer[META_TRACK_COUNT..META_TRACK_COUNT + 4]
            .copy_from_slice(&(new_count as u32).to_le_bytes());
    }
    let leaked = Box::leak(buffer.into_boxed_slice());
    let dst = leaked.as_mut_ptr() as usize;
    if !mem::write_u64(station + STATION_META, dst as u64) {
        log("[experiment] metadata pointer is not writable; skipped");
        return;
    }
    log(&format!(
        "[experiment] {mode:?}{} meta 0x{meta:x} -> 0x{dst:x} count {count} -> {new_count} \
         len=0x{new_len:x} (used 0x{:x}, table 0x{:x}) bucket_count={} chain_count={}",
        if replace {
            " (native pool replaced)"
        } else {
            ""
        },
        tables.used,
        tables.end - tables.used,
        tables.bucket_count,
        tables.chain_count,
    ));
    dump_station("experiment", station);
}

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

/// A NUL-terminated string in the title's memory, bounded and printable-only.
fn read_cstr(a: usize, max: usize) -> Option<String> {
    if a < 0x1_0000 {
        return None;
    }
    let mut b = vec![0u8; max];
    if !mem::bytes(a, &mut b) {
        return None;
    }
    let end = b.iter().position(|&c| c == 0).unwrap_or(max);
    let s: String = b[..end]
        .iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '?'
            }
        })
        .collect();
    if s.is_empty() {
        None
    } else {
        Some(s)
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
        0xCBCA_9AA8 => "The Wipe",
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

fn is_known_station(hash: u32) -> bool {
    !station_name(hash).is_empty()
}

/// Station metadata hash, without dumping the rest of the object.
fn station_hash(station: usize) -> u32 {
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    if meta > 0x10000 {
        u32_at(meta + META_HASH).unwrap_or(0)
    } else {
        0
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
    dump_track_registry(tag, station);
}

/// Metadata records are packed in one heap buffer. The delta between two
/// pointers is the only size hint we have; the tail dump shows whether the
/// bytes after the 12-byte track list are padding or live fields.
fn dump_meta_tail(tag: &str, station: usize) {
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    if meta < 0x10000 {
        return;
    }
    let count = u32_at(meta + META_TRACK_COUNT).unwrap_or(0);
    let count = if count <= 4096 { count } else { 0 };
    let used = META_TRACKS.saturating_add(count as usize * META_TRACK_STRIDE);
    let table = meta.saturating_add(used);
    log(&format!(
        "[{tag}] meta_tail hash={} ptr=0x{meta:x} count={count} used=0x{used:x} writable={} table_at=0x{table:x} table_writable={}",
        station_label(station_hash(station)),
        mem::writable(meta),
        mem::writable(table),
    ));
    log_meta_tables(tag, meta, count as usize);
    log(&format!("[{tag}] meta[0..0x200]={}", read_hex(meta, 0x200)));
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

/// The registry `AddTrack` fills (`0x133AC30`). Its node count is how many
/// pool entries actually became playable tracks; duplicates of an entry that
/// resolve to the same kind-1C record share a key and do not add a node.
fn dump_track_registry(tag: &str, station: usize) {
    let map = u64_at(station + STATION_REGISTRY).unwrap_or(0) as usize;
    let buckets = u32_at(station + STATION_REGISTRY_COUNT).unwrap_or(0) as usize;
    if map < 0x10000 || buckets == 0 || buckets > 65536 {
        log(&format!("[{tag}] registry buckets={buckets} map=0x{map:x}"));
        return;
    }
    let mut nodes = 0usize;
    for i in 0..buckets {
        let mut node = u64_at(map + i * 8).unwrap_or(0) as usize;
        let mut depth = 0;
        while node > 0x10000 && depth < 64 && nodes < 8192 {
            log(&format!(
                "[{tag}] registry[{i:04}/{depth:02}] node=0x{node:x} key=0x{:08x} raw={}",
                u32_at(node).unwrap_or(0),
                read_hex(node, 0x20),
            ));
            node = u64_at(node + 0x10).unwrap_or(0) as usize;
            depth += 1;
            nodes += 1;
        }
        if nodes >= 8192 {
            log(&format!("[{tag}] registry truncated at 8192 nodes"));
            break;
        }
    }
    log(&format!("[{tag}] registry buckets={buckets} nodes={nodes}"));
}

/// Read-only look at what a playing track is built from: the registry objects
/// `AddTrack` creates and the 8-byte vector each one owns. The goal is to find
/// where the audio/wave reference lives, so a custom track can reproduce it.
fn dump_audio_chain(tag: &str, station: usize, program: usize) {
    if !CONFIG.get().is_some_and(|c| c.trace_audio_chain) {
        return;
    }
    let current = u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    if current < 0x10000 {
        return;
    }
    let slot_hash = u32_at(current + 8).unwrap_or(0);
    log(&format!(
        "[{tag}] audio_chain slot=0x{current:x} slot_hash=0x{slot_hash:08x}"
    ));
    log(&format!(
        "[{tag}] program[0x2C0..0x360]={}",
        read_hex(program + 0x2C0, 0xA0)
    ));
    let map = u64_at(station + STATION_REGISTRY).unwrap_or(0) as usize;
    let buckets = u32_at(station + STATION_REGISTRY_COUNT).unwrap_or(0) as usize;
    if map < 0x10000 || buckets == 0 || buckets > 65536 {
        log(&format!("[{tag}] audio_chain registry unavailable"));
        return;
    }
    let mut nodes = 0usize;
    for i in 0..buckets {
        let mut node = u64_at(map + i * 8).unwrap_or(0) as usize;
        let mut depth = 0;
        while node > 0x10000 && depth < 64 && nodes < 256 {
            let key = u32_at(node).unwrap_or(0);
            let obj = u64_at(node + 8).unwrap_or(0) as usize;
            log(&format!(
                "[{tag}] audio_node[{i:04}/{depth:02}] key=0x{key:08x} obj=0x{obj:x}"
            ));
            if obj > 0x10000 {
                log(&format!(
                    "[{tag}] audio_obj[0..0x68]={}",
                    read_hex(obj, 0x68)
                ));
                let size = u32_at(obj + 4).unwrap_or(0) as usize;
                let data = u64_at(obj + 8).unwrap_or(0) as usize;
                if size > 0 && size <= 512 && data > 0x10000 {
                    let bytes = size * 8;
                    log(&format!(
                        "[{tag}] audio_vec size={size} data=0x{data:x} bytes={}",
                        read_hex(data, bytes.min(0x180)),
                    ));
                    for j in 0..size.min(64) {
                        let v = u64_at(data + j * 8).unwrap_or(0);
                        if v as usize == current {
                            log(&format!("[{tag}] audio_vec MATCH current at entry {j}"));
                        } else if v as u32 == slot_hash {
                            log(&format!(
                                "[{tag}] audio_vec MATCH slot_hash at entry {j} (0x{v:x})"
                            ));
                        }
                        if j < 8 && v > 0x10000 && v < 0x7fff_ffff_ffff {
                            log(&format!(
                                "[{tag}] audio_vec[{j}] -> 0x{v:x} bytes={}",
                                read_hex(v as usize, 0x40),
                            ));
                        }
                    }
                }
                for off in (0..0x68).step_by(8) {
                    if u64_at(obj + off) == Some(current as u64) {
                        log(&format!("[{tag}] audio_obj MATCH current at +0x{off:x}"));
                    }
                }
            }
            node = u64_at(node + 0x10).unwrap_or(0) as usize;
            depth += 1;
            nodes += 1;
        }
    }
    log(&format!("[{tag}] audio_chain registry nodes={nodes}"));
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

/// `station+0x14`/`+0x18` is a vector of program/segment objects; the title's
/// `0x5103000` picks the active one (locking `station+0x158` internally).
pub fn get_active_program(station: usize) -> usize {
    if station < 0x10000 {
        return 0;
    }
    let base = crate::base();
    if base == 0 {
        return 0;
    }
    let get: GetActiveProgramFn = unsafe { std::mem::transmute(base + RVA_GET_ACTIVE_PROGRAM) };
    let program = unsafe { get(station) };
    if program < 0x10000 {
        0
    } else {
        program
    }
}

fn dump_program_vector(tag: &str, station: usize) {
    let count = u32_at(station + STATION_PROGRAM_COUNT).unwrap_or(0);
    let array = u64_at(station + STATION_PROGRAMS).unwrap_or(0) as usize;
    log(&format!("[{tag}] programs count={count} array=0x{array:x}"));
    if array < 0x10000 || count == 0 || count > 32 {
        return;
    }
    for i in 0..count as usize {
        let program = u64_at(array + i * 8).unwrap_or(0) as usize;
        log(&format!("[{tag}] program[{i:02}]=0x{program:x}"));
    }
}

pub fn dump_active_program(tag: &str, station: usize) -> usize {
    let program = get_active_program(station);
    log(&format!("[{tag}] active program=0x{program:x}"));
    dump_program_vector(tag, station);
    if program < 0x10000 {
        log(&format!("[{tag}] active program is 0 (nothing playing)"));
        return 0;
    }
    log(&format!(
        "[{tag}] program[0..0x360]={}",
        read_hex(program, 0x360)
    ));
    dump_current_track(tag, station, program);
    program
}

fn dump_current_track(tag: &str, station: usize, program: usize) {
    let track = u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    if track < 0x10000 {
        log(&format!(
            "[{tag}] current track=0 (program=0x{program:x} has no track pointer)"
        ));
        return;
    }
    let flags = u32_at(track).unwrap_or(0);
    let slot_hash = u32_at(track + 8).unwrap_or(0);
    let offset = u32_at(track + 0xC).unwrap_or(0);
    let extra = u32_at(track + 0x10).unwrap_or(0);
    let base = crate::base();
    let station_hash = station_hash(station);
    let duration = track_duration(base, station_hash);
    let remaining = time_remaining(base, station_hash);
    let key = find_track_key(station, track);
    log(&format!(
        "[{tag}] current slot=0x{track:x} key={} flags=0x{flags:08x} slot_hash=0x{slot_hash:08x} offset=0x{offset:08x} extra=0x{extra:08x} dur={duration:.2}s remain={remaining:.2}s",
        key.map(|k| format!("0x{k:08x}")).unwrap_or_else(|| "?".into()),
    ));
    let gate0 = u32_at(program + 0x3A0).unwrap_or(0);
    let gate1 = u32_at(program + 0x3A1).unwrap_or(0);
    let gate2 = u32_at(program + 0x3A2).unwrap_or(0);
    let carrier = u64_at(program + 0x318).unwrap_or(0) as usize;
    let marker_data = if carrier >= 0x1_0000 {
        u64_at(carrier + 0x48).unwrap_or(0) as usize
    } else {
        0
    };
    log(&format!(
        "[{tag}] markers program=0x{program:x} gate3a0={gate0} gate3a1={gate1} gate3a2={gate2} carrier=0x{carrier:x} marker_data=0x{marker_data:x} carrier+40={}",
        if carrier >= 0x1_0000 {
            read_hex(carrier + 0x40, 0x20)
        } else {
            "-".into()
        }
    ));
    // The live pointer is an element of a 20-byte slot array, not a single
    // object. Walk forward a little so the log shows the whole context.
    for i in 0..12usize {
        let p = track + i * 0x14;
        log(&format!(
            "[{tag}] slot[{i:02}]=0x{p:x} flags=0x{:08x} hash=0x{:08x} offset=0x{:08x} extra=0x{:08x}",
            u32_at(p).unwrap_or(0),
            u32_at(p + 8).unwrap_or(0),
            u32_at(p + 0xC).unwrap_or(0),
            u32_at(p + 0x10).unwrap_or(0),
        ));
    }
    log(&format!(
        "[{tag}] current[0..0x100]={}",
        read_hex(track, 0x100)
    ));
    dump_audio_chain(tag, station, program);
}

const STATION_SIZE: usize = 0x660;

/// Ask the title which station the local player is tuned to. The getter only reads
/// the manager and its listener entity, so this is safe to call from the worker.
pub fn get_player_station(base: usize) -> usize {
    if base == 0 {
        return 0;
    }
    let mgr = u64_at(base + RVA_STATION_MGR).unwrap_or(0) as usize;
    if mgr < 0x10000 {
        return 0;
    }
    // Do not call into the title before the station array is populated: early in
    // startup the manager object exists but its listener lookup is not ready.
    let num = u32_at(mgr + MGR_NUM_STATIONS).unwrap_or(0);
    if num == 0 || num > 4096 {
        return 0;
    }
    let get: GetPlayerStationFn = unsafe { std::mem::transmute(base + RVA_GET_PLAYER_STATION) };
    let station = unsafe { get(mgr) };
    if station < 0x10000 {
        0
    } else {
        station
    }
}

pub fn time_played(base: usize, hash: u32) -> f32 {
    if base == 0 || hash == 0 {
        return 0.0;
    }
    let get: GetTimeFn = unsafe { std::mem::transmute(base + RVA_GET_TIME_PLAYED) };
    unsafe { get(hash) }
}

pub fn track_duration(base: usize, hash: u32) -> f32 {
    if base == 0 || hash == 0 {
        return 0.0;
    }
    let get: GetTimeFn = unsafe { std::mem::transmute(base + RVA_GET_TRACK_DURATION) };
    unsafe { get(hash) }
}

pub fn time_remaining(base: usize, hash: u32) -> f32 {
    if base == 0 || hash == 0 {
        return 0.0;
    }
    let get: GetTimeFn = unsafe { std::mem::transmute(base + RVA_GET_TIME_REMAINING) };
    unsafe { get(hash) }
}

pub fn player_station() -> usize {
    PLAYER_STATION.load(Ordering::Acquire)
}

pub fn player_hash() -> u32 {
    PLAYER_HASH.load(Ordering::Acquire)
}

pub fn player_program() -> usize {
    PLAYER_PROGRAM.load(Ordering::Acquire)
}

pub fn player_track() -> usize {
    PLAYER_TRACK.load(Ordering::Acquire)
}

/// Called by the worker. Logs when the player tunes in/out, switches station, or
/// when the station's current-track pointer changes. Returns true on a change.
pub fn poll_player(base: usize) -> bool {
    let station = get_player_station(base);
    let prev_station = PLAYER_STATION.load(Ordering::Acquire);
    if station == 0 {
        if prev_station != 0 {
            let prev_hash = PLAYER_HASH.load(Ordering::Acquire);
            let prev_track = PLAYER_TRACK.load(Ordering::Acquire);
            let prev_slot = if prev_track > 0x10000 {
                u32_at(prev_track + 8).unwrap_or(0)
            } else {
                0
            };
            let custom = crate::library::marker_grid(prev_slot).is_some();
            if CONFIG.get().is_some_and(|c| c.trace_audio_chain) {
                dump_slots(base);
                let prev_program = PLAYER_PROGRAM.load(Ordering::Acquire);
                if prev_program > 0x10000 {
                    dump_audio_chain("off", prev_station, prev_program);
                }
            }
            dump_submix_last();
            PLAYER_STATION.store(0, Ordering::Release);
            PLAYER_HASH.store(0, Ordering::Release);
            PLAYER_PROGRAM.store(0, Ordering::Release);
            PLAYER_TRACK.store(0, Ordering::Release);
            PLAYER_SLOT.store(0, Ordering::Release);
            PLAYER_POS_MS.store(0, Ordering::Release);
            log(&format!(
                "[player] radio off (getter returned 0); last station=0x{prev_hash:08x} \
                 track=0x{prev_track:x} slot=0x{prev_slot:08x} custom={}",
                if custom { "yes" } else { "no" }
            ));
            return true;
        }
        return false;
    }

    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    let hash = if meta > 0x10000 {
        u32_at(meta + META_HASH).unwrap_or(0)
    } else {
        0
    };
    let program = get_active_program(station);
    let track = if program > 0x10000 {
        u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize
    } else {
        0
    };
    let prev_program = PLAYER_PROGRAM.load(Ordering::Acquire);
    let prev_track = PLAYER_TRACK.load(Ordering::Acquire);
    PLAYER_STATION.store(station, Ordering::Release);
    PLAYER_HASH.store(hash, Ordering::Release);
    PLAYER_PROGRAM.store(program, Ordering::Release);
    PLAYER_TRACK.store(track, Ordering::Release);
    let slot = if track > 0x10000 {
        u32_at(track + 8).unwrap_or(0)
    } else {
        0
    };
    let pos_ms = if track > 0x10000 {
        let played = time_played(base, hash);
        if played.is_finite() && played > 0.0 {
            (played as f64 * 1000.0) as u64
        } else {
            0
        }
    } else {
        0
    };
    PLAYER_SLOT.store(slot, Ordering::Release);
    PLAYER_POS_MS.store(pos_ms, Ordering::Release);

    if let Some(config) = CONFIG.get() {
        if config.dump_post_init
            && hash == EXPERIMENT_STATION
            && POST_INIT_DUMPED.swap(1, Ordering::AcqRel) == 0
            && u32_at(station + STATION_TRACK_MAP_COUNT).unwrap_or(0) > 0
        {
            log("[postinit] dumping the station's post-Init maps");
            dump_station("postinit", station);
            dump_meta_tail("postinit", station);
            dump_active_program("postinit", station);
        }
    }

    if station != prev_station {
        log(&format!(
            "[player] tuned station=0x{station:x} hash={} meta=0x{meta:x} program=0x{program:x} track=0x{track:x}",
            station_label(hash)
        ));
        // The whole object is small and only dumped on a tuning change. It shows
        // the program vector and where the playback fields live.
        log(&format!(
            "[player] station[0..0x660]={}",
            read_hex(station, STATION_SIZE)
        ));
        dump_station("player", station);
        dump_meta_tail("player", station);
        dump_active_program("player", station);
        if track > 0x10000 {
            let slot = u32_at(track + 8).unwrap_or(0);
            if let Some(leaf) = donor_leaf_for_slot(slot) {
                log(&format!(
                    "[donor] ACTIVE leaf=\"{leaf}\" slot=0x{slot:08x} station=0x{hash:08x} program=0x{program:x} track=0x{track:x}"
                ));
            }
        }
        return true;
    }

    if program != prev_program {
        log(&format!(
            "[player] program change station={} program=0x{program:x} track=0x{track:x}",
            station_label(hash)
        ));
        dump_active_program("player", station);
        return true;
    }

    if track != prev_track {
        log(&format!(
            "[player] track change station={} program=0x{program:x} track=0x{track:x}",
            station_label(hash)
        ));
        if track > 0x10000 {
            let slot = u32_at(track + 8).unwrap_or(0);
            if let Some(leaf) = donor_leaf_for_slot(slot) {
                log(&format!(
                    "[donor] ACTIVE leaf=\"{leaf}\" slot=0x{slot:08x} station=0x{hash:08x} program=0x{program:x} track=0x{track:x}"
                ));
            }
        }
        dump_current_track("player", station, program);
        return true;
    }
    false
}

/// One concise line for the worker heartbeat.
pub fn heartbeat(base: usize) -> String {
    let station = player_station();
    let hash = player_hash();
    let program = player_program();
    let track = player_track();
    let hash_label = if hash == 0 {
        "-".to_string()
    } else {
        station_label(hash)
    };
    let slot8 = if track > 0x10000 {
        u32_at(track + 8).unwrap_or(0)
    } else {
        0
    };
    let played = time_played(base, hash);
    let duration = track_duration(base, hash);
    let remaining = time_remaining(base, hash);
    // `0x245B240` writes the live beat clock to program+0x360/+0x364/+0x36C.
    let (beat_bpm, beat_phase, beat_index) = if program > 0x10000 {
        (
            f32_at(program + 0x360).unwrap_or(0.0),
            f32_at(program + 0x364).unwrap_or(0.0),
            u32_at(program + 0x36C).unwrap_or(0),
        )
    } else {
        (0.0, 0.0, 0)
    };
    format!(
        "[tick] init={} station_init={} update={} add={} awc={} find={} adat={} stream={} skipped={} player=0x{station:x} station={hash_label} program=0x{program:x} track=0x{track:x} pos={played:.1}s dur={duration:.1}s remain={remaining:.1}s slot8=0x{slot8:08x} beat_bpm={beat_bpm:.3} beat_phase={beat_phase:.3} beat_index={beat_index}",
        HOOK_INIT_STATIONS.load(Ordering::Relaxed),
        HOOK_STATION_INIT.load(Ordering::Relaxed),
        HOOK_STATION_UPDATE.load(Ordering::Relaxed),
        HOOK_ADD_TRACK.load(Ordering::Relaxed),
        HOOK_BUILD_AWC.load(Ordering::Relaxed),
        HOOK_FIND_FILE.load(Ordering::Relaxed),
        HOOK_ADAT_PARSE.load(Ordering::Relaxed),
        HOOK_AWC_STREAM.load(Ordering::Relaxed),
        SKIPPED_STATIONS.load(Ordering::Relaxed),
    )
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
    let player = player_station();
    let mut known = 0usize;
    let mut unknown = 0usize;
    let mut metas: Vec<(usize, u32)> = Vec::new();
    for i in 0..num {
        let st = u64_at(mgr + MGR_STATIONS + i as usize * 8).unwrap_or(0) as usize;
        if st <= 0x10000 {
            continue;
        }
        let hash = station_hash(st);
        if is_known_station(hash) || st == player {
            let tag = format!("station[{i:02}]");
            dump_station(&tag, st);
            dump_meta_tail(&tag, st);
            if let Some(meta) = u64_at(st + STATION_META) {
                if meta > 0x10000 {
                    metas.push((meta as usize, hash));
                }
            }
            known += 1;
        } else {
            unknown += 1;
        }
    }
    metas.sort_unstable();
    for pair in metas.windows(2) {
        let (a, ha) = pair[0];
        let (b, hb) = pair[1];
        log(&format!(
            "[meta] delta {} -> {} = 0x{:x} ({} bytes)",
            station_label(ha),
            station_label(hb),
            b.saturating_sub(a),
            b.saturating_sub(a),
        ));
    }
    SKIPPED_STATIONS.fetch_add(unknown, Ordering::Relaxed);
    log(&format!(
        "[manager] dumped {known} station objects, skipped {unknown} internal/NPC/placed objects"
    ));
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
    HOOK_INIT_STATIONS.fetch_add(1, Ordering::Relaxed);
    let r = unsafe { &*regs };
    log(&format!("[hook] InitStations(mgr=0x{:x}) entered", r.rcx));
}

unsafe extern "C" fn before_station_init(regs: *mut Regs) {
    HOOK_STATION_INIT.fetch_add(1, Ordering::Relaxed);
    let station = unsafe { &*regs }.rcx as usize;
    if station < 0x10000 {
        return;
    }
    let hash = station_hash(station);
    let trace_all = CONFIG.get().is_some_and(|c| c.trace_update_all);
    if !is_known_station(hash) && !trace_all {
        SKIPPED_STATIONS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if CONFIG
        .get()
        .is_some_and(|c| c.experiment_meta != crate::MetaExperiment::Off)
    {
        run_meta_experiment(station, hash);
    }
    let mut seen = SEEN_STATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 512 || !set.insert(station) {
        return;
    }
    drop(seen);
    dump_station("init", station);
}

/// `register(station, kind1C_record)` is called in pool-entry order, so the log
/// maps entry N to the registry key the dump later shows.
unsafe extern "C" fn before_register_track(regs: *mut Regs) {
    HOOK_REGISTER_TRACK.fetch_add(1, Ordering::Relaxed);
    if !CONFIG.get().is_some_and(|c| c.trace_audio_chain) {
        return;
    }
    let r = unsafe { &*regs };
    let station = r.rcx as usize;
    let record = r.rdx as usize;
    if station < 0x10000 || record < 0x10000 {
        return;
    }
    let key = u32_at(record + 8).unwrap_or(0);
    let mut seen = SEEN_REG_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 8192 || !set.insert((station, key)) {
        return;
    }
    drop(seen);
    log(&format!(
        "[reg] station={} key=0x{key:08x} record=0x{record:x} bytes={}",
        station_label(station_hash(station)),
        read_hex(record, 0x40),
    ));
}

unsafe extern "C" fn before_add_track(regs: *mut Regs) {
    HOOK_ADD_TRACK.fetch_add(1, Ordering::Relaxed);
    if !CONFIG.get().is_some_and(|c| c.trace_add_track) {
        return;
    }
    let r = unsafe { &*regs };
    let station = r.rcx as usize;
    let record = r.rdx as usize;
    if station < 0x10000 || record < 0x10000 {
        return;
    }
    let station_hash = station_hash(station);
    let trace_all = CONFIG.get().is_some_and(|c| c.trace_update_all);
    if !is_known_station(station_hash) && station != player_station() && !trace_all {
        return;
    }
    // The experiment station must log every call, including duplicates that
    // resolve to the same record: that is how we count what Init processed.
    let experimenting = station_hash == EXPERIMENT_STATION
        && CONFIG
            .get()
            .is_some_and(|c| c.experiment_meta != crate::MetaExperiment::Off);
    if !experimenting {
        let mut seen = SEEN_TRACK_ADDS.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        if set.len() >= 4096 || !set.insert((station, record)) {
            return;
        }
    }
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
    HOOK_STATION_UPDATE.fetch_add(1, Ordering::Relaxed);
    if !CONFIG.get().is_some_and(|c| c.trace_update) {
        return;
    }
    let station = unsafe { &*regs }.rcx as usize;
    if station < 0x10000 {
        return;
    }
    let trace_all = CONFIG.get().is_some_and(|c| c.trace_update_all);
    if !trace_all && station != player_station() {
        return;
    }
    // For the player's station use the worker-cached active program. When
    // trace_update_all is on, read this station's own active program so hidden
    // venue/club stations can be observed too.
    let program = if trace_all {
        get_active_program(station)
    } else {
        player_program()
    };
    let current = if program > 0x10000 {
        u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize
    } else {
        0
    };
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    if meta < 0x10000 {
        return;
    }
    let hash = u32_at(meta + META_HASH).unwrap_or(0);
    let now = Instant::now();
    let mut last = LAST_TRACK.lock().unwrap_or_else(|e| e.into_inner());
    let map = last.get_or_insert_with(HashMap::new);
    let previous = map.get(&station).copied();
    if previous.map(|(track, _)| track) == Some(current) {
        return;
    }
    map.insert(station, (current, now));
    drop(last);
    if let Some((previous, changed)) = previous {
        if previous > 0x10000 {
            let previous_slot = u32_at(previous + 8).unwrap_or(0);
            let leaf = donor_leaf_for_slot(previous_slot).unwrap_or_else(|| "?".into());
            log(&format!(
                "[update] previous leaf=\"{leaf}\" slot=0x{previous_slot:08x} airtime={:.1}s",
                now.saturating_duration_since(changed).as_secs_f32()
            ));
        }
    }
    if current < 0x10000 {
        log(&format!(
            "[update] station={} current=0",
            station_label(hash)
        ));
        return;
    }
    let key = find_track_key(station, current);
    log(&format!(
        "[update] station={} slot=0x{current:x} key={} slot_hash=0x{:08x} offset=0x{:08x}",
        station_label(hash),
        key.map(|k| format!("0x{k:08x}"))
            .unwrap_or_else(|| "?".into()),
        u32_at(current + 8).unwrap_or(0),
        u32_at(current + 0xC).unwrap_or(0),
    ));
    log(&format!(
        "[update] slot[0..0x100]={}",
        read_hex(current, 0x100)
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
    let slot = radio_slot(base, dst).unwrap_or_else(|| "?".into());
    let vol = r.r9 as usize;
    let v0 = f32_at(vol).unwrap_or(f32::NAN);
    let v1 = f32_at(vol + 4).unwrap_or(f32::NAN);
    let v2 = f32_at(vol + 8).unwrap_or(f32::NAN);
    let v3 = f32_at(vol + 12).unwrap_or(f32::NAN);
    let bits = v0.to_bits()
        ^ v1.to_bits().rotate_left(7)
        ^ v2.to_bits().rotate_left(13)
        ^ v3.to_bits().rotate_left(21);
    // The title passes a four-float matrix with the live gain in one lane and
    // zeros in the rest, rotating the lane every call. The peak is the gain.
    let gain = [v0, v1, v2, v3]
        .into_iter()
        .filter(|value| value.is_finite())
        .map(f32::abs)
        .fold(0.0f32, f32::max);
    let now = Instant::now();
    let mut last = SUBMIX_LAST.lock().unwrap_or_else(|e| e.into_inner());
    let map = last.get_or_insert_with(HashMap::new);
    let entry = map
        .entry(dst)
        .or_insert((bits, 0.0, now - Duration::from_secs(1)));
    if entry.0 == bits {
        return;
    }
    let previous_gain = entry.1;
    entry.0 = bits;
    entry.1 = gain;
    // Only named radio slots get continuous lines. Unknown mixer IDs rotate
    // several lanes every buffer; logging them from the audio thread flooded
    // the log and starved playback. Their latest gain is still kept for the
    // radio-off snapshot.
    if slot == "?" {
        return;
    }
    let crossed_mute = (gain < 0.05) != (previous_gain < 0.05);
    let moved = (gain - previous_gain).abs() >= 0.10;
    let due = now.saturating_duration_since(entry.2) >= Duration::from_millis(250);
    if !(crossed_mute || moved) || !due {
        return;
    }
    entry.2 = now;
    drop(last);
    log(&format!(
        "[submix] id={dst} slot={slot} gain={gain:.4}{}",
        if gain < 0.05 { " muted" } else { "" }
    ));
}

fn dump_submix_last() {
    if !CONFIG.get().is_some_and(|c| c.trace_submixes) {
        return;
    }
    let last = SUBMIX_LAST.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = last.as_ref() else { return };
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by_key(|(id, _)| **id);
    for (id, (_, gain, _)) in entries {
        log(&format!(
            "[submix] last id={id} gain={gain:.4}{}",
            if *gain < 0.05 { " muted" } else { "" }
        ));
    }
}

/// `r8` is the stored bank name; the helper builds `<dir><name>.awc`. This is
/// the live answer to "which AWC does the streamer ask for?".
unsafe extern "C" fn before_build_awc_name(regs: *mut Regs) {
    HOOK_BUILD_AWC.fetch_add(1, Ordering::Relaxed);
    let r = unsafe { &*regs };
    let Some(name) = read_cstr(r.r8 as usize, 128) else {
        return;
    };
    // Remember what the title asked for, before any redirect: that name's hash
    // is the channel id the engine expects inside the loaded AWC. Resident/SFX
    // banks are irrelevant here and would overwrite the last song request.
    if name.to_ascii_lowercase().contains("radiostation") {
        *LAST_AWC_REQUEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.clone());
    }

    // Opt-in write test: swap the name before the builder appends ".awc".
    let mut rewritten = false;
    if let Some(c) = CONFIG.get() {
        let target = REDIRECT_TO.load(Ordering::Relaxed);
        if c.redirect_awc
            && target != 0
            && !c.redirect_awc_from.is_empty()
            && name
                .to_ascii_lowercase()
                .contains(&c.redirect_awc_from.to_ascii_lowercase())
        {
            unsafe { (*regs).r8 = target as u64 };
            rewritten = true;
            let mut seen = SEEN_REDIRECTS.lock().unwrap_or_else(|e| e.into_inner());
            let set = seen.get_or_insert_with(HashSet::new);
            if set.len() < 4096 && set.insert(name.clone()) {
                drop(seen);
                log(&format!(
                    "[awc] redirect \"{name}\" -> \"{}\"",
                    c.redirect_awc_to
                ));
            }
        }
    }

    let Some(config) = CONFIG.get() else {
        return;
    };
    if !config.trace_awc {
        return;
    }
    // Resident/SFX banks dominate the builder calls; radio songs are the
    // `Core.RadioStation.<folder>\<leaf>` paths.
    if !rewritten && !config.trace_awc_all && !name.to_ascii_lowercase().contains("radiostation") {
        return;
    }
    // Per-station filter: keep only the requested source station folders.
    if !source_allowed(config, &name) {
        return;
    }
    let mut seen = SEEN_AWC_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 4096 || !set.insert(name.clone()) {
        return;
    }
    drop(seen);
    let caller = r.ret.wrapping_sub(crate::base() as u64);
    // The worker's cached track can lag (or the streamer preloads the next
    // song). Prefer the program's live current-track pointer, a plain memory
    // read; never call into the title from this hook.
    let program = player_program();
    let track = if program > 0x10000 {
        u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize
    } else {
        player_track()
    };
    let slot = if track > 0x10000 {
        u32_at(track + 8).unwrap_or(0)
    } else {
        0
    };
    let station = player_hash();
    let source = source_folder(&name).unwrap_or_else(|| "?".into());
    let leaf = leaf_name(&name);
    let donor = is_donor_leaf(config, leaf);
    // Every station streams concurrently (NPC vehicles, placed radios), so this
    // builder call is not necessarily the player's. The player's own request is
    // the one whose leaf id equals the live current-track slot.
    let own = song_id(leaf) == slot;
    log(&format!(
        "[awc] bank=\"{name}\" source=\"{source}\" donor={} player={} station=0x{station:08x} slot=0x{slot:08x} caller=RVA 0x{caller:x}",
        if donor { "yes" } else { "no" },
        if own { "yes" } else { "no" }
    ));
    if own {
        if let Some(meta) = crate::library::describe(&leaf) {
            log(&format!("[meta] playing {leaf}: {meta}"));
        }
    }
}

/// The device resolver receives the finished virtual path. Off by default: it
/// is a general file finder with 35 static call sites and can be hot.
unsafe extern "C" fn before_find_file(regs: *mut Regs) {
    HOOK_FIND_FILE.fetch_add(1, Ordering::Relaxed);
    if !CONFIG.get().is_some_and(|c| c.trace_awc_paths) {
        return;
    }
    let r = unsafe { &*regs };
    let Some(path) = read_cstr(r.rdx as usize, 260) else {
        return;
    };
    if !path.to_ascii_lowercase().contains(".awc") {
        return;
    }
    let mut seen = SEEN_AWC_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() >= 4096 || !set.insert(path.clone()) {
        return;
    }
    drop(seen);
    log(&format!(
        "[awc] find \"{path}\" flag={} obj=0x{:x}",
        r.r9 & 0xff,
        r.rcx
    ));
}

/// Jenkins one-at-a-time hash: the title's string id (case-insensitive).
fn joaat(text: &str) -> u32 {
    let mut hash = 0u32;
    for byte in text.to_ascii_lowercase().bytes() {
        hash = hash.wrapping_add(byte as u32);
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

/// The 29-bit wave/channel id for a bank: `joaat(leaf)` with the top three bits
/// cleared, matching the id stored in the AWC and the audio-config record.
fn song_id(name: &str) -> u32 {
    let leaf = name
        .rsplit(|ch| ch == '\\' || ch == '/')
        .next()
        .unwrap_or(name);
    joaat(leaf.trim()) & 0x1fff_ffff
}

fn is_adat(address: usize) -> bool {
    if address < 0x10000 {
        return false;
    }
    let mut magic = [0u8; 4];
    if !mem::bytes(address, &mut magic) || &magic != b"ADAT" {
        return false;
    }
    mem::u32(address + 12).is_some_and(|size| (20..=0x4000).contains(&size))
}

/// The finder returns `{object, size}`. The loaded AWC bytes are either the
/// record itself or a pointer inside the object it names; look for the `ADAT`
/// magic rather than guessing an offset.
fn find_adat_buffer(record: usize, object: usize) -> usize {
    if is_adat(record) {
        return record;
    }
    if object < 0x10000 {
        return 0;
    }
    if is_adat(object) {
        return object;
    }
    for offset in (0..0x800).step_by(8) {
        let Some(value) = mem::u64(object + offset) else {
            break;
        };
        let pointer = value as usize;
        if is_adat(pointer) {
            return pointer;
        }
    }
    0
}

/// Rewrite the wave-pack channel ids inside a loaded AWC so they match the
/// requested bank name. The engine resolves the song's channel by
/// `joaat(bank)`; a redirected file still carries the donor's id, which is why
/// the name swap played silence. Returns a short description of the changes.
fn patch_awc_ids(buffer: usize, limit: usize, id: u32) -> Option<Vec<String>> {
    let mut head = [0u8; 16];
    if !mem::bytes(buffer, &mut head) || &head[..4] != b"ADAT" {
        return None;
    }
    let flags = u32::from_le_bytes(head[4..8].try_into().ok()?);
    let streams = u32::from_le_bytes(head[8..12].try_into().ok()?) as usize;
    let header_size = u32::from_le_bytes(head[12..16].try_into().ok()?) as usize;
    if streams == 0 || streams > 64 || !(20..=0x4000).contains(&header_size) {
        return None;
    }
    if limit > 0 && header_size > limit {
        return None;
    }

    let mut position = 16usize;
    if flags & 0x0040_0000 != 0 {
        position += 4;
    }
    if flags & 0x0001_0000 != 0 {
        position += streams * 2;
    }
    if flags & 0x0020_0000 != 0 {
        position += (streams + 1) * 4;
    }
    let info_at = position;
    position += streams * 4;
    if position > header_size {
        return None;
    }

    let mut tag_total = 0usize;
    for index in 0..streams {
        let packed = mem::u32(buffer + info_at + index * 4)?;
        tag_total += (packed >> 29) as usize;
    }
    if position + tag_total * 8 > header_size {
        return None;
    }

    let mut changes = Vec::new();
    for index in 0..streams {
        let at = buffer + info_at + index * 4;
        let packed = mem::u32(at)?;
        let old = packed & 0x1fff_ffff;
        if old != 0 && old != id && mem::force_write_u32(at, (packed & 0xe000_0000) | id) {
            changes.push(format!("stream{index} 0x{old:08x}->0x{id:08x}"));
        }
    }
    for tag in 0..tag_total {
        let Some(word) = mem::u64(buffer + position + tag * 8) else {
            break;
        };
        let kind = (word >> 56) & 0xff;
        let relative = (word & 0x0fff_ffff) as usize;
        // The `0x48` descriptor is a data chunk *after* the header: for the
        // stock songs `header_size` is 0x48 and the descriptor is at 0x60.
        // Bounding it by the header size silently skipped the audio channel.
        if kind != 0x48 || relative < header_size || relative > 0x0800_0000 {
            continue;
        }
        if limit > 0 && relative + 12 > limit {
            continue;
        }
        let count = mem::u32(buffer + relative + 8).unwrap_or(1) as usize;
        for channel in 0..count.min(8) {
            let at = buffer + relative + 12 + channel * 16;
            if limit > 0 && at + 4 > buffer + limit {
                break;
            }
            let Some(old) = mem::u32(at) else {
                break;
            };
            if old != id && mem::force_write_u32(at, id) {
                changes.push(format!("channel{channel} 0x{old:08x}->0x{id:08x}"));
            }
        }
    }
    Some(changes)
}

/// Finds the `0xbd` marker chunk `(offset, size)` in a parsed ADAT header.
fn awc_marker_extent(header: &[u8]) -> Option<(usize, usize)> {
    if header.len() < 16 || &header[..4] != b"ADAT" {
        return None;
    }
    let flags = u32::from_le_bytes(header[4..8].try_into().ok()?);
    let streams = u32::from_le_bytes(header[8..12].try_into().ok()?) as usize;
    if streams == 0 || streams > 8 {
        return None;
    }
    let mut position = 16usize;
    if flags & 0x0040_0000 != 0 {
        position += 4;
    }
    if flags & 0x0001_0000 != 0 {
        position += streams * 2;
    }
    if flags & 0x0020_0000 != 0 {
        position += (streams + 1) * 4;
    }
    let info_at = position;
    position += streams * 4;
    let mut tag_count = 0usize;
    for index in 0..streams {
        let at = info_at + index * 4;
        let word = u32::from_le_bytes(header.get(at..at + 4)?.try_into().ok()?);
        tag_count += (word >> 29) as usize;
    }
    if tag_count == 0 || tag_count > 4096 {
        return None;
    }
    let mut markers = None;
    for index in 0..tag_count {
        let at = position + index * 8;
        let word = u64::from_le_bytes(header.get(at..at + 8)?.try_into().ok()?);
        if (word >> 56) as u32 == 0xbd {
            markers = Some((
                (word & 0x0fff_ffff) as usize,
                ((word >> 28) & 0x0fff_ffff) as usize,
            ));
        }
    }
    let (rel, size) = markers?;
    if size < 16 {
        return None;
    }
    Some((rel, size))
}

fn awc_marker_summary_bytes(markers: &[u8]) -> String {
    let mut track_id = 0u32;
    let (mut intro, mut outro, mut dj) = (0usize, 0usize, 0usize);
    let (mut beat, mut low, mut medium, mut high) = (0usize, 0usize, 0usize, 0usize);
    let events = markers.len() / 16;
    for chunk in markers.chunks_exact(16) {
        let tag = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let value = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
        match tag {
            0xa6d9_3246 => track_id = value,
            0xda8f_5f53 => intro += 1,
            0x5d40_b28d => outro += 1,
            0x08db_a0f8 => dj += 1,
            0xe89a_e78c => beat += 1,
            0x0c80_1d6c => low += 1,
            0x74e0_6fac => medium += 1,
            0x3a42_3fe8 => high += 1,
            _ => {}
        }
    }
    format!(
        "events={events} trackid=0x{track_id:08x} beats={beat} \
         energy(low={low},medium={medium},high={high}) \
         intro={intro} outro={outro} dj={dj}"
    )
}

/// Describes the `0xbd` marker stream of an in-memory AWC.
fn awc_marker_summary(buffer: usize, limit: usize) -> Option<String> {
    let mut head = [0u8; 16];
    if !mem::bytes(buffer, &mut head) || &head[..4] != b"ADAT" {
        return None;
    }
    let header_size = u32::from_le_bytes(head[12..16].try_into().ok()?) as usize;
    if !(20..=0x4000).contains(&header_size) {
        return None;
    }
    let mut header = vec![0u8; header_size];
    if !mem::bytes(buffer, &mut header) {
        return None;
    }
    let (rel, size) = awc_marker_extent(&header)?;
    if limit > 0 && rel.checked_add(size)? > limit {
        return None;
    }
    let mut markers = vec![0u8; size];
    if !mem::bytes(buffer + rel, &mut markers) {
        return None;
    }
    Some(awc_marker_summary_bytes(&markers))
}

/// Reads the raw `0xBD` marker chunk from a loose AWC file.
fn awc_marker_bytes_file(path: &str, file_size: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 16];
    file.read_exact(&mut head).ok()?;
    if &head[..4] != b"ADAT" {
        return None;
    }
    let header_size = u32::from_le_bytes(head[12..16].try_into().ok()?) as usize;
    if !(20..=0x4000).contains(&header_size) {
        return None;
    }
    let mut header = vec![0u8; header_size];
    file.seek(SeekFrom::Start(0)).ok()?;
    file.read_exact(&mut header).ok()?;
    let (rel, size) = awc_marker_extent(&header)?;
    if rel as u64 + size as u64 > file_size || size == 0 || size > 0x100_000 {
        return None;
    }
    file.seek(SeekFrom::Start(rel as u64)).ok()?;
    let mut markers = vec![0u8; size];
    file.read_exact(&mut markers).ok()?;
    Some(markers)
}

/// Same as `awc_marker_summary`, but reads only the header and marker chunk
/// from a loose file on disk. Used by the playlist serve hook.
fn awc_marker_summary_file(path: &str, file_size: u64) -> Option<String> {
    awc_marker_bytes_file(path, file_size).map(|markers| awc_marker_summary_bytes(&markers))
}

/// `0x142A89670` takes a 5th, stack-passed argument. The bank reader passes 0
/// there (a fallback device object); omitting it leaves garbage on the stack
/// and the function dereferences it (`mov rax,[rbx]` with rbx=1) - a real
/// crash at world load when the first radio stream opens.
/// Stream ids currently declared by an `ADAT` buffer (top-level fields only).
fn awc_stream_ids(buffer: usize) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut head = [0u8; 16];
    if !mem::bytes(buffer, &mut head) || &head[..4] != b"ADAT" {
        return ids;
    }
    let flags = u32::from_le_bytes(head[4..8].try_into().unwrap_or([0; 4]));
    let streams = u32::from_le_bytes(head[8..12].try_into().unwrap_or([0; 4])) as usize;
    let header_size = u32::from_le_bytes(head[12..16].try_into().unwrap_or([0; 4])) as usize;
    if streams == 0 || streams > 64 || !(20..=0x4000).contains(&header_size) {
        return ids;
    }
    let mut position = 16usize;
    if flags & 0x0040_0000 != 0 {
        position += 4;
    }
    if flags & 0x0001_0000 != 0 {
        position += streams * 2;
    }
    if flags & 0x0020_0000 != 0 {
        position += (streams + 1) * 4;
    }
    for index in 0..streams {
        if let Some(packed) = mem::u32(buffer + position + index * 4) {
            ids.push(packed & 0x1fff_ffff);
        }
    }
    ids
}

/// Read-only dump of the compiled metadata bank selected by `marker+0xB4`.
///
/// This is the structure a bank-data overlay has to clone: the bank object,
/// its data block, the sorted 29-bit stream-id array, and the 8-byte child
/// records. We deliberately only read; the first run tells us the block size
/// and the exact `0xBD` record before any write path is added.
fn marker_bank_diag(marker: usize, reference: &[u8; 8], slot: u32) {
    let base = crate::base();
    if base < 0x10000 || marker < 0x10000 {
        return;
    }
    // `0x144FFFA90` writes `{i16 bank_slot, i16 index_word}`. The index word is
    // the position in the sorted id array, NOT the full 32-bit stream id; the
    // resolver and child-record helper both use this 16-bit value.
    let bank_slot = i16::from_le_bytes([reference[0], reference[1]]);
    let index_word = u16::from_le_bytes([reference[2], reference[3]]);
    if bank_slot < 0 {
        log(&format!(
            "[bankdata] slot=0x{slot:08x} marker=0x{marker:x} bank_slot=-1"
        ));
        return;
    }
    let table = u64_at(base + RVA_METADATA_BANK_TABLE).unwrap_or(0) as usize;
    if table < 0x10000 {
        log(&format!(
            "[bankdata] slot=0x{slot:08x} marker=0x{marker:x} bank_slot={bank_slot} table=0"
        ));
        return;
    }
    let bank = table + bank_slot as usize * METADATA_BANK_STRIDE;
    let block = u64_at(bank + 8).unwrap_or(0) as usize;
    let child_source = u64_at(block + 0x30).unwrap_or(0) as usize;
    if block < 0x10000 || child_source < 0x10000 || index_word == 0xffff {
        log(&format!(
            "[bankdata] slot=0x{slot:08x} marker=0x{marker:x} bank_slot={bank_slot} table=0x{table:x} bank=0x{bank:x} block=0x{block:x} child_source=0x{child_source:x} index=0x{index_word:04x} skipped"
        ));
        return;
    }
    log(&format!(
        "[bankdata] call slot=0x{slot:08x} bank_slot={bank_slot} index=0x{index_word:04x} block=0x{block:x} child_source=0x{child_source:x}"
    ));
    let records_fn: unsafe extern "C" fn(usize, i32) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_CHILD_RECORDS) };
    let records = unsafe { records_fn(block + 0x30, index_word as i32) };
    // The resolver first reads the packed id (child count in the top 3 bits)
    // and then scans that stream's child records for the low-byte tag.
    let id_array = u64_at(block + 0x40).unwrap_or(0) as usize;
    let packed_id = u32_at(id_array + index_word as usize * 4).unwrap_or(0);
    let child_count = packed_id >> 29;
    let select_fn: unsafe extern "C" fn(usize, i32, u32) -> i32 =
        unsafe { std::mem::transmute(base + RVA_METADATA_CHILD_SELECT) };
    let selected = unsafe { select_fn(block + 0x30, index_word as i32, 0xd4cb98bd) };
    let mut selected_text = String::new();
    if selected >= 0 && records >= 0x10000 {
        if let Some(packed) = u64_at(records + selected as usize * 8) {
            selected_text = format!(
                " selected=0x{selected:x} packed=0x{packed:016x} tag=0x{:02x} off=0x{:x} size=0x{:x}",
                (packed >> 56) & 0xff,
                packed & 0x0fff_ffff,
                (packed >> 28) & 0x0fff_ffff
            );
        }
    }
    let mut children = String::new();
    if records >= 0x10000 {
        for i in 0..12usize {
            let Some(packed) = u64_at(records + i * 8) else {
                break;
            };
            let offset = packed & 0x0fff_ffff;
            let size = (packed >> 28) & 0x0fff_ffff;
            let tag = (packed >> 56) & 0xff;
            children.push_str(&format!(
                " (i={i} tag=0x{tag:02x} off=0x{offset:x} size=0x{size:x})"
            ));
        }
    }
    log(&format!(
        "[bankdata] slot=0x{slot:08x} marker=0x{marker:x} bank_slot={bank_slot} table=0x{table:x} bank=0x{bank:x} block=0x{block:x} index=0x{index_word:04x} packed_id=0x{packed_id:08x} child_count={child_count}{selected_text} records=0x{records:x} bank_head=[{}] block_head=[{}] children=[{children}]",
        read_hex(bank, 0x30),
        read_hex(block, 0x40)
    ));
}

/// Reproduce the marker parser's prelude and return the current metadata object
/// plus its two marker-bank ids. Used by the optional bank write path.
fn marker_indices(program: usize) -> Option<(usize, [u32; 2])> {
    let base = crate::base();
    if base < 0x10000 || program < 0x10000 {
        return None;
    }
    let carrier = u64_at(program + 0x318)? as usize;
    let marker = u64_at(carrier + 0x48)? as usize;
    let track = u64_at(program + PROGRAM_CURRENT_TRACK)? as usize;
    if marker < 0x10000 || track < 0x10000 {
        return None;
    }
    let handle = u32_at(track + 0xC)?;
    let key_fn: unsafe extern "C" fn(u32, *mut u32) =
        unsafe { std::mem::transmute(base + RVA_TRACK_HANDLE_KEY) };
    let obj_fn: unsafe extern "C" fn(u32) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_OBJECT) };
    let get_fn: unsafe extern "C" fn(u32) -> usize =
        unsafe { std::mem::transmute(base + RVA_OBJECT_BY_KEY) };
    let parse_fn: unsafe extern "C" fn(usize, *mut u8) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_PARSE) };
    let mut key = 0u32;
    unsafe { key_fn(handle, &mut key) };
    let obj = unsafe { obj_fn(key) };
    if obj < 0x10000 {
        return None;
    }
    let count = u8_at(obj + 5).unwrap_or(0).min(2);
    let mut indices = [u32::MAX; 2];
    for i in 0..count as usize {
        let hash = u32_at(obj + 6 + i * 4)?;
        let mut child_key = 0u32;
        unsafe { key_fn(hash, &mut child_key) };
        let child = unsafe { get_fn(child_key) };
        if child < 0x10000 || u8_at(child).unwrap_or(0) != 0x0C {
            continue;
        }
        let mut parsed = [0u8; 0x100];
        let cursor = unsafe { parse_fn(child, parsed.as_mut_ptr()) };
        if cursor >= 0x10000 {
            indices[i] = u32_at(cursor + 4).unwrap_or(u32::MAX);
        }
    }
    Some((marker, indices))
}

/// Experimental native bank overlay: replace the selected `0xBD` child payload
/// with the same sparse section array the vector bridge uses, then let the
/// native parser build the timelines. Off unless `marker_bank_write=on`.
fn write_custom_bank_events(program: usize, slot: u32) -> bool {
    let Some((name, bpm_milli, duration_ms)) = crate::library::marker_grid(slot) else {
        return false;
    };
    if duration_ms == 0 {
        return false;
    }
    let Some((marker, indices)) = marker_indices(program) else {
        log(&format!(
            "[bankwrite] skip slot=0x{slot:08x} \"{name}\": marker prelude unavailable"
        ));
        return false;
    };
    let base = crate::base();
    let ref_fn: unsafe extern "C" fn(*mut u8, usize, u32) -> u8 =
        unsafe { std::mem::transmute(base + RVA_MARKER_REF) };
    let records_fn: unsafe extern "C" fn(usize, i32) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_CHILD_RECORDS) };
    let select_fn: unsafe extern "C" fn(usize, i32, u32) -> i32 =
        unsafe { std::mem::transmute(base + RVA_METADATA_CHILD_SELECT) };
    // Prefer the loose AWC's own 0xBD event bytes: they already carry
    // TRACKID/INTRO/OUTRO/energy/BEAT in the native 16-byte format. Fall back
    // to the BPM section array only when the file or chunk is unavailable.
    let awc_markers = crate::library::awc_path(&name).and_then(|path| {
        let size = std::fs::metadata(&path).ok()?.len();
        awc_marker_bytes_file(&path, size)
    });
    const TAG_BEAT: u32 = 0xe89a_e78c;
    let (source, events) = match awc_markers {
        Some(markers) => {
            // Keep every non-BEAT event (TRACKID/INTRO/OUTRO/energy/DJ) from
            // the AWC, but replace its full beat grid with sparse sections.
            // The AWC stores the section count as a float in +4; the compiled
            // parser reads it as a u32 from +0xC, so raw copying would make a
            // 255-beat grid look like 8 beats per section (640 BPM).
            let (sections, _) = beat_sections_for(bpm_milli, duration_ms);
            if sections.len() < 2 {
                return false;
            }
            let mut list: Vec<[u8; 16]> = Vec::new();
            for chunk in markers.chunks_exact(16) {
                let tag = u32::from_le_bytes(chunk[0..4].try_into().unwrap_or([0; 4]));
                if tag == TAG_BEAT {
                    continue;
                }
                let mut event = [0u8; 16];
                event.copy_from_slice(chunk);
                list.push(event);
            }
            for (position_ms, beats) in &sections {
                let frames = (*position_ms as u64 * 48) as u32;
                let mut event = [0u8; 16];
                event[0..4].copy_from_slice(&TAG_BEAT.to_le_bytes());
                event[8..12].copy_from_slice(&frames.to_le_bytes());
                event[12..16].copy_from_slice(&beats.to_le_bytes());
                list.push(event);
            }
            list.sort_by_key(|event| u32::from_le_bytes(event[8..12].try_into().unwrap_or([0; 4])));
            ("awc+bpm", list.concat())
        }
        None => {
            let (sections, _) = beat_sections_for(bpm_milli, duration_ms);
            if sections.len() < 2 {
                return false;
            }
            let mut blob = Vec::with_capacity(sections.len() * 16);
            for (position_ms, beats) in &sections {
                let frames = (*position_ms as u64 * 48) as u32;
                blob.extend_from_slice(&TAG_BEAT.to_le_bytes());
                blob.extend_from_slice(&0u32.to_le_bytes());
                blob.extend_from_slice(&frames.to_le_bytes());
                blob.extend_from_slice(&beats.to_le_bytes());
            }
            ("bpm", blob)
        }
    };
    if events.is_empty() || events.len() % 16 != 0 {
        return false;
    }

    for index in indices {
        if index == u32::MAX {
            continue;
        }
        let mut reference = [0u8; 8];
        reference[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let ok = unsafe { ref_fn(reference.as_mut_ptr(), marker, index) };
        if ok == 0 {
            continue;
        }
        let bank_slot = i16::from_le_bytes([reference[0], reference[1]]);
        let index_word = u16::from_le_bytes([reference[2], reference[3]]);
        if bank_slot < 0 || index_word == 0xffff {
            continue;
        }
        let table = u64_at(base + RVA_METADATA_BANK_TABLE).unwrap_or(0) as usize;
        if table < 0x10000 {
            continue;
        }
        let bank = table + bank_slot as usize * METADATA_BANK_STRIDE;
        let block = u64_at(bank + 8).unwrap_or(0) as usize;
        let child_source = u64_at(block + 0x30).unwrap_or(0) as usize;
        if block < 0x10000 || child_source < 0x10000 {
            continue;
        }
        let selected = unsafe { select_fn(block + 0x30, index_word as i32, 0xd4cb98bd) };
        let records = unsafe { records_fn(block + 0x30, index_word as i32) };
        if selected < 0 || records < 0x10000 {
            continue;
        }
        let Some(packed) = u64_at(records + selected as usize * 8) else {
            continue;
        };
        let offset = packed & 0x0fff_ffff;
        let size = (packed >> 28) & 0x0fff_ffff;
        let tag = (packed >> 56) & 0xff;
        if tag != 0xbd {
            continue;
        }
        if events.len() as u64 > size {
            log(&format!(
                "[bankwrite] skip slot=0x{slot:08x} \"{name}\": child size 0x{size:x} < events 0x{:x}",
                events.len()
            ));
            return false;
        }
        let data = child_source + offset as usize;
        if !mem::write_bytes(data, &events) {
            log(&format!(
                "[bankwrite] fail slot=0x{slot:08x} \"{name}\": child data 0x{data:x} not writable"
            ));
            return false;
        }
        let new_packed = (packed & !(0x0fff_ffffu64 << 28)) | ((events.len() as u64) << 28);
        if !mem::write_u64(records + selected as usize * 8, new_packed) {
            log(&format!(
                "[bankwrite] fail slot=0x{slot:08x} \"{name}\": child record 0x{:x} not writable",
                records + selected as usize * 8
            ));
            return false;
        }
        log(&format!(
            "[bankwrite] slot=0x{slot:08x} \"{name}\" source={source} bank_slot={bank_slot} index=0x{index_word:04x} selected=0x{selected:x} data=0x{data:x} events={} bytes={} old_size=0x{size:x} new_size=0x{:x}",
            events.len() / 16,
            events.len(),
            events.len()
        ));
        return true;
    }
    false
}

/// Reproduces the marker parser's prelude for one program and logs the two
/// marker-bank indices it derives from the track's type-8 metadata record.
/// The parser early-outs at `0x1871C09` when both indices are `0xffffffff`,
/// which a custom record can hit when it has no marker bank child. This is
/// diagnostic only.
fn marker_resolution_diag(program: usize, slot: u32) {
    let base = crate::base();
    if base < 0x10000 {
        return;
    }
    let track = u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    if track < 0x10000 {
        return;
    }
    let handle = u32_at(track + 0xC).unwrap_or(0);
    let key_fn: unsafe extern "C" fn(u32, *mut u32) =
        unsafe { std::mem::transmute(base + RVA_TRACK_HANDLE_KEY) };
    let obj_fn: unsafe extern "C" fn(u32) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_OBJECT) };
    let get_fn: unsafe extern "C" fn(u32) -> usize =
        unsafe { std::mem::transmute(base + RVA_OBJECT_BY_KEY) };
    let parse_fn: unsafe extern "C" fn(usize, *mut u8) -> usize =
        unsafe { std::mem::transmute(base + RVA_METADATA_PARSE) };
    let ref_fn: unsafe extern "C" fn(*mut u8, usize, u32) -> u8 =
        unsafe { std::mem::transmute(base + RVA_MARKER_REF) };
    let child_fn: unsafe extern "C" fn(*mut u8, *mut u8) =
        unsafe { std::mem::transmute(base + RVA_MARKER_CHILD) };
    let time_fn: unsafe extern "C" fn(*mut u8, *mut u8) -> usize =
        unsafe { std::mem::transmute(base + RVA_MARKER_TIMEBASE) };

    let mut key = 0u32;
    unsafe { key_fn(handle, &mut key) };
    let obj = unsafe { obj_fn(key) };
    if obj < 0x10000 {
        log(&format!(
            "[markers] resolve slot=0x{slot:08x} track=0x{track:x} handle=0x{handle:08x} key=0x{key:08x} obj=0"
        ));
        return;
    }
    let head = read_hex(obj, 0x20);
    let count = u8_at(obj + 5).unwrap_or(0);
    let mut indices = [u32::MAX; 2];
    let mut details = String::new();
    for i in 0..(count.min(2) as usize) {
        let hash = u32_at(obj + 6 + i * 4).unwrap_or(0);
        let mut child_key = 0u32;
        unsafe { key_fn(hash, &mut child_key) };
        let child = unsafe { get_fn(child_key) };
        let kind = if child >= 0x10000 {
            u8_at(child).unwrap_or(0)
        } else {
            0
        };
        let mut parsed = [0u8; 0x100];
        let cursor = if child >= 0x10000 && kind == 0x0C {
            unsafe { parse_fn(child, parsed.as_mut_ptr()) }
        } else {
            0
        };
        let value = if cursor >= 0x10000 {
            u32_at(cursor + 4).unwrap_or(u32::MAX)
        } else {
            u32::MAX
        };
        indices[i] = value;
        details.push_str(&format!(
            " [i={i} hash=0x{hash:08x} key=0x{child_key:08x} obj=0x{child:x} kind=0x{kind:02x} cursor=0x{cursor:x} value=0x{value:08x}]"
        ));
    }
    log(&format!(
        "[markers] resolve slot=0x{slot:08x} handle=0x{handle:08x} key=0x{key:08x} obj=0x{obj:x} count={count} idx=(0x{:08x},0x{:08x}){details} head={head}",
        indices[0], indices[1]
    ));
    if indices[0] == u32::MAX && indices[1] == u32::MAX {
        log(&format!(
            "[markers] early-out slot=0x{slot:08x}: both bank indices 0xffffffff, native parser builds no timelines"
        ));
        return;
    }

    let marker = {
        let carrier = u64_at(program + 0x318).unwrap_or(0) as usize;
        if carrier >= 0x10000 {
            u64_at(carrier + 0x48).unwrap_or(0) as usize
        } else {
            0
        }
    };
    if marker < 0x10000 {
        return;
    }
    for index in indices {
        if index == u32::MAX {
            continue;
        }
        let mut reference = [0u8; 8];
        reference[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let ok = unsafe { ref_fn(reference.as_mut_ptr(), marker, index) };
        if ok != 0 {
            marker_bank_diag(marker, &reference, slot);
        }
        let mut out = [0u8; 16];
        let mut timebase = [0u8; 16];
        let mut object = 0usize;
        let mut events = 0u32;
        let mut data = 0u64;
        if ok != 0 {
            unsafe { child_fn(reference.as_mut_ptr(), out.as_mut_ptr()) };
            events = u32_at(out.as_ptr() as usize).unwrap_or(0) >> 4;
            data = u64_at(out.as_ptr() as usize + 8).unwrap_or(0);
            if data >= 0x10000 {
                object = unsafe { time_fn(reference.as_mut_ptr(), timebase.as_mut_ptr()) };
            }
        }
        let rate = if object >= 0x10000 {
            u16_at(object + 8).unwrap_or(0)
        } else {
            0
        };
        let mut event_head = String::new();
        if data >= 0x10000 {
            for i in 0..(events.min(6) as usize) {
                let at = data as usize + i * 16;
                event_head.push_str(&format!(
                    " (tag=0x{:08x},v=0x{:08x},pos={},n={})",
                    u32_at(at).unwrap_or(0),
                    u32_at(at + 4).unwrap_or(0),
                    u32_at(at + 8).unwrap_or(0) as i32,
                    u32_at(at + 12).unwrap_or(0)
                ));
            }
        }
        log(&format!(
            "[markers] bank slot=0x{slot:08x} index=0x{index:08x} ok={ok} ref={:08x?} events={events} data=0x{data:x} object=0x{object:x} rate={rate} head=[{event_head}]",
            reference
        ));
    }
}

/// Build the `program+0xC8/+0xCC/+0xD0` beat timeline for a custom song.
///
/// Stock songs get their `BEAT` sections from the compiled `markers` metadata
/// child. A loose custom AWC has no such child, and even the donor provider's
/// child carries the donor's sections, so the parser leaves the timeline empty
/// (or donor-shaped). The parser detour runs *before* the caller invokes
/// `0x245B240`, so appending here is enough for the live beat consumer.
///
/// Native `BEAT` values are section beat counts, not zeros. A full 1-beat grid
/// would make the consumer's phase span one beat and its 1..4 index would only
/// toggle; this writes sparse 64-beat sections instead, which reproduces the
/// native clock (BPM stays exact and the phase cycles 1..4 once per beat).
/// Sparse native-shaped `BEAT` sections: `(position_ms, beats_to_next)`.
fn beat_sections_for(bpm_milli: u32, duration_ms: u32) -> (Vec<(u32, u32)>, u32) {
    let step = if bpm_milli > 0 {
        60000.0 / (bpm_milli as f64 / 1000.0)
    } else {
        500.0
    };
    let total_beats = ((duration_ms as f64 / step).floor() as u32).max(1);
    let mut sections: Vec<(u32, u32)> = Vec::new();
    let mut beat = 0u32;
    while beat < total_beats {
        let value = (total_beats - beat).min(64);
        sections.push(((beat as f64 * step).round() as u32, value));
        beat += value;
    }
    // Native tracks end with a short tail record so the last real section has a
    // next position. Keep it at the musical end rather than the file duration.
    let end = (total_beats as f64 * step).round() as u32;
    if sections.last().map(|entry| entry.0) != Some(end) {
        sections.push((end, 1));
    }
    (sections, total_beats)
}

fn inject_custom_beats(program: usize, slot: u32) {
    let Some((name, bpm_milli, duration_ms)) = crate::library::marker_grid(slot) else {
        return;
    };
    if duration_ms == 0 {
        log(&format!(
            "[markers] inject skip slot=0x{slot:08x} \"{name}\": no duration"
        ));
        return;
    }
    let (sections, total_beats) = beat_sections_for(bpm_milli, duration_ms);
    if sections.len() < 2 {
        return;
    }

    let cap = u32_at(program + 0xC8).unwrap_or(0);
    let needed = sections.len() as u32;
    if cap < needed {
        let grow: unsafe extern "C" fn(usize, u32) =
            unsafe { std::mem::transmute(crate::base() + RVA_VECTOR_GROW8) };
        unsafe { grow(program + 0xC8, needed) };
    }
    let data = u64_at(program + 0xD0).unwrap_or(0) as usize;
    if data < 0x1_0000 {
        log(&format!(
            "[markers] inject skip slot=0x{slot:08x} \"{name}\": beat vector has no data"
        ));
        return;
    }
    for (index, (position, value)) in sections.iter().enumerate() {
        if !mem::write_u32(data + index * 8, *position)
            || !mem::write_u32(data + index * 8 + 4, *value)
        {
            log(&format!(
                "[markers] inject failed slot=0x{slot:08x} \"{name}\": entry {index} not writable"
            ));
            return;
        }
    }
    mem::write_u32(program + 0xCC, needed);
    let count = MARKER_INJECTED.fetch_add(1, Ordering::Relaxed);
    if count < 8 || count % 32 == 0 {
        log(&format!(
            "[markers] inject slot=0x{slot:08x} \"{name}\" bpm={:.3} sections={} beats={} dur={}ms head=[{}]",
            bpm_milli as f64 / 1000.0,
            sections.len(),
            total_beats,
            duration_ms,
            sections
                .iter()
                .take(3)
                .map(|(position, value)| format!("({position},{value})"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
}

/// `0x18718E0` is the `0xBD` marker parser. It is skipped entirely when
/// `track+0x3A0` is nonzero; BEAT/TRACKID have their own `+0x3A2`/`+0x3A1`
/// gates. Call the original, inject the custom beat timeline, then log the
/// mood/beat timeline counts it built.
unsafe extern "C" fn marker_parse_detour(program: usize) {
    let n = HOOK_MARKER_PARSE.fetch_add(1, Ordering::Relaxed);
    if program < 0x1_0000 {
        return;
    }
    let track = u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    let slot = if track >= 0x1_0000 {
        u32_at(track + 8).unwrap_or(0)
    } else {
        0
    };
    let is_custom = slot != 0 && crate::library::marker_grid(slot).is_some();
    let bank_written = is_custom
        && CONFIG.get().is_some_and(|c| c.marker_bank_write)
        && write_custom_bank_events(program, slot);
    let original = MARKER_PARSE_ORIG.load(Ordering::Acquire);
    if original != 0 {
        let call: unsafe extern "C" fn(usize) = unsafe { std::mem::transmute(original) };
        unsafe { call(program) };
    }
    if is_custom && CONFIG.get().is_some_and(|c| c.marker_bank_write) {
        let mood = (
            u32_at(program + 0xA8).unwrap_or(0),
            u32_at(program + 0xAC).unwrap_or(0),
            u64_at(program + 0xB0).unwrap_or(0) as usize,
        );
        let beat = (
            u32_at(program + 0xC8).unwrap_or(0),
            u32_at(program + 0xCC).unwrap_or(0),
            u64_at(program + 0xD0).unwrap_or(0) as usize,
        );
        let mut head = String::new();
        if beat.2 >= 0x1_0000 {
            for i in 0..(beat.1.min(4) as usize) {
                head.push_str(&format!(
                    " ({},{})",
                    u32_at(beat.2 + i * 8).unwrap_or(0),
                    u32_at(beat.2 + i * 8 + 4).unwrap_or(0)
                ));
            }
        }
        log(&format!(
            "[bankwrite] native slot=0x{slot:08x} mood={mood:?} beat={beat:?} head=[{head}]"
        ));
    }
    if slot != 0 && !bank_written {
        inject_custom_beats(program, slot);
    } else if bank_written {
        log(&format!(
            "[bankwrite] vector skipped slot=0x{slot:08x}: native bank timeline is authoritative"
        ));
    }
    if n >= 16 && !is_custom {
        return;
    }
    let gate0 = u32_at(program + 0x3A0).unwrap_or(0);
    let gate1 = u32_at(program + 0x3A1).unwrap_or(0);
    let gate2 = u32_at(program + 0x3A2).unwrap_or(0);
    let carrier = u64_at(program + 0x318).unwrap_or(0) as usize;
    let marker = if carrier >= 0x1_0000 {
        u64_at(carrier + 0x48).unwrap_or(0) as usize
    } else {
        0
    };
    let track = u64_at(program + PROGRAM_CURRENT_TRACK).unwrap_or(0) as usize;
    let slot = if track >= 0x1_0000 {
        u32_at(track + 8).unwrap_or(0)
    } else {
        0
    };
    // The stock loader fills this marker object; `0x144FFFA90` reads its
    // 16-bit count at +0xB4. A loose AWC with an empty object has count 0 and
    // the parser builds no timelines even though the file's 0xBD chunk exists.
    let marker_count = if marker >= 0x1_0000 {
        mem::u16(marker + 0xB4).unwrap_or(0)
    } else {
        0
    };
    let marker_head = if marker >= 0x1_0000 {
        read_hex(marker, 0x20)
    } else {
        "-".into()
    };
    // Both data fields are 64-bit pointers; reading only the low dword made the
    // first preview read a truncated address and print zeros even when the
    // consumer was already using the entries.
    let mood = (
        u32_at(program + 0xA8).unwrap_or(0),
        u32_at(program + 0xAC).unwrap_or(0),
        u64_at(program + 0xB0).unwrap_or(0) as usize,
    );
    let beat = (
        u32_at(program + 0xC8).unwrap_or(0),
        u32_at(program + 0xCC).unwrap_or(0),
        u64_at(program + 0xD0).unwrap_or(0) as usize,
    );
    let mut beat_head = String::new();
    if beat.2 >= 0x1_0000 {
        for i in 0..(beat.1.min(4) as usize) {
            beat_head.push_str(&format!(
                " ({},{})",
                u32_at(beat.2 as usize + i * 8).unwrap_or(0),
                u32_at(beat.2 as usize + i * 8 + 4).unwrap_or(0)
            ));
        }
    }
    let mut mood_head = String::new();
    if mood.2 >= 0x1_0000 {
        for i in 0..(mood.1.min(3) as usize) {
            mood_head.push_str(&format!(
                " ({},{},{})",
                u32_at(mood.2 as usize + i * 12).unwrap_or(0),
                u32_at(mood.2 as usize + i * 12 + 4).unwrap_or(0),
                u32_at(mood.2 as usize + i * 12 + 8).unwrap_or(0)
            ));
        }
    }
    log(&format!(
        "[markers] parsed program=0x{program:x} slot=0x{slot:08x} gate3a0={gate0} gate3a1={gate1} gate3a2={gate2} carrier=0x{carrier:x} marker=0x{marker:x} count={marker_count} head={marker_head} mood={mood:?} beat={beat:?} mood_head=[{mood_head}] beat_head=[{beat_head}]"
    ));
    if n < 8 || is_custom {
        marker_resolution_diag(program, slot);
    }
}

/// Runs at the resource-header parser before it walks the `ADAT` stream table.
/// This is where a redirected donor file can be given the requested song's
/// channel id, before the engine resolves the channel.
unsafe extern "C" fn before_adat_parse(regs: *mut Regs) {
    HOOK_ADAT_PARSE.fetch_add(1, Ordering::Relaxed);
    let Some(c) = CONFIG.get() else {
        return;
    };
    if !c.patch_awc_id {
        return;
    }
    let r = unsafe { &*regs };
    let Some(buffer) = mem::u64(r.rcx as usize) else {
        return;
    };
    let buffer = buffer as usize;
    if buffer < 0x10000 || !is_adat(buffer) {
        return;
    }
    let name = LAST_AWC_REQUEST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(name) = name else {
        return;
    };
    let lower = name.to_ascii_lowercase();
    if !lower.contains("radiostation") {
        return;
    }
    // Only names the redirect actually rewrote may be patched to a new id.
    if c.redirect_awc
        && !c.redirect_awc_from.is_empty()
        && !lower.contains(&c.redirect_awc_from.to_ascii_lowercase())
    {
        return;
    }

    // Only rewrite the donated file: it must still carry the redirect target's
    // id. This keeps unrelated ADAT files out of the patch.
    if c.redirect_awc && !c.redirect_awc_to.is_empty() {
        let donor = song_id(&c.redirect_awc_to);
        if !awc_stream_ids(buffer).contains(&donor) {
            return;
        }
    }

    let first = {
        let mut seen = SEEN_ADAT_PARSE.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        set.len() < 4096 && set.insert(buffer)
    };
    if first {
        log(&format!(
            "[awc] parse buffer=0x{buffer:x} ids={:?} head={}",
            awc_stream_ids(buffer),
            read_hex(buffer, 0x30)
        ));
    }
    let id = song_id(&name);
    match patch_awc_ids(buffer, 0, id) {
        Some(changes) if changes.is_empty() => {}
        Some(changes) => log(&format!(
            "[awc] id patch \"{name}\" -> 0x{id:08x}: {}",
            changes.join(", ")
        )),
        None => {
            if first {
                log(&format!(
                    "[awc] id patch \"{name}\" -> 0x{id:08x}: header not parsable"
                ));
            }
        }
    }
}

type DeviceOpenFn = unsafe extern "C" fn(usize, usize, usize, usize, usize) -> usize;

static HOST_PROBED: AtomicUsize = AtomicUsize::new(0);

/// Relative/virtual path forms to try for this DLL. The absolute path is
/// derived from SELF_PATH at runtime instead of being hardcoded.
const HOST_PROBE_PATHS: &[&str] = &[
    "platform:/mods/extended-radios.dll",
    "platform:/extended-radios.dll",
    "platform:/data/extended-radios.dll",
    "file:/mods/extended-radios.dll",
    "common:/mods/extended-radios.dll",
    "audio:/mods/extended-radios.dll",
    "mods/extended-radios.dll",
    "extended-radios.dll",
    "/extended-radios.dll",
];

unsafe fn probe_host_paths(open: DeviceOpenFn) {
    if HOST_PROBED.swap(1, Ordering::AcqRel) != 0 {
        return;
    }
    let mut candidates: Vec<String> = Vec::new();
    if let Some(self_path) = crate::SELF_PATH.get() {
        let raw = self_path.display().to_string();
        if !raw.is_empty() {
            candidates.push(raw.clone());
            candidates.push(raw.replace('/', "\\"));
        }
    }
    candidates.extend(HOST_PROBE_PATHS.iter().map(|path| (*path).to_string()));
    for candidate in &candidates {
        let Ok(text) = CString::new(candidate.as_str()) else {
            continue;
        };
        let mut status: u32 = 0xdead_beef;
        let mut size: u64 = 0;
        let _ = unsafe {
            open(
                &mut status as *mut u32 as usize,
                text.as_ptr() as usize,
                &mut size as *mut u64 as usize,
                1,
                0,
            )
        };
        log(&format!(
            "[host] \"{candidate}\" status=0x{status:08x} size=0x{size:x}"
        ));
    }
}

static PLAYLIST_LOGGED: AtomicUsize = AtomicUsize::new(0);
static PLAYLIST_SKIPPED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
/// Per-leaf serve count. The log marks a re-open (`reopen=1..`) so a
/// station-switch-back that re-opens the same loose AWC is visible without
/// capping the whole-run serve history.
static SERVED_LEAF_REOPENS: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// Normalize a device path or builder name to `core.radiostation.<folder>\<leaf>`.
fn bank_key(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    let start = lower.find("core.radiostation.").unwrap_or(0);
    let mut key = &lower[start..];
    if let Some(end) = key.rfind(".awc") {
        key = &key[..end];
    }
    key.to_string()
}

fn playlist_scan(dir: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut add = |dir: &std::path::Path| {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_awc = path
                    .extension()
                    .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("awc"))
                    .unwrap_or(false);
                if is_awc {
                    files.push(path.display().to_string());
                }
            }
        }
    };
    let root = std::path::Path::new(dir);
    add(root);
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                add(&path);
            }
        }
    }
    files.sort();
    files
}

/// Number of `.awc` files in the playlist folder.
pub fn playlist_count(dir: &str) -> usize {
    playlist_files(dir).len()
}

/// Leaf -> loose AWC path. Scanned once at startup: the AWC stream-open hook
/// runs on the audio thread, so it must never walk the filesystem per request.
static PLAYLIST_FILES: OnceLock<HashMap<String, String>> = OnceLock::new();

fn playlist_files(dir: &str) -> &'static HashMap<String, String> {
    PLAYLIST_FILES.get_or_init(|| {
        let mut map = HashMap::new();
        for file in playlist_scan(dir) {
            let path = std::path::Path::new(&file);
            if let Some(stem) = path.file_stem() {
                map.insert(stem.to_string_lossy().to_ascii_lowercase(), file);
            }
        }
        map
    })
}

/// Lower-case bank leaf (the last component of a bank key).
fn leaf_name(key: &str) -> &str {
    key.rsplit(['\\', '/']).next().unwrap_or(key)
}

/// The station folder from a `Core.RadioStation.<folder>\<leaf>` key.
fn source_folder(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    let at = lower.find("radiostation.")? + "radiostation.".len();
    let rest = &lower[at..];
    let end = rest.find(['\\', '/']).unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_string())
}

fn source_allowed(config: &crate::Config, key: &str) -> bool {
    if config.trace_source_station.is_empty() {
        return true;
    }
    let Some(source) = source_folder(key) else {
        return true;
    };
    config
        .trace_source_station
        .split(',')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .any(|part| part == source)
}

fn is_donor_handle(config: &crate::Config, hash: u32) -> bool {
    let key = hash & 0x7fff_ffff;
    config
        .experiment_entries
        .iter()
        .any(|handle| *handle == hash || (*handle & 0x7fff_ffff) == key)
}

fn donor_leaf_for_slot(slot: u32) -> Option<String> {
    CONFIG
        .get()?
        .donor_slots
        .iter()
        .find(|(key, _)| *key == slot)
        .map(|(_, leaf)| leaf.clone())
}

/// True when `leaf` is covered by a synthetic donor file. `leaves.txt` is the
/// authoritative list; older bundles without it fall back to the slot map.
fn is_donor_leaf(config: &crate::Config, leaf: &str) -> bool {
    if !config.donor_leaves.is_empty() {
        return config
            .donor_leaves
            .iter()
            .any(|known| known.eq_ignore_ascii_case(leaf));
    }
    config
        .donor_slots
        .iter()
        .any(|(_, known)| known.eq_ignore_ascii_case(leaf))
}

/// Prefer a file generated specifically for this donor leaf
/// (`<playlist_dir>\<leaf>.awc`), so its AWC already declares the right id.
fn playlist_leaf_file(dir: &str, leaf: &str) -> Option<String> {
    playlist_files(dir).get(&leaf.to_ascii_lowercase()).cloned()
}

/// Optionally turn an absolute file under the loader's `mods` folder into a
/// `mods\...` relative device path. Both forms work, but the mods-relative form
/// goes through the title's mod-device bookkeeping.
fn serve_path(file: &str) -> String {
    if !CONFIG.get().is_some_and(|c| c.playlist_relative) {
        return file.to_string();
    }
    let Some(self_path) = crate::SELF_PATH.get() else {
        return file.to_string();
    };
    let Some(mods) = self_path.parent() else {
        return file.to_string();
    };
    if !mods
        .file_name()
        .map(|name| name.to_string_lossy().eq_ignore_ascii_case("mods"))
        .unwrap_or(false)
    {
        return file.to_string();
    }
    let path = std::path::Path::new(file);
    let Ok(relative) = path.strip_prefix(mods) else {
        return file.to_string();
    };
    format!("mods\\{}", relative.to_string_lossy().replace('/', "\\"))
}

/// Wraps the streaming bank reader's device open (`call 0x142A89670`). The
/// title's own bank reader reaches this call for every AWC it streams. We let
/// the real open run, inspect the mapping it produced (out pointer in `r8`),
/// patch the channel id if it is a radio song, and then skip the duplicate call
/// the thunk would make. `r9b` is the "mapped" flag passed by the caller.
unsafe extern "C" fn at_awc_stream_open(regs: *mut Regs) {
    HOOK_AWC_STREAM.fetch_add(1, Ordering::Relaxed);
    let r = unsafe { &mut *regs };
    let Some(path) = read_cstr(r.rdx as usize, 260) else {
        r.rax = 0;
        return;
    };
    let lower = path.to_ascii_lowercase();
    if !lower.contains("radiostation") || !lower.contains(".awc") {
        r.rax = 0;
        return;
    }

    let base = crate::base();
    if base == 0 {
        r.rax = 0;
        return;
    }
    let Some(config) = CONFIG.get() else {
        r.rax = 0;
        return;
    };
    let open: DeviceOpenFn = unsafe { std::mem::transmute(base + RVA_DEVICE_OPEN) };
    if config.probe_host_paths {
        unsafe { probe_host_paths(open) };
        // Diagnostic only: let the thunk perform the real open.
        r.rax = 0;
        return;
    }
    // Production playlist: when the appended donor is scheduled on the target
    // station, serve the next loose AWC instead of the donor's mounted bank.
    // The station gate keeps the donor's native station untouched.
    if config.serve_playlist {
        let leaf = config.serve_playlist_leaf.to_ascii_lowercase();
        let leaf_ok = leaf.is_empty() || lower.contains(&leaf);
        let required = if config.serve_playlist_match.is_empty() {
            true
        } else {
            config
                .serve_playlist_match
                .split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .filter(|part| !part.is_empty())
                .any(|part| lower.contains(&part))
        };
        let excluded = !config.serve_playlist_exclude.is_empty()
            && config
                .serve_playlist_exclude
                .split(',')
                .map(|part| part.trim().to_ascii_lowercase())
                .any(|part| !part.is_empty() && lower.contains(&part));
        let station = player_hash();
        let matches_station =
            config.serve_playlist_station == 0 || station == config.serve_playlist_station;
        if matches_station
            && leaf_ok
            && required
            && !excluded
            && !config.serve_playlist_dir.is_empty()
        {
            let key = bank_key(&path);
            let leaf = leaf_name(&key);
            let source = source_folder(&key).unwrap_or_else(|| "?".into());
            let log_source = source_allowed(config, &key);
            let donor = is_donor_leaf(config, leaf);
            if let Some(file) = playlist_leaf_file(&config.serve_playlist_dir, leaf) {
                let file = serve_path(&file);
                // The low byte of r9 selects the path branch in the device open
                // (0x2A89670, `test r9b,r9b`): 1 resolves the path against the
                // RPF/mod mount table, 0 treats it as a verbatim host path.
                // Native radio uses 1 because it names an RPF member. An
                // *absolute* host file is a plain host path and should skip the
                // mount resolver (0); only the `mods\...` relative form still
                // needs resolution. (Verifying whether this changes re-seek
                // granularity is part of the jumpback A/B.)
                let relative = file.starts_with("mods\\") || file.starts_with("mods/");
                let serve_flag = if relative { r.r9 as usize } else { 0usize };
                let Ok(serve) = CString::new(file.clone()) else {
                    r.rax = 0;
                    return;
                };
                let ret = unsafe {
                    open(
                        r.rcx as usize,
                        serve.as_ptr() as usize,
                        r.r8 as usize,
                        serve_flag,
                        0,
                    )
                };
                let status = mem::u32(r.rcx as usize).unwrap_or(0);
                let size = mem::u64(r.r8 as usize).unwrap_or(0);
                let reopen = {
                    let mut held = SERVED_LEAF_REOPENS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let map = held.get_or_insert_with(HashMap::new);
                    let entry = map.entry(leaf.to_string()).or_insert(0);
                    *entry += 1;
                    entry.saturating_sub(1)
                };
                if log_source && PLAYLIST_LOGGED.fetch_add(1, Ordering::Relaxed) < 128 {
                    log(&format!(
                        "[playlist] source=\"{source}\" donor={} station=0x{station:08x} reopen={reopen} \"{key}\" -> \"{file}\" ret=0x{ret:x} status=0x{status:08x} size=0x{size:x}",
                        if donor { "yes" } else { "no" }
                    ));
                    if let Some(meta) = crate::library::describe(&leaf) {
                        log(&format!("[meta] served {leaf}: {meta}"));
                        if let Some(summary) = awc_marker_summary_file(&file, size) {
                            log(&format!("[meta] markers {leaf}: {summary}"));
                        }
                    }
                }
                let ok = status != u32::MAX && size != 0;
                r.rax = if ok { 1 } else { 0 };
                return;
            }
            // No file for this leaf: let the stock donor play rather than
            // serving a file with the wrong channel id.
            let mut skipped = PLAYLIST_SKIPPED.lock().unwrap_or_else(|e| e.into_inner());
            let set = skipped.get_or_insert_with(HashSet::new);
            if log_source && set.len() < 64 && set.insert(key.clone()) {
                drop(skipped);
                log(&format!(
                    "[playlist] source=\"{source}\" donor={} skip \"{key}\" (no {leaf}.awc in the playlist folder)",
                    if donor { "yes" } else { "no" }
                ));
            }
        }
    }
    // Serve the redirected AWC from a loose file under the mods folder. The
    // title's device layer accepts absolute and `mods\`-relative host paths, so
    // this replaces the mounted-RPF read without touching any archive.
    if config.serve_awc && !config.serve_awc_path.is_empty() {
        let target_leaf = config
            .redirect_awc_to
            .rsplit(|ch| ch == '\\' || ch == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !target_leaf.is_empty() && lower.contains(&target_leaf) {
            let Ok(serve) = CString::new(config.serve_awc_path.clone()) else {
                log("[serve] serve_awc_path contains a NUL");
                r.rax = 0;
                return;
            };
            let ret = unsafe {
                open(
                    r.rcx as usize,
                    serve.as_ptr() as usize,
                    r.r8 as usize,
                    r.r9 as usize, // low byte is the "resolve device" flag
                    0,
                )
            };
            let status = mem::u32(r.rcx as usize).unwrap_or(0);
            let size = mem::u64(r.r8 as usize).unwrap_or(0);
            log(&format!(
                "[serve] \"{path}\" -> \"{}\" ret=0x{ret:x} status=0x{status:08x} size=0x{size:x}",
                config.serve_awc_path
            ));
            // `status` is nonzero even on success (0x108a/0x108b host opens);
            // only the not-found status plus a zero size mean failure. Skip the
            // thunk's own open when the loose file resolved, else fall back.
            let ok = status != u32::MAX && size != 0;
            r.rax = if ok { 1 } else { 0 };
            return;
        }
    }
    if !config.patch_awc_id {
        r.rax = 0;
        return;
    }
    let ret = unsafe {
        open(
            r.rcx as usize,
            r.rdx as usize,
            r.r8 as usize,
            r.r9 as usize, // low byte is the "resolve device" flag
            0,             // 5th argument: fallback device, as the original call site
        )
    };
    let data = mem::u64(r.r8 as usize).unwrap_or(0) as usize;

    let fresh = {
        let mut seen = SEEN_AWC_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        set.len() < 4096 && set.insert(path.clone())
    };
    if fresh {
        log(&format!(
            "[awc] stream \"{path}\" data=0x{data:x} mag={}",
            if is_adat(data) {
                "ADAT".to_string()
            } else {
                read_hex(data, 4)
            }
        ));
    }
    if is_adat(data) {
        if let Some(name) = LAST_AWC_REQUEST
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            if name.to_ascii_lowercase().contains("radiostation") {
                let id = song_id(&name);
                match patch_awc_ids(data, 0, id) {
                    Some(changes) if changes.is_empty() => {}
                    Some(changes) => log(&format!(
                        "[awc] id patch \"{name}\" -> 0x{id:08x}: {}",
                        changes.join(", ")
                    )),
                    None => {
                        if fresh {
                            log(&format!(
                                "[awc] id patch \"{name}\" -> 0x{id:08x}: header not parsable"
                            ));
                        }
                    }
                }
            }
        }
    }

    // Skip the call the thunk would otherwise make; the out slots are filled.
    r.rax = if ret == 0 { 1 } else { ret as u64 };
}

/// Runs immediately after the AWC loader's device-finder call, before the
/// wave-pack vtable parses the file. Logs the resolved record once and, when
/// `patch_awc_id` is on, makes the loaded file answer to the requested song id.
unsafe extern "C" fn after_awc_loaded(regs: *mut Regs) {
    HOOK_AWC_LOADED.fetch_add(1, Ordering::Relaxed);
    let Some(c) = CONFIG.get() else {
        return;
    };
    if !c.patch_awc_id {
        return;
    }
    let r = unsafe { &*regs };
    let record = r.rax as usize;
    if record < 0x10000 {
        return;
    }
    let object = mem::u64(record).unwrap_or(0) as usize;
    let size = mem::u64(record + 8).unwrap_or(0) as usize;
    let data = find_adat_buffer(record, object);

    let first = {
        let mut seen = SEEN_AWC_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        set.len() < 4096 && set.insert(record)
    };
    if first {
        log(&format!(
            "[awc] loaded record=0x{record:x} object=0x{object:x} size=0x{size:x} data=0x{data:x}"
        ));
    }
    if data == 0 {
        if first {
            log(
                "[awc] loaded: no ADAT buffer in the record or the first 0x800 bytes of the object",
            );
        }
        return;
    }
    if first {
        log(&format!("[awc] loaded head={}", read_hex(data, 0x30)));
    }

    let name = LAST_AWC_REQUEST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(name) = name else {
        return;
    };
    if !name.to_ascii_lowercase().contains("radiostation") {
        return;
    }
    let leaf = leaf_name(&name);
    if first && crate::library::describe(&leaf).is_some() {
        if let Some(summary) = awc_marker_summary(data, if size > 0x1000 { size } else { 0 }) {
            log(&format!("[meta] markers {leaf}: {summary}"));
        }
    }
    let id = song_id(&name);
    let limit = if size > 0x1000 { size } else { 0 };
    match patch_awc_ids(data, limit, id) {
        Some(changes) if changes.is_empty() => {
            if first {
                log(&format!(
                    "[awc] id patch requested 0x{id:08x}: already matches"
                ));
            }
        }
        Some(changes) => {
            log(&format!(
                "[awc] id patch \"{name}\" -> 0x{id:08x}: {}",
                changes.join(", ")
            ));
        }
        None => {
            if first {
                log(&format!(
                    "[awc] id patch \"{name}\" -> 0x{id:08x}: not a parsable AWC header"
                ));
            }
        }
    }
}

unsafe extern "C" fn before_lookup_record(regs: *mut Regs) {
    let Some(config) = CONFIG.get() else {
        return;
    };
    let r = unsafe { &*regs };
    let kind = r.r8 as u32;
    let hash = r.rdx as u32;
    let caller = r.ret.wrapping_sub(crate::base() as u64);
    if is_donor_handle(config, hash) {
        let mut seen = SEEN_DONOR_LOOKUPS.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        if set.len() < 4096 && set.insert((hash, caller)) {
            drop(seen);
            log(&format!(
                "[donor] record lookup key=0x{hash:08x} type=0x{kind:x} caller=0x{caller:x}"
            ));
        }
    }
    // `trace_lookups` is the identity diagnostic: only the two callers that
    // matter (Init's station default type 0x15 and AddTrack's group lookup).
    // `trace_track_lookup` keeps the older, unfiltered group-lookup view.
    if config.trace_lookups {
        if !matches!(caller, 0x242_EE4D | 0x14D_892E) {
            return;
        }
    } else if !(config.trace_track_lookup && kind == 0x1C) {
        return;
    }
    let mut seen = TRACK_HASHES.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() < 8192 && set.insert((hash, kind)) {
        drop(seen);
        log(&format!(
            "[lookup] type=0x{kind:x} key=0x{hash:08x} config=0x{:x} caller=0x{caller:x}",
            r.rcx
        ));
    }
}

/// `0x144DD3330(hash, &key)`: the hash -> config-key step used by `AddTrack`
/// for the wrapper's group and by init for the pool entry hash.
unsafe extern "C" fn before_lookup_hash(regs: *mut Regs) {
    let Some(config) = CONFIG.get() else {
        return;
    };
    let r = unsafe { &*regs };
    let hash = r.rcx as u32;
    let caller = r.ret.wrapping_sub(crate::base() as u64);
    if is_donor_handle(config, hash) {
        let mut seen = SEEN_DONOR_LOOKUPS.lock().unwrap_or_else(|e| e.into_inner());
        let set = seen.get_or_insert_with(HashSet::new);
        if set.len() < 4096 && set.insert((hash, caller)) {
            drop(seen);
            log(&format!(
                "[donor] hash lookup handle=0x{hash:08x} caller=0x{caller:x}"
            ));
        }
    }
    if !config.trace_lookups {
        return;
    }
    // Init resolves the pool entry hash; AddTrack resolves the wrapper's group.
    if !matches!(caller, 0x242_ED53 | 0x14D_8911 | 0x242_EE31) {
        return;
    }
    let mut seen = SEEN_LOOKUP_HASHES.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() < 16384 && set.insert((hash, caller)) {
        drop(seen);
        let resolved = resolve_handle(hash);
        match resolved {
            Some([a, b, c]) => log(&format!(
                "[hash] handle=0x{hash:08x} a=0x{a:08x} b=0x{b:08x} c=0x{c:08x} caller=0x{caller:x}"
            )),
            None => log(&format!(
                "[hash] handle=0x{hash:08x} unresolved caller=0x{caller:x}"
            )),
        }
    }
}

type ResolveHandleFn = unsafe extern "C" fn(u32, *mut u8) -> u8;
type GetManagerFn = unsafe extern "C" fn(u32) -> usize;

/// Resolve a packed handle to its `{u32 a, u32 b, u16 c}` table entry.
fn resolve_handle(handle: u32) -> Option<[u32; 3]> {
    let base = crate::base();
    if base < 0x10000 {
        return None;
    }
    let f: ResolveHandleFn = unsafe { std::mem::transmute(base + RVA_RESOLVE_HANDLE) };
    let mut raw = [0u8; 12];
    let ok = unsafe { f(handle, raw.as_mut_ptr()) };
    if ok == 0 {
        return None;
    }
    Some([
        u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
        u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
    ])
}

static SCANNED_IDS: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

/// Scan the audio manager's 10-byte handle table for an entry whose first or
/// third field is `id`. If the name id is stored there, this proves the
/// resolver entry is the identity to synthesize.
fn scan_handle_table(id: u32) {
    let base = crate::base();
    let get: GetManagerFn = unsafe { std::mem::transmute(base + RVA_GET_MANAGER) };
    let mgr = unsafe { get(2) };
    if mgr < 0x10000 {
        log(&format!("[table] id=0x{id:08x} mgr invalid"));
        return;
    }
    let cats = u64_at(mgr + 0x58).unwrap_or(0) as usize;
    let cat_count = u16_at(mgr + 0x60).unwrap_or(0) as usize;
    if cats < 0x10000 || cat_count == 0 {
        log(&format!(
            "[table] id=0x{id:08x} mgr=0x{mgr:x} cats=0x{cats:x} cat_count={cat_count}"
        ));
        return;
    }
    let cat = cats; // category 0 holds every radio handle seen so far
    if u8_at(cat + 0xf1) != Some(1) {
        log(&format!(
            "[table] id=0x{id:08x} cat0=0x{cat:x} valid={:?}",
            u8_at(cat + 0xf1)
        ));
        return;
    }
    let limit = u32_at(cat + 0x94).unwrap_or(0) as usize;
    let table = u64_at(cat + 0x98).unwrap_or(0) as usize;
    let take = limit.min(600_000);
    if table < 0x10000 || take == 0 {
        log(&format!(
            "[table] id=0x{id:08x} limit={limit} table=0x{table:x}"
        ));
        return;
    }
    let mut raw = vec![0u8; take * 10];
    if !mem::bytes(table, &mut raw) {
        log(&format!(
            "[table] id=0x{id:08x} unreadable limit={limit} table=0x{table:x}"
        ));
        return;
    }
    let mut hits = 0u32;
    for i in 0..take {
        let e = i * 10;
        let a = u32::from_le_bytes([raw[e], raw[e + 1], raw[e + 2], raw[e + 3]]);
        let b = u32::from_le_bytes([raw[e + 4], raw[e + 5], raw[e + 6], raw[e + 7]]);
        let c = u16::from_le_bytes([raw[e + 8], raw[e + 9]]) as u32;
        if a == id || c == id {
            log(&format!(
                "[table] id=0x{id:08x} hit idx=0x{i:x} a=0x{a:08x} b=0x{b:08x} c=0x{c:04x}"
            ));
            hits += 1;
            if hits >= 6 {
                break;
            }
        }
    }
    log(&format!(
        "[table] id=0x{id:08x} scanned={take} hits={hits} limit={limit}"
    ));
}

static SEEN_SOUNDS: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Eq)]
struct VoiceSnapshot {
    state: u32,
    voice: i8,
    block: i32,
    base: u32,
    len: u32,
    stride: u32,
    ptr: u64,
    release: u8,
}

static VOICE_SNAPSHOTS: Mutex<Option<HashMap<usize, VoiceSnapshot>>> = Mutex::new(None);
static VOICE_ALLOC_FAILURES: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

fn custom_leaf_label(id: u32) -> String {
    crate::library::custom_name(id)
        .and_then(|ptr| read_cstr(ptr as usize, 180))
        .unwrap_or_else(|| "?".into())
}

type SoundVoiceAllocFn = unsafe extern "C" fn(usize) -> u8;

/// Tail wrapper for the state machine's call to `0xFC120`: log once when a
/// sound cannot obtain a voice/event slot. Stock and custom streams share this
/// pool; the failure is exactly the point where `0xFC1B0` stops being reached.
unsafe extern "C" fn log_sound_voice_alloc(sound: usize) -> u8 {
    let orig = SOUND_VOICE_ALLOC_ORIG.load(Ordering::Relaxed);
    if orig == 0 {
        return 0;
    }
    let f: SoundVoiceAllocFn = unsafe { std::mem::transmute(orig) };
    let ok = unsafe { f(sound) };
    let mut failed = VOICE_ALLOC_FAILURES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let set = failed.get_or_insert_with(HashSet::new);
    if ok != 0 {
        set.remove(&sound);
        return ok;
    }
    if set.len() >= 4096 || !set.insert(sound) {
        return ok;
    }
    drop(failed);
    let base = crate::base();
    let cap = u32_at(base + RVA_SOUND_VOICE_QUEUE_CAP).unwrap_or(0);
    let head = u32_at(base + RVA_SOUND_VOICE_QUEUE_HEAD).unwrap_or(0);
    let tail = u32_at(base + RVA_SOUND_VOICE_QUEUE_TAIL).unwrap_or(0);
    let id = u32_at(sound + 4).unwrap_or(0);
    let name = custom_leaf_label(id);
    let state = u32_at(sound + 0xC).unwrap_or(0);
    log(&format!(
        "[voice] alloc FAIL sound=0x{sound:x} id=0x{id:08x} name=\"{name}\" state={state} \
         queue_cap={cap} head={head} tail={tail} empty={}",
        head == tail
    ));
    ok
}

/// `0x4F99710(sound)`: per-sound state machine. Printed only for a custom
/// sound (name id at `+4` served by the library) so native traffic is free.
/// This is the capture point for the station-switch jumpback: a re-prime
/// shows as `state` returning to 1 or the block pointer/length (`+0x8/+0x90/
/// +0x94/+0x98/+0xA0`) moving backwards after the switch. Changes are
/// deduplicated per sound object so a playing sound does not flood the log.
unsafe extern "C" fn before_sound_state(regs: *mut Regs) {
    let sound = unsafe { &*regs }.rcx as usize;
    if sound < 0x10000 {
        return;
    }
    let id = u32_at(sound + 4).unwrap_or(0);
    if crate::library::custom_name(id).is_none() {
        return;
    }
    let state = u32_at(sound + 0xC).unwrap_or(0);
    let voice = u8_at(sound + 0xA8).map(|b| b as i8).unwrap_or(0);
    let block = u32_at(sound + 8).unwrap_or(0) as i32;
    let base = u32_at(sound + 0x90).unwrap_or(0);
    let len = u32_at(sound + 0x94).unwrap_or(0);
    let stride = u32_at(sound + 0x98).unwrap_or(0);
    let ptr = u64_at(sound + 0xA0).unwrap_or(0);
    let release = u8_at(sound + 0xAA).unwrap_or(0);
    let snap = VoiceSnapshot {
        state,
        voice,
        block,
        base,
        len,
        stride,
        ptr,
        release,
    };
    let changed = {
        let mut held = VOICE_SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner());
        let map = held.get_or_insert_with(HashMap::new);
        if map.get(&sound) == Some(&snap) {
            false
        } else {
            if map.len() >= 4096 {
                map.clear();
            }
            map.insert(sound, snap);
            true
        }
    };
    if !changed {
        return;
    }
    let name = custom_leaf_label(id);
    log(&format!(
        "[voice] sound=0x{sound:x} id=0x{id:08x} name=\"{name}\" state={state} voice={voice} \
         block={block} base=0x{base:08x} len=0x{len:08x} stride=0x{stride:08x} \
         ptr=0x{ptr:x} release={release}",
    ));
}

/// `0xFC1B0(sound)`: dump the fields that identify a streamed sound. `+4` is the
/// name id; `+0x8` is the block index (`-1` = whole file) and
/// `+0x90/+0x94/+0x98` are the resolved range/stride. With `trace_voice=on`,
/// custom sounds get one compact line showing the same range the title will
/// compute; with `trace_lookups=on`, the full lookup/table dump is kept.
unsafe extern "C" fn before_stream_sound(regs: *mut Regs) {
    let r = unsafe { &*regs };
    let obj = r.rcx as usize;
    if obj < 0x10000 {
        return;
    }
    let id = u32_at(obj + 4).unwrap_or(0);
    if CONFIG.get().is_some_and(|c| c.trace_voice) && crate::library::custom_name(id).is_some() {
        let block = u32_at(obj + 8).unwrap_or(0) as i32;
        let base_off = u32_at(obj + 0x90).unwrap_or(0);
        let max_len = u32_at(obj + 0x94).unwrap_or(0);
        let stride = u32_at(obj + 0x98).unwrap_or(0);
        let ptr = u64_at(obj + 0xA0).unwrap_or(0);
        let range_len = if stride != 0 { stride } else { max_len };
        let range_offset = if block == -1 {
            0
        } else {
            base_off.wrapping_add(stride.wrapping_mul(block as u32))
        };
        let name = custom_leaf_label(id);
        log(&format!(
            "[voice] build sound=0x{obj:x} id=0x{id:08x} name=\"{name}\" block={block} \
             base=0x{base_off:08x} max_len=0x{max_len:08x} stride=0x{stride:08x} \
             ptr=0x{ptr:x} range_offset=0x{range_offset:08x} range_len=0x{range_len:08x} \
             caller=RVA 0x{:x}",
            r.ret.wrapping_sub(crate::base() as u64)
        ));
    }
    if !CONFIG.get().is_some_and(|c| c.trace_lookups) {
        return;
    }
    let f90 = u32_at(obj + 0x90).unwrap_or(0);
    let f94 = u32_at(obj + 0x94).unwrap_or(0);
    let f98 = u32_at(obj + 0x98).unwrap_or(0);
    let mut seen = SEEN_SOUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() < 4096 && set.insert(id) {
        drop(seen);
        log(&format!(
            "[sound] id=0x{id:08x} f90=0x{f90:08x} f94=0x{f94:08x} f98=0x{f98:08x} caller=0x{:x}",
            r.ret.wrapping_sub(crate::base() as u64)
        ));
        log(&format!("[sound] obj[0..0xB0]={}", read_hex(obj, 0xB0)));
        let mut scanned = SCANNED_IDS.lock().unwrap_or_else(|e| e.into_inner());
        let ids = scanned.get_or_insert_with(HashSet::new);
        if ids.len() < 64 && ids.insert(id) {
            drop(scanned);
            scan_handle_table(id);
        }
    }
}

/// `0x48D80(id) -> const char *`: maps the streamer's per-track id to the bank
/// name the AWC builder receives. Logging the id next to the builder line
/// resolves the name identity that a synthetic track must supply.
unsafe extern "C" fn before_name_by_id(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_lookups) {
        return;
    }
    let r = unsafe { &*regs };
    let id = r.rcx as u32;
    let caller = r.ret.wrapping_sub(crate::base() as u64);
    let mut seen = SEEN_NAME_IDS.lock().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(HashSet::new);
    if set.len() < 16384 && set.insert((id, caller)) {
        drop(seen);
        log(&format!("[nameid] id=0x{id:08x} caller=0x{caller:x}"));
    }
}

static NAME_BY_ID_ORIG: AtomicUsize = AtomicUsize::new(0);
static NAME_SERVED: AtomicUsize = AtomicUsize::new(0);

type NameByIdFn = unsafe extern "C" fn(u32) -> usize;

static SCHED_LOGS: AtomicUsize = AtomicUsize::new(0);
static SLOT_HISTORY_ORIG: AtomicUsize = AtomicUsize::new(0);
static BANK_HISTORY_ORIG: AtomicUsize = AtomicUsize::new(0);

fn sched_log(text: &str) {
    let n = SCHED_LOGS.fetch_add(1, Ordering::Relaxed);
    if n < 1200 {
        log(text);
    } else if n == 1200 {
        log("[sched] trace limit reached; further scheduler lines suppressed");
    }
}

fn is_flash_station(station: usize) -> bool {
    let meta = u64_at(station + STATION_META).unwrap_or(0) as usize;
    meta > 0x10000 && u32_at(meta + META_HASH) == Some(0x8929_0E4E)
}

fn bank_text(bank: usize) -> String {
    let mut bytes = [0u8; 64];
    if !mem::bytes(bank + 12, &mut bytes) {
        return "?".into();
    }
    let len = bytes.iter().position(|b| *b == 0).unwrap_or(64);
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

fn slot_row(handle: u32) -> usize {
    (handle & 0x1f_ffff) as usize
}

/// Entry of `0x1140970`: `r9` is the slot-candidate vector `{cap,count,data}`.
/// Count custom (library-owned) vs stock slots before the draw filters them.
unsafe extern "C" fn before_sched_draw(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_sched) {
        return;
    }
    let r = unsafe { &*regs };
    let station = r.rcx as usize;
    if !is_flash_station(station) {
        return;
    }
    let vector = r.r9 as usize;
    let count = u32_at(vector + 4).unwrap_or(0) as usize;
    if count == 0 || count > 4096 {
        return;
    }
    let data = u64_at(vector + 8).unwrap_or(0) as usize;
    if data < 0x10000 {
        return;
    }
    let mut custom = 0usize;
    let mut stock = 0usize;
    let mut examples = String::new();
    for i in 0..count {
        let slot = u64_at(data + i * 24).unwrap_or(0) as usize;
        let key = u32_at(slot + 8).unwrap_or(0);
        if crate::library::is_custom_data(slot) {
            custom += 1;
            if custom <= 4 {
                examples.push_str(&format!(" c{i}=0x{key:08x}"));
            }
        } else {
            stock += 1;
            if stock <= 4 {
                examples.push_str(&format!(" s{i}=0x{key:08x}"));
            }
        }
    }
    sched_log(&format!(
        "[sched] draw station=0x{station:x} cand={count} custom={custom} stock={stock}{examples}"
    ));
}

/// Entry of `0x245F090`: walks the chosen group node's 16-byte wrapper entries
/// and appends slot candidates. Log the node count and how many wrappers point
/// at library slots.
unsafe extern "C" fn before_sched_expand(regs: *mut Regs) {
    if !CONFIG.get().is_some_and(|c| c.trace_sched) {
        return;
    }
    let r = unsafe { &*regs };
    let node = r.rcx as usize;
    let count = u32_at(node + 4).unwrap_or(0) as usize;
    if count == 0 || count > 4096 {
        return;
    }
    let enabled = u8_at(node + 0x20).unwrap_or(0);
    let data = u64_at(node + 8).unwrap_or(0) as usize;
    if data < 0x10000 {
        return;
    }
    let base = crate::library::custom_row_base();
    let have_base = base != 0;
    let mut custom = 0usize;
    let mut stock = 0usize;
    let mut skipped = 0usize;
    let mut examples = String::new();
    for i in 0..count {
        let wrapper = u64_at(data + i * 16).unwrap_or(0) as usize;
        if wrapper < 0x10000 {
            continue;
        }
        let wtype = u8_at(wrapper + 1).unwrap_or(0);
        let bitset = enabled == 1 && (wtype & 3) == 1;
        if bitset {
            skipped += 1;
        }
        let slots = u16_at(wrapper + 0x48).unwrap_or(0) as usize;
        let first = if slots > 0 {
            u32_at(wrapper + 0x4c).unwrap_or(0)
        } else {
            0
        };
        let custom_slot = have_base && slots > 0 && slot_row(first) >= base;
        if custom_slot {
            custom += 1;
            if custom <= 6 {
                examples.push_str(&format!(
                    " c{i}=0x{wrapper:x}/t{wtype:02x}/g0x{:08x}/s0x{first:08x}",
                    u32_at(wrapper + 8).unwrap_or(0)
                ));
            }
        } else {
            stock += 1;
            if stock <= 3 {
                examples.push_str(&format!(" s{i}=0x{wrapper:x}/t{wtype:02x}"));
            }
        }
    }
    sched_log(&format!(
        "[sched] expand node=0x{node:x} count={count} enabled={enabled} \
         custom={custom} stock={stock} bitset_skip={skipped}{examples}"
    ));
}

type SlotHistoryFn = unsafe extern "C" fn(usize, usize, u32) -> bool;

unsafe extern "C" fn log_slot_history(history: usize, slot: usize, index: u32) -> bool {
    let orig = SLOT_HISTORY_ORIG.load(Ordering::Relaxed);
    if orig == 0 {
        return false;
    }
    let f: SlotHistoryFn = unsafe { std::mem::transmute(orig) };
    let ret = unsafe { f(history, slot, index) };
    if CONFIG.get().is_some_and(|c| c.trace_sched) && crate::library::is_custom_data(slot) {
        sched_log(&format!(
            "[sched] slot-history idx={index} slot=0x{slot:x} key=0x{:08x} ret={ret}",
            u32_at(slot + 8).unwrap_or(0)
        ));
    }
    ret
}

type BankHistoryFn = unsafe extern "C" fn(usize, usize, u32) -> bool;

unsafe extern "C" fn log_bank_history(history: usize, bank: usize, depth: u32) -> bool {
    let orig = BANK_HISTORY_ORIG.load(Ordering::Relaxed);
    if orig == 0 {
        return false;
    }
    let f: BankHistoryFn = unsafe { std::mem::transmute(orig) };
    let ret = unsafe { f(history, bank, depth) };
    if CONFIG.get().is_some_and(|c| c.trace_sched) && crate::library::is_custom_data(bank) {
        let tags = u32_at(bank + 0x60).unwrap_or(0);
        let base = crate::library::custom_row_base();
        let mut list = String::new();
        for i in 0..tags.min(4) {
            let h = u32_at(bank + 0x64 + i as usize * 8).unwrap_or(0);
            list.push_str(&format!(
                " tag{i}=0x{h:08x}(row=0x{:x}{})",
                slot_row(h),
                if base != 0 && slot_row(h) >= base {
                    ",custom"
                } else {
                    ""
                }
            ));
        }
        sched_log(&format!(
            "[sched] bank-history name=\"{}\" key=0x{:08x} tags={tags} ret={ret}{list}",
            bank_text(bank),
            u32_at(bank + 8).unwrap_or(0)
        ));
    }
    ret
}

/// Entry detour for `0x48A40`. Custom ids are served from the library's path
/// map; every stock id goes to the real `0x48D80`.
unsafe extern "C" fn name_by_id_detour(id: u32) -> usize {
    if let Some(name) = crate::library::custom_name(id) {
        if NAME_SERVED.fetch_add(1, Ordering::Relaxed) == 0 {
            log(&format!("[nameid] served custom id=0x{id:08x}"));
        }
        return name as usize;
    }
    let orig = NAME_BY_ID_ORIG.load(Ordering::Relaxed);
    if orig == 0 {
        return 0;
    }
    let original: NameByIdFn = unsafe { std::mem::transmute(orig) };
    unsafe { original(id) }
}

/// Entry detour for the venue/station-set root comparison (`0x7AF9A0`).
/// Station objects keep `station+0x380` pointers into the original stock
/// family-86 buffer, and the pointer-keyed children map at `manager+0xc90` was
/// built from those same stock pointers. Config lookups after the library
/// swaps in a cloned family-86 data buffer resolve candidates in the clone.
/// Normalize both roots to the stock coordinate space before the original
/// comparison so hidden venue stations still match and their audio sources can
/// start.
unsafe extern "C" fn venue_root_match_detour(root: usize, target: usize) -> u8 {
    let orig = VENUE_ROOT_MATCH_ORIG.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    // The original starts with `cmp rcx, rdx; je +0x1f` returning 1. The hook
    // points directly past that guard, so reproduce the equal-pointer case
    // here instead of calling the body with equal roots.
    if root == target {
        return 1;
    }
    let (norm_root, norm_target, changed) =
        crate::library::normalize_venue_root_pointers(root, target);
    let f: unsafe extern "C" fn(usize, usize) -> u8 = unsafe { std::mem::transmute(orig) };
    let mut ret = if norm_root == norm_target {
        1
    } else {
        unsafe { f(norm_root, norm_target) }
    };
    // If a future title rebuild keys the map in the live clone coordinate
    // space instead, fall back to the unmodified pointers rather than forcing
    // a false negative.
    if changed && ret == 0 {
        ret = if root == target {
            1
        } else {
            unsafe { f(root, target) }
        };
    }
    if changed {
        let count = VENUE_MATCH_NORMALIZED.fetch_add(1, Ordering::Relaxed);
        if count < 8 {
            log(&format!(
                "[venue] normalized root=0x{root:x}->0x{norm_root:x} target=0x{target:x}->0x{norm_target:x} match={ret}"
            ));
        }
        if ret != 0 && VENUE_MATCH_SUCCEEDED.fetch_add(1, Ordering::Relaxed) == 0 {
            log("[venue] normalized station root match succeeded");
        }
    }
    ret
}

/// Entry detour for the station-by-metadata-pointer lookup (`0x53CF6B0`).
/// Station objects cache the stock family-86 metadata pointer at Init
/// (`station+0x360`), while config/metadata lookups after the family-86 clone
/// resolve the same record inside the live clone. Normalize the candidate
/// metadata pointer back to the stock coordinate space before the original
/// linear scan so venue/script station lookups still find their station.
unsafe extern "C" fn station_by_metadata_detour(manager: usize, metadata: usize) -> usize {
    let orig = STATION_BY_METADATA_ORIG.load(Ordering::Acquire);
    if orig == 0 || metadata == 0 {
        return 0;
    }
    let norm = crate::library::normalize_live_pointer(metadata);
    let f: unsafe extern "C" fn(usize, usize) -> usize = unsafe { std::mem::transmute(orig) };
    let mut station = unsafe { f(manager, norm) };
    if station == 0 && norm != metadata {
        station = unsafe { f(manager, metadata) };
    }
    if norm != metadata {
        let count = METADATA_LOOKUP_NORMALIZED.fetch_add(1, Ordering::Relaxed);
        if count < 8 {
            log(&format!(
                "[venue] normalized metadata lookup metadata=0x{metadata:x}->0x{norm:x} station=0x{station:x}"
            ));
        }
        if station != 0 && METADATA_LOOKUP_SUCCEEDED.fetch_add(1, Ordering::Relaxed) == 0 {
            log("[venue] normalized metadata pointer lookup succeeded");
        }
    }
    station
}

/// Pre-hook for the AWC block scheduler (`0x43B23B0`). Custom stream entities
/// can arrive with the timebase fallback that reports the full track duration
/// as the event time; the scheduler then picks block `N-1` and only the final
/// block plays. Replace only that duration-end value with the live custom
/// track position (or 0 for a preloaded/fresh track). Other event times pass
/// through untouched.
unsafe extern "C" fn before_stream_block_schedule(regs: *mut Regs) {
    let r = unsafe { &*regs };
    let bank = r.rcx as usize;
    let event = r.rdx as usize;
    if bank < 0x1_0000 || event < 0x1_0000 {
        return;
    }
    let Some(stream_entry) = mem::u64(bank + 0xC0) else {
        return;
    };
    let stream_entry = stream_entry as usize;
    if stream_entry < 0x1_0000 {
        return;
    }
    let Some(id) = mem::u32(stream_entry + 4) else {
        return;
    };
    if crate::library::custom_name(id).is_none() {
        return;
    }
    let Some(desc) = mem::u64(bank + 0xD0) else {
        return;
    };
    let desc = desc as usize;
    if desc < 0x1_0000 {
        return;
    }
    let Some(samples) = mem::u32(desc + 0x10) else {
        return;
    };
    let Some(rate) = mem::u16(desc + 0x16) else {
        return;
    };
    let Some(channels) = mem::u8(desc + 0x19) else {
        return;
    };
    let denom = rate as f64 * channels as f64;
    if samples == 0 || denom <= 0.0 {
        return;
    }
    let duration = samples as f64 / denom;
    let Some(bits) = mem::u64(event + 0x18) else {
        return;
    };
    let time = f64::from_bits(bits);
    if !time.is_finite() || time < duration - 0.5 {
        return;
    }
    let slot = PLAYER_SLOT.load(Ordering::Acquire);
    let active_same = crate::library::custom_name_id_for_slot(slot) == Some(id);
    let corrected = if active_same {
        let pos_ms = PLAYER_POS_MS.load(Ordering::Acquire);
        let pos = pos_ms as f64 / 1000.0;
        if pos > 0.0 {
            pos.min((duration - 0.05).max(0.0))
        } else {
            0.0
        }
    } else {
        0.0
    };
    if (corrected - time).abs() < 0.05 {
        return;
    }
    if mem::write_u64(event + 0x18, corrected.to_bits()) {
        static LOGGED: AtomicUsize = AtomicUsize::new(0);
        if CONFIG.get().is_some_and(|c| c.trace_voice)
            && LOGGED.fetch_add(1, Ordering::Relaxed) < 64
        {
            log(&format!(
                "[voice] block-time fix id=0x{id:08x} name=\"{}\" from={time:.3}s to={corrected:.3}s \
                 active_same={active_same} duration={duration:.3}s slot=0x{slot:08x}",
                custom_leaf_label(id),
            ));
        }
    }
}

/// Post-toggle hook for the game's config-source presence update. The unload
/// side invalidates custom family-86 row refs in place; restore our cached
/// rows immediately when the category still points at the canonical table.
unsafe extern "C" fn config_source_toggle_detour(
    manager: usize,
    source: usize,
    mode: u32,
    flag: u32,
) -> usize {
    let orig = CONFIG_SOURCE_TOGGLE_ORIG.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    let f: unsafe extern "C" fn(usize, usize, u32, u32) -> usize =
        unsafe { std::mem::transmute(orig) };
    let ret = unsafe { f(manager, source, mode, flag) };
    crate::library::restore_after_config_reload();
    ret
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

    // Prepare the opt-in redirect target once, as a leaked C string: the title
    // may read it from the streaming thread after this function returns.
    if let Some(c) = CONFIG.get() {
        if c.redirect_awc && !c.redirect_awc_to.is_empty() {
            let mut to = c.redirect_awc_to.trim().to_string();
            if to.to_ascii_lowercase().ends_with(".awc") {
                to.truncate(to.len() - 4);
            }
            match CString::new(to) {
                Ok(text) => {
                    REDIRECT_TO.store(text.into_raw() as usize, Ordering::Relaxed);
                }
                Err(_) => notes.push("redirect_awc_to contains a NUL".into()),
            }
        }
    }

    if CONFIG
        .get()
        .is_some_and(|c| c.patch_awc_id || c.probe_host_paths || c.serve_awc || c.serve_playlist)
    {
        // The streaming bank reader is the path the live log names for radio
        // songs; wrap its device open so the mapped bytes can be inspected.
        match redirect_call(
            base + RVA_AWC_STREAM_OPEN_CALL,
            base + RVA_DEVICE_OPEN,
            at_awc_stream_open,
            true,
            "AWC stream open",
        ) {
            Ok(p) => patches.push(p),
            Err(e) => notes.push(e),
        }
    }

    if CONFIG.get().is_some_and(|c| c.trace_lookups) {
        match tail_call_chain(
            base + RVA_ADD_TRACK_SLOT_CALL,
            log_slot_record as *const () as usize,
            "AddTrack slot lookup",
        ) {
            Ok((p, orig)) => {
                LOOKUP_TYPED_ORIG.store(orig, Ordering::Relaxed);
                patches.push(p);
            }
            Err(e) => notes.push(e),
        }
    }

    if CONFIG.get().is_some_and(|c| c.trace_voice) {
        match tail_call_chain(
            base + RVA_SOUND_VOICE_ALLOC_CALL,
            log_sound_voice_alloc as *const () as usize,
            "sound voice alloc",
        ) {
            Ok((p, orig)) => {
                SOUND_VOICE_ALLOC_ORIG.store(orig, Ordering::Relaxed);
                patches.push(p);
            }
            Err(e) => notes.push(e),
        }
    }

    let mut place = |rva: usize, entry: &[u8], before: crate::hook::Before, what: &'static str| {
        match hook_entry(base + rva, entry, before, what) {
            Ok(p) => patches.push(p),
            Err(e) => notes.push(e),
        }
    };
    // Diagnostic hooks are opt-in. Production only needs the functional AWC
    // serve/name/marker hooks; installing the update/submix hooks unconditionally
    // put extra work on hot threads even when tracing was off.
    if CONFIG
        .get()
        .is_some_and(|c| c.trace_update || c.experiment_meta != crate::MetaExperiment::Off)
    {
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
    }
    if CONFIG.get().is_some_and(|c| c.trace_add_track) {
        place(
            RVA_ADD_TRACK,
            ENTRY_ADD_TRACK,
            before_add_track,
            "station track add",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_audio_chain) {
        place(
            RVA_REGISTER_TRACK,
            ENTRY_REGISTER_TRACK,
            before_register_track,
            "station track registry insert",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_update) {
        place(
            RVA_STATION_UPDATE,
            ENTRY_STATION_UPDATE,
            before_station_update,
            "audRadioStation::Update",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_submixes) {
        place(
            RVA_SET_OUTPUT_VOLUMES,
            ENTRY_SET_OUTPUT_VOLUMES,
            before_submix,
            "audMixerSubmix::SetOutputVolumes",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_voice) {
        place(
            RVA_SOUND_STATE,
            ENTRY_SOUND_STATE,
            before_sound_state,
            "stream sound state machine",
        );
    }
    if CONFIG
        .get()
        .is_some_and(|c| c.trace_lookups || c.trace_track_lookup || !c.donor_slots.is_empty())
    {
        place(
            RVA_LOOKUP_RECORD,
            ENTRY_LOOKUP_RECORD,
            before_lookup_record,
            "LookupRecord(type 0x1c)",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_lookups) {
        place(
            RVA_LOOKUP_HASH,
            ENTRY_LOOKUP_HASH,
            before_lookup_hash,
            "hash -> config key",
        );
        place(
            RVA_NAME_BY_ID,
            ENTRY_NAME_BY_ID,
            before_name_by_id,
            "name by id",
        );
    }
    if CONFIG
        .get()
        .is_some_and(|c| c.trace_lookups || c.trace_voice)
    {
        place(
            RVA_STREAM_SOUND,
            ENTRY_STREAM_SOUND,
            before_stream_sound,
            "stream sound",
        );
    }
    // The AWC builder is low-volume (three call sites). The device finder is a
    // general, hot helper, so its hook is installed only when explicitly asked
    // for; both are skipped entirely when the trace/redirect is off.
    let awc_trace = CONFIG.get().is_some_and(|c| {
        c.trace_awc || c.trace_awc_paths || c.redirect_awc || c.patch_awc_id || c.probe_host_paths
    });
    if awc_trace {
        place(
            RVA_BUILD_AWC_NAME,
            ENTRY_BUILD_AWC_NAME,
            before_build_awc_name,
            "AWC filename builder",
        );
    }
    if CONFIG.get().is_some_and(|c| c.patch_awc_id) {
        place(
            RVA_AWC_LOADED,
            ENTRY_AWC_LOADED,
            after_awc_loaded,
            "AWC load boundary",
        );
        place(
            RVA_ADAT_PARSE,
            ENTRY_ADAT_PARSE,
            before_adat_parse,
            "ADAT header parser",
        );
    }
    if CONFIG.get().is_some_and(|c| c.trace_awc_paths) {
        place(
            RVA_FIND_FILE,
            ENTRY_BUILD_AWC_NAME,
            before_find_file,
            "device file finder",
        );
    }

    // Serve synthetic stream names without touching the stock name pool.
    // 0x48A40 is a five-byte `jmp 0x48D80`; the implementation stays intact.
    // Only the custom library creates synthetic provider/wave names.
    if CONFIG.get().is_some_and(|c| c.library_enable) {
        let entry = base + RVA_NAME_BY_ID_PUBLIC;
        let mut code = [0u8; 5];
        if crate::mem::bytes(entry, &mut code) && code[0] == 0xE9 {
            let rel = i32::from_le_bytes([code[1], code[2], code[3], code[4]]);
            let target = (entry as i64 + 5 + i64::from(rel)) as usize;
            if target == base + RVA_NAME_BY_ID {
                NAME_BY_ID_ORIG.store(target, Ordering::Relaxed);
                match crate::hook::hook_abs_jump(
                    entry,
                    &code,
                    name_by_id_detour as *const () as usize,
                    "stream name lookup",
                ) {
                    Ok(p) => {
                        log("[install] stream name lookup hook installed");
                        patches.push(p);
                    }
                    Err(e) => notes.push(e),
                }
            } else {
                notes.push(format!(
                    "stream name lookup: 0x{entry:x} jumps to 0x{target:x}, expected 0x{:x}",
                    base + RVA_NAME_BY_ID
                ));
            }
        } else {
            notes.push("stream name lookup entry is not a jmp".into());
        }
    }

    if CONFIG.get().is_some_and(|c| c.trace_sched) {
        match hook_entry(
            base + RVA_SCHED_EXPAND,
            ENTRY_SCHED_EXPAND,
            before_sched_expand,
            "scheduler group expansion",
        ) {
            Ok(p) => patches.push(p),
            Err(e) => notes.push(e),
        }
        match hook_entry(
            base + RVA_SCHED_DRAW,
            ENTRY_SCHED_DRAW,
            before_sched_draw,
            "scheduler candidate draw",
        ) {
            Ok(p) => patches.push(p),
            Err(e) => notes.push(e),
        }
        match tail_call_chain(
            base + RVA_SCHED_SLOT_HISTORY_CALL,
            log_slot_history as *const () as usize,
            "scheduler slot history",
        ) {
            Ok((p, orig)) => {
                SLOT_HISTORY_ORIG.store(orig, Ordering::Relaxed);
                patches.push(p);
            }
            Err(e) => notes.push(e),
        }
        match tail_call_chain(
            base + RVA_SCHED_BANK_HISTORY_CALL,
            log_bank_history as *const () as usize,
            "scheduler bank history",
        ) {
            Ok((p, orig)) => {
                BANK_HISTORY_ORIG.store(orig, Ordering::Relaxed);
                patches.push(p);
            }
            Err(e) => notes.push(e),
        }
    }

    if CONFIG.get().is_some_and(|c| c.library_enable) {
        match hook_entry(
            base + RVA_STREAM_BLOCK_SCHEDULE,
            ENTRY_STREAM_BLOCK_SCHEDULE,
            before_stream_block_schedule,
            "stream block schedule",
        ) {
            Ok(patch) => patches.push(patch),
            Err(error) => notes.push(error),
        }
        match hook_entry_call(
            base + RVA_CONFIG_SOURCE_TOGGLE,
            ENTRY_CONFIG_SOURCE_TOGGLE,
            config_source_toggle_detour as *const () as usize,
            "config source toggle",
        ) {
            Ok((patch, original)) => {
                CONFIG_SOURCE_TOGGLE_ORIG.store(original, Ordering::Release);
                patches.push(patch);
            }
            Err(error) => notes.push(error),
        }
        // Both venue helpers start with an argument guard branch. Patch the
        // guard's five bytes and call the unpatched body at +5; a copied
        // prologue trampoline would keep the branch displacement and jump into
        // its own zero-filled page when the guard matched.
        match hook_entry_call_body(
            base + RVA_STATION_BY_METADATA,
            ENTRY_STATION_BY_METADATA,
            station_by_metadata_detour as *const () as usize,
            "station by metadata lookup",
        ) {
            Ok((patch, original)) => {
                STATION_BY_METADATA_ORIG.store(original, Ordering::Release);
                patches.push(patch);
            }
            Err(error) => notes.push(error),
        }
        match hook_entry_call_body(
            base + RVA_VENUE_ROOT_MATCH,
            ENTRY_VENUE_ROOT_MATCH,
            venue_root_match_detour as *const () as usize,
            "venue station root match",
        ) {
            Ok((patch, original)) => {
                VENUE_ROOT_MATCH_ORIG.store(original, Ordering::Release);
                patches.push(patch);
            }
            Err(error) => notes.push(error),
        }
        let (mut ui_patches, mut ui_notes) = crate::ui::patches(base);
        patches.append(&mut ui_patches);
        notes.append(&mut ui_notes);
        match hook_entry_call(
            base + RVA_MARKER_PARSE,
            ENTRY_MARKER_PARSE,
            marker_parse_detour as *const () as usize,
            "marker parser",
        ) {
            Ok((patch, original)) => {
                MARKER_PARSE_ORIG.store(original, Ordering::Release);
                patches.push(patch);
            }
            Err(error) => notes.push(error),
        }
    }

    let (mut config_patches, mut config_notes) = crate::config_probe::patches(base);
    patches.append(&mut config_patches);
    notes.append(&mut config_notes);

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
