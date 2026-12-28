// Extended Radios VISE plugin.
//
// Data-first radio extension for the title (supported build 1.0.2.1):
//   - serves complete patched family-86 / family-166 resources from loose
//     files at the RPF decoded read seam, before the title builds its own
//     audio config tables;
//   - serves custom AWC files by redirecting only Core.RadioStation.<song>.awc
//     device opens to loose files under the extended-radios/ folder beside the .asi;
//   - serves synthetic stream names for the custom provider/wave records;
//   - writes compiled marker events for custom songs before the native marker
//     parser runs;
//   - registers song/artist text labels through VISE's GameUI text_set.
//
// No live audio-config table is cloned, mutated, reconciled, or repaired.

#include <vise.hpp>
#include <vise/game_ui.hpp>

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifdef __MINGW32__
#include <windows.h>
#else
#include <Windows.h>
#endif

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <limits>
#include <mutex>
#include <span>
#include <string>
#include <string_view>
#include <unordered_map>
#include <utility>
#include <vector>

#ifndef EXTENDED_RADIOS_VERSION
#define EXTENDED_RADIOS_VERSION "0.20.1"
#endif

namespace {

// ---------------------------------------------------------------------------
// 1.0.2.1 constants
// ---------------------------------------------------------------------------

constexpr uint64_t kRvaConfigSize       = 0x01331670ull;
constexpr uint64_t kRvaConfigRead       = 0x00314330ull;
constexpr uint64_t kRvaTextFind         = 0x037580D0ull;
constexpr uint64_t kRvaDictLookup       = 0x004FFE10ull;
constexpr uint64_t kRvaTrackTextId      = 0x02462C30ull;
constexpr uint64_t kRvaSongText         = 0x04C0BBD0ull;
constexpr uint64_t kRvaArtistText       = 0x04C0BD00ull;
constexpr uint64_t kRvaBlockSoundCreate = 0x011CA840ull;
constexpr uint64_t kRvaNameById         = 0x00048D80ull;
constexpr uint64_t kRvaStreamBuild      = 0x000FC1B0ull;
constexpr uint64_t kRvaSoundState       = 0x04F99710ull;
constexpr uint64_t kRvaDeviceOpen       = 0x02A89670ull;
constexpr uint64_t kRvaMarkerParse      = 0x018718E0ull;
constexpr uint64_t kRvaBlockSchedule    = 0x043B23B0ull;
constexpr uint64_t kRvaStreamControlSetup = 0x043B2580ull;
constexpr uint64_t kRvaStreamBankCleanup  = 0x00110400ull;

constexpr uint64_t kRvaTrackHandleKey   = 0x04DD3330ull;
constexpr uint64_t kRvaMetadataObject   = 0x00E10050ull;
constexpr uint64_t kRvaObjectByKey      = 0x08EC090ull;
constexpr uint64_t kRvaMetadataParse    = 0x04ED7230ull;
constexpr uint64_t kRvaMarkerRef        = 0x04FFFA90ull;
constexpr uint64_t kRvaMetadataBankTable = 0x0A9246E8ull;
constexpr uint64_t kRvaStreamBankCount  = 0x09AB806Cull;
constexpr uint64_t kRvaStreamBankRefs   = 0x09AB8070ull;
constexpr uint64_t kRvaMetadataChildRecords = 0x04F133F0ull;
constexpr uint64_t kRvaMetadataChildSelect  = 0x04F13310ull;
constexpr uint64_t kRvaVectorGrow8      = 0x01F745B0ull;
constexpr uint64_t kRvaVectorGrow8TrackId = 0x01F74550ull;
constexpr uint32_t kMetadataBankStride  = 0x868u;
constexpr uint32_t kTagTrackId          = 0xA6D93246u;

constexpr uint64_t kStockFamily86Size   = 11030779ull;
constexpr uint64_t kStockFamily166Size  = 15574463ull;

constexpr uint8_t kExpectedConfigSize[] = {
    0x56, 0x57, 0x48, 0x83, 0xEC, 0x28,
};
constexpr uint8_t kExpectedConfigRead[] = {
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83,
    0xEC, 0x30, 0x44, 0x89, 0xCE, 0x4C, 0x89, 0xC7,
};
constexpr uint8_t kExpectedTextFind[] = {
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x78,
};
constexpr uint64_t kTextAnyTable = 0xFFFFFFFEA5B67FD4ull;
constexpr uint8_t kExpectedStreamBuild[] = {
    0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x50, 0x01, 0x00, 0x00, 0x48, 0xC7,
};
constexpr uint8_t kExpectedSoundState[] = {
    0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x8B, 0x41, 0x0C, 0x83, 0xF8, 0x01,
};
constexpr uint8_t kExpectedNameById[] = {
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xCE,
};
constexpr uint8_t kExpectedDeviceOpen[] = {
    0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x38,
    0x01, 0x00, 0x00, 0x4C, 0x89, 0xC7, 0x48, 0x89, 0xCE,
};
constexpr uint8_t kExpectedMarkerParse[] = {
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
};
constexpr uint8_t kExpectedBlockSchedule[] = {
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
};
constexpr uint8_t kExpectedDictLookup[] = {
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x89, 0xC8, 0xF7,
    0xD0, 0xA9, 0xFF, 0xFF, 0x3F, 0x00,
};
constexpr uint8_t kExpectedTrackTextId[] = {
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x01,
    0x48, 0x89, 0xCE, 0xFF, 0x90, 0x88, 0x00, 0x00,
    0x00,
};
constexpr uint8_t kExpectedRadioGetter[] = {
    0x56, 0x48, 0x83, 0xEC, 0x50, 0x48, 0x8B, 0x01,
    0x48, 0x8B, 0x49, 0x08, 0x48, 0x89, 0x44, 0x24,
    0x28,
};
constexpr uint8_t kExpectedBlockSoundCreate[] = {
    0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48,
    0x83, 0xEC, 0x30,
};
constexpr uint8_t kExpectedStreamControlSetup[] = {
    0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC,
    0x38, 0xC5, 0xFB, 0x10, 0x81, 0x48, 0x08, 0x00, 0x00,
};
constexpr uint32_t kCustomBlockSamples = 2926080u;

constexpr uint32_t kProgramCurrentTrack = 0x2F8u;
constexpr uint32_t kStateMemberIndex    = 0x10008u;
constexpr uint32_t kStateCursor         = 0x10010u;

// ---------------------------------------------------------------------------
// Bundle model
// ---------------------------------------------------------------------------

struct Station {
    uint32_t hash = 0;
    std::string folder;
    std::string ns;
};

struct Song {
    uint32_t station_index = 0;
    uint32_t text_id = 0;
    uint32_t stream_name_id = 0;
    uint32_t slot_key = 0;
    uint32_t channel_id = 0;
    uint32_t duration_ms = 0;
    uint32_t bpm_milli = 0;
    uint32_t title_label = 0;
    uint32_t artist_label = 0;
    std::string leaf;
    std::string awc_rel;
    std::string title;
    std::string artist;
    // Filled after the index is loaded; stable for the process lifetime.
    std::string stream_name;
    std::string stream_name_lower;
    std::string absolute_awc;
    std::vector<uint8_t> markers;
};

struct UiTextEntry {
    const void* vtable = nullptr;
    const char* text = nullptr;
};

struct UiTextObject {
    const void* vtable = nullptr;
    const char* text = nullptr;
};

struct Runtime {
    const vise_host_api_v1* host = nullptr;
    uint64_t image_base = 0;
    std::filesystem::path base_dir;
    std::filesystem::path data_dir;

    std::vector<uint8_t> family86;
    std::vector<uint8_t> family166;
    std::vector<Station> stations;
    std::vector<Song> songs;

    std::unordered_map<uint32_t, const Song*> by_name_id;
    std::unordered_map<uint32_t, const Song*> by_slot;
    std::unordered_map<std::string, const Song*> by_leaf;
    std::unordered_map<std::string, const Song*> by_stream_name;
    std::unordered_map<uint32_t, std::string> ui_labels;
    std::unordered_map<uint32_t, UiTextEntry> ui_entries;
    std::unordered_map<uint32_t, std::size_t> ui_dict_index;
    std::vector<uint32_t> ui_dict_hashes;
    std::vector<UiTextObject> ui_dict_objects;
    std::vector<uint8_t> ui_dict_buffers;
    std::mutex ui_dict_mutex;
    std::atomic<bool> ui_dict_template_ready{false};
    std::atomic<bool> ui_dict_objects_ready{false};
    const void* ui_dict_vtable = nullptr;
    uint8_t ui_dict_encoding = 0;

    std::vector<vise_handle_t> hook_handles;
    vise_handle_t tick_handle{};
    bool resources_loaded = false;
    bool early_hooks_installed = false;
    std::string load_error;
    std::string early_note;
    std::string init_note;

    bool labels_registered = false;
    bool text_find_hook_installed = false;
    bool text_find_slot_hook = false;
    bool dict_lookup_hook_installed = false;
    bool dict_lookup_slot_hook = false;
    bool track_text_hook_installed = false;
    bool track_text_slot_hook = false;
    bool song_text_slot_hook = false;
    bool artist_text_slot_hook = false;
    std::string custom_song_prefix = "*";
    uint64_t pause_state_native = 0;
    uint32_t label_attempts = 0;
    uint32_t config_size_hits = 0;
    uint32_t config_read_hits = 0;
    uint32_t name_hits = 0;
    uint32_t awc_hits = 0;
    uint32_t marker_hits = 0;
    bool audio_diagnostics = false;
};

Runtime g_rt;
std::atomic<uint32_t> g_served_family86{0};
std::atomic<uint32_t> g_served_family166{0};
std::atomic<uint32_t> g_marker_bank_writes{0};
std::atomic<uint32_t> g_awc_redirect_logs{0};
std::atomic<uint32_t> g_hook_errors{0};
std::atomic<uint32_t> g_config_read_calls{0};
std::atomic<uint32_t> g_config_size_calls{0};
std::atomic<uint32_t> g_config_read_unmatched_logs{0};
std::atomic<uint32_t> g_config_size_unmatched_logs{0};
std::atomic<bool> g_patch_drift_reported{false};

using ConfigSizeFn = uint64_t(uint64_t, uint32_t);
using ConfigReadFn = int32_t(uint64_t, uint64_t, void*, uint32_t);
using TextFindFn = void*(void*, uint32_t, uint8_t, void*);
using DictLookupFn = void*(uint32_t, uint32_t);
using TrackTextIdFn = uint32_t(uint64_t);
using RadioTextGetterFn = uint32_t(const uint64_t*);
using BlockSoundCreateFn = uint64_t(uint64_t, uint64_t, uint32_t, uint32_t, uint8_t);
using NameByIdFn = const char*(uint32_t);
using StreamBuildFn = void(uint64_t);
using SoundStateFn = void(uint64_t);
using DeviceOpenFn = uint64_t(uint64_t, const char*, uint64_t, uint64_t, uint64_t);
using MarkerParseFn = void(uint64_t);
using BlockScheduleFn = void(uint64_t, uint64_t);
using StreamControlSetupFn = void(uint64_t, uint32_t);
using StreamBankCleanupFn = void(uint64_t);
using TrackHandleKeyFn = void(uint32_t, uint32_t*);
using MetadataObjectFn = uint64_t(uint32_t);
using ObjectByKeyFn = uint64_t(uint32_t);
using MetadataParseFn = uint64_t(uint64_t, uint8_t*);
using MarkerRefFn = uint8_t(uint8_t*, uint64_t, uint32_t);
using ChildRecordsFn = uint64_t(uint64_t, int32_t);
using ChildSelectFn = int32_t(uint64_t, int32_t, uint32_t);
using VectorGrow8Fn = void(uint64_t, uint32_t);

ConfigSizeFn* g_orig_config_size = nullptr;
ConfigReadFn* g_orig_config_read = nullptr;
TextFindFn* g_orig_text_find = nullptr;
DictLookupFn* g_orig_dict_lookup = nullptr;
TrackTextIdFn* g_orig_track_text_id = nullptr;
RadioTextGetterFn* g_orig_song_text_getter = nullptr;
RadioTextGetterFn* g_orig_artist_text_getter = nullptr;
thread_local const Song* g_radio_getter_song = nullptr;
BlockSoundCreateFn* g_orig_block_sound_create = nullptr;
NameByIdFn* g_orig_name_by_id = nullptr;
StreamBuildFn* g_orig_stream_build = nullptr;
SoundStateFn* g_orig_sound_state = nullptr;
DeviceOpenFn* g_orig_device_open = nullptr;
MarkerParseFn* g_orig_marker_parse = nullptr;
BlockScheduleFn* g_orig_block_schedule = nullptr;
StreamControlSetupFn* g_orig_stream_control_setup = nullptr;

struct CustomBankState {
    uint32_t target_id = 0;
    uint32_t duration_ms = 0;
    double active_ms = 0.0;
};

std::mutex g_custom_banks_mutex;
std::unordered_map<uint64_t, CustomBankState> g_custom_banks;

std::filesystem::path current_module_dir();
std::string path_utf8(const std::filesystem::path& path);

std::mutex g_log_mutex;
std::ofstream g_log_file;
bool g_log_opened = false;
std::string g_log_path;

const char* log_level_name(vise_log_level_t level) noexcept
{
    switch (level) {
    case VISE_LOG_ERROR: return "ERROR";
    case VISE_LOG_WARN: return "WARN";
    case VISE_LOG_DEBUG: return "DEBUG";
    case VISE_LOG_TRACE: return "TRACE";
    default: return "INFO";
    }
}

void write_file_log(vise_log_level_t level, const std::string& message) noexcept
{
    try {
        std::lock_guard<std::mutex> lock(g_log_mutex);
        if (!g_log_opened) {
            g_log_opened = true;
            std::error_code ec;
            const std::filesystem::path dir = current_module_dir();
            const std::filesystem::path path = dir / L"extended-radios.log";
            const std::filesystem::path previous = dir / L"extended-radios.previous.log";
            std::filesystem::remove(previous, ec);
            if (std::filesystem::exists(path, ec)) {
                std::filesystem::rename(path, previous, ec);
            }
            g_log_file.open(path, std::ios::binary | std::ios::trunc);
            g_log_path = path_utf8(path);
        }
        if (!g_log_file.is_open()) {
            return;
        }
        SYSTEMTIME st{};
        GetLocalTime(&st);
        char stamp[48]{};
        std::snprintf(stamp, sizeof(stamp), "%04u-%02u-%02u %02u:%02u:%02u.%03u",
                      static_cast<unsigned>(st.wYear), static_cast<unsigned>(st.wMonth),
                      static_cast<unsigned>(st.wDay), static_cast<unsigned>(st.wHour),
                      static_cast<unsigned>(st.wMinute), static_cast<unsigned>(st.wSecond),
                      static_cast<unsigned>(st.wMilliseconds));
        g_log_file << stamp << "  " << log_level_name(level) << "  " << message << '\n';
        g_log_file.flush();
    } catch (...) {
    }
}

void log_line(vise_log_level_t level, const std::string& message) noexcept
{
    write_file_log(level, message);
    if (g_rt.host != nullptr && g_rt.host->log != nullptr) {
        try {
            g_rt.host->log(g_rt.host->ctx, level, vise::view(message));
        } catch (...) {
        }
    }
}

std::string hex32(uint32_t value)
{
    char buffer[11];
    std::snprintf(buffer, sizeof(buffer), "0x%08x", value);
    return buffer;
}

std::string hex64(uint64_t value)
{
    char buffer[19];
    std::snprintf(buffer, sizeof(buffer), "0x%016llx", static_cast<unsigned long long>(value));
    return buffer;
}

std::string lower_ascii(std::string_view input)
{
    std::string output;
    output.resize(input.size());
    for (std::size_t i = 0; i < input.size(); ++i) {
        unsigned char c = static_cast<unsigned char>(input[i]);
        if (c >= 'A' && c <= 'Z') {
            c = static_cast<unsigned char>(c - 'A' + 'a');
        }
        output[i] = static_cast<char>(c);
    }
    return output;
}

uint32_t joaat_lower_ascii(std::string_view text)
{
    uint32_t hash = 0;
    for (unsigned char c : text) {
        if (c >= 'A' && c <= 'Z') {
            c = static_cast<unsigned char>(c - 'A' + 'a');
        }
        hash += c;
        hash += hash << 10;
        hash ^= hash >> 6;
    }
    hash += hash << 3;
    hash ^= hash >> 11;
    hash += hash << 15;
    return hash;
}

// ---------------------------------------------------------------------------
// Small memory helpers
// ---------------------------------------------------------------------------

template <typename T>
bool mem_read(uint64_t address, T& value) noexcept
{
    if (address < 0x10000ull) {
        return false;
    }
    std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
    return true;
}

template <typename T>
bool mem_write(uint64_t address, const T& value) noexcept
{
    if (address < 0x10000ull) {
        return false;
    }
    std::memcpy(reinterpret_cast<void*>(address), &value, sizeof(T));
    return true;
}

bool read_u8(uint64_t address, uint8_t& value) noexcept { return mem_read(address, value); }
bool read_u16(uint64_t address, uint16_t& value) noexcept { return mem_read(address, value); }
bool read_u32(uint64_t address, uint32_t& value) noexcept { return mem_read(address, value); }
bool read_u64(uint64_t address, uint64_t& value) noexcept { return mem_read(address, value); }
bool write_u32(uint64_t address, uint32_t value) noexcept { return mem_write(address, value); }
bool write_u64(uint64_t address, uint64_t value) noexcept { return mem_write(address, value); }
bool write_bytes(uint64_t address, const void* data, std::size_t size) noexcept
{
    if (address < 0x10000ull || data == nullptr || size == 0u) {
        return false;
    }
    std::memcpy(reinterpret_cast<void*>(address), data, size);
    return true;
}

// ---------------------------------------------------------------------------
// Bundle index ("ERIX" version 1)
// ---------------------------------------------------------------------------

bool read_file(const std::filesystem::path& path, std::vector<uint8_t>& out, std::string& error)
{
    std::error_code ec;
    const auto size = std::filesystem::file_size(path, ec);
    if (ec || size < 8u || size > 128ull * 1024ull * 1024ull) {
        error = "cannot read " + path.string() + ": " + (ec ? ec.message() : "bad size");
        return false;
    }
    std::ifstream in(path, std::ios::binary);
    if (!in) {
        error = "cannot open " + path.string();
        return false;
    }
    out.resize(static_cast<std::size_t>(size));
    in.read(reinterpret_cast<char*>(out.data()), static_cast<std::streamsize>(out.size()));
    if (!in) {
        error = "short read " + path.string();
        out.clear();
        return false;
    }
    return true;
}

bool parse_index(const std::filesystem::path& data_dir, std::string& error)
{
    std::vector<uint8_t> raw;
    if (!read_file(data_dir / "index.bin", raw, error)) {
        return false;
    }
    auto u32 = [&](std::size_t at, uint32_t& value) -> bool {
        if (at > raw.size() || raw.size() - at < 4u) {
            return false;
        }
        value = static_cast<uint32_t>(raw[at]) |
                (static_cast<uint32_t>(raw[at + 1]) << 8) |
                (static_cast<uint32_t>(raw[at + 2]) << 16) |
                (static_cast<uint32_t>(raw[at + 3]) << 24);
        return true;
    };
    if (raw.size() < 64u || std::memcmp(raw.data(), "ERIX", 4) != 0) {
        error = "index.bin is not an ERIX index";
        return false;
    }
    uint32_t version = 0, station_count = 0, song_count = 0;
    uint32_t stations_off = 0, songs_off = 0, strings_off = 0, strings_size = 0;
    uint32_t markers_off = 0, markers_size = 0;
    u32(4, version);
    u32(8, station_count);
    u32(12, song_count);
    u32(16, stations_off);
    u32(20, songs_off);
    u32(24, strings_off);
    u32(28, strings_size);
    u32(32, markers_off);
    u32(36, markers_size);
    if (version != 1u || station_count == 0u || song_count == 0u ||
        station_count > 4096u || song_count > 65536u) {
        error = "unsupported ERIX index header";
        return false;
    }
    constexpr uint32_t kStationRec = 32u;
    constexpr uint32_t kSongRec = 80u;
    const uint64_t station_end = static_cast<uint64_t>(stations_off) + static_cast<uint64_t>(station_count) * kStationRec;
    const uint64_t song_end = static_cast<uint64_t>(songs_off) + static_cast<uint64_t>(song_count) * kSongRec;
    const uint64_t strings_end = static_cast<uint64_t>(strings_off) + strings_size;
    const uint64_t markers_end = static_cast<uint64_t>(markers_off) + markers_size;
    if (stations_off < 64u || station_end > raw.size() || song_end > raw.size() ||
        strings_end > raw.size() || markers_end > raw.size()) {
        error = "ERIX index sections are out of bounds";
        return false;
    }
    const uint8_t* strings = raw.data() + strings_off;
    const uint8_t* markers = raw.data() + markers_off;
    auto text = [&](uint32_t off, uint32_t len, std::string& out) -> bool {
        if (off > strings_size || len > strings_size - off) {
            return false;
        }
        out.assign(reinterpret_cast<const char*>(strings + off), len);
        return true;
    };

    g_rt.stations.clear();
    g_rt.songs.clear();
    g_rt.stations.reserve(station_count);
    g_rt.songs.reserve(song_count);

    for (uint32_t i = 0; i < station_count; ++i) {
        const std::size_t base = stations_off + static_cast<std::size_t>(i) * kStationRec;
        Station st{};
        uint32_t folder_off = 0, folder_len = 0, ns_off = 0, ns_len = 0;
        u32(base + 0, st.hash);
        u32(base + 4, folder_off);
        u32(base + 8, folder_len);
        u32(base + 12, ns_off);
        u32(base + 16, ns_len);
        if (!text(folder_off, folder_len, st.folder) || !text(ns_off, ns_len, st.ns)) {
            error = "station text is out of bounds";
            return false;
        }
        g_rt.stations.push_back(std::move(st));
    }

    for (uint32_t i = 0; i < song_count; ++i) {
        const std::size_t base = songs_off + static_cast<std::size_t>(i) * kSongRec;
        uint32_t f[20]{};
        for (uint32_t k = 0; k < 20u; ++k) {
            u32(base + static_cast<std::size_t>(k) * 4u, f[k]);
        }
        Song song{};
        song.station_index = f[0];
        song.text_id = f[1];
        song.stream_name_id = f[2];
        song.slot_key = f[3];
        song.channel_id = f[4];
        song.duration_ms = f[5];
        song.bpm_milli = f[6];
        song.title_label = f[7];
        song.artist_label = f[8];
        if (song.station_index >= g_rt.stations.size()) {
            error = "song station index is out of bounds";
            return false;
        }
        if (!text(f[9], f[10], song.leaf) || !text(f[11], f[12], song.awc_rel) ||
            !text(f[13], f[14], song.title) || !text(f[15], f[16], song.artist)) {
            error = "song text is out of bounds";
            return false;
        }
        const uint32_t moff = f[17], mlen = f[18];
        if (moff > markers_size || mlen > markers_size - moff || (mlen % 16u) != 0u) {
            error = "song marker bytes are out of bounds";
            return false;
        }
        song.markers.assign(markers + moff, markers + moff + mlen);
        g_rt.songs.push_back(std::move(song));
    }

    g_rt.by_name_id.clear();
    g_rt.by_slot.clear();
    g_rt.by_leaf.clear();
    g_rt.by_stream_name.clear();
    for (Song& song : g_rt.songs) {
        const Station& station = g_rt.stations[song.station_index];
        song.stream_name = station.ns + "\\" + song.leaf;
        song.stream_name_lower = lower_ascii(song.stream_name);
        std::filesystem::path awc = data_dir;
        for (char& c : song.awc_rel) {
            if (c == '/') {
                c = '\\';
            }
        }
        awc /= std::filesystem::path(song.awc_rel);
        std::error_code ec;
        const auto absolute_path = std::filesystem::absolute(awc, ec);
        const std::u8string utf8_path = absolute_path.u8string();
        song.absolute_awc.assign(reinterpret_cast<const char*>(utf8_path.data()), utf8_path.size());
        g_rt.by_name_id.emplace(song.stream_name_id, &song);
        g_rt.by_slot.emplace(song.slot_key, &song);
        g_rt.by_leaf.emplace(lower_ascii(song.leaf), &song);
        g_rt.by_stream_name.emplace(song.stream_name_lower, &song);
    }
    return true;
}

std::filesystem::path current_module_dir()
{
    HMODULE module = nullptr;
    if (GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                               GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                           reinterpret_cast<LPCWSTR>(&current_module_dir), &module) == 0 ||
        module == nullptr) {
        return std::filesystem::current_path();
    }
    wchar_t buffer[MAX_PATH * 4]{};
    const DWORD length = GetModuleFileNameW(module, buffer, static_cast<DWORD>(std::size(buffer)));
    if (length == 0u || length >= std::size(buffer)) {
        return std::filesystem::current_path();
    }
    return std::filesystem::path(buffer).parent_path();
}

std::string path_utf8(const std::filesystem::path& path)
{
    const std::u8string text = path.u8string();
    return std::string(reinterpret_cast<const char*>(text.data()), text.size());
}

std::filesystem::path resolve_base_dir(const std::filesystem::path& plugin_dir)
{
    const std::wstring leaf = plugin_dir.filename().wstring();
    if (_wcsicmp(leaf.c_str(), L"plugins") == 0 && plugin_dir.has_parent_path()) {
        return plugin_dir.parent_path();
    }
    return plugin_dir;
}

std::string trim_ascii(std::string value)
{
    auto is_space = [](unsigned char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n'; };
    std::size_t begin = 0;
    while (begin < value.size() && is_space(static_cast<unsigned char>(value[begin]))) {
        ++begin;
    }
    std::size_t end = value.size();
    while (end > begin && is_space(static_cast<unsigned char>(value[end - 1]))) {
        --end;
    }
    return value.substr(begin, end - begin);
}

std::string lower_copy(std::string value)
{
    for (char& ch : value) {
        if (ch >= 'A' && ch <= 'Z') {
            ch = static_cast<char>(ch - 'A' + 'a');
        }
    }
    return value;
}

bool prefix_is_off(const std::string& value)
{
    const std::string lower = lower_copy(trim_ascii(value));
    return lower.empty() || lower == "off" || lower == "false" || lower == "no" || lower == "0" || lower == "none";
}

void load_config(const std::filesystem::path& plugin_dir)
{
    const std::filesystem::path path = plugin_dir / L"extended-radios.ini";
    std::ifstream in(path);
    if (!in) {
        log_line(VISE_LOG_INFO, "[config] ini not found at " + path_utf8(path) + " (defaults)");
        return;
    }
    std::string prefix = "*";
    bool marker_enabled = true;
    bool audio_diagnostics = false;
    std::string line;
    while (std::getline(in, line)) {
        if (!line.empty() && line.back() == '\r') {
            line.pop_back();
        }
        const auto comment = line.find_first_of(";#");
        if (comment != std::string::npos) {
            line.erase(comment);
        }
        const auto eq = line.find('=');
        if (eq == std::string::npos) {
            continue;
        }
        std::string key = lower_copy(trim_ascii(line.substr(0, eq)));
        std::string value = trim_ascii(line.substr(eq + 1));
        if (value.size() >= 2 &&
            ((value.front() == '"' && value.back() == '"') ||
             (value.front() == '\'' && value.back() == '\''))) {
            value = value.substr(1, value.size() - 2);
        }
        if (key == "ui_custom_song_marker") {
            const std::string lower = lower_copy(value);
            marker_enabled = !(lower == "off" || lower == "false" || lower == "no" || lower == "0");
        } else if (key == "ui_custom_song_prefix" || key == "custom_song_prefix") {
            if (prefix_is_off(value)) {
                prefix.clear();
            } else {
                prefix = value;
            }
        } else if (key == "audio_diagnostics" || key == "hot_diagnostics") {
            const std::string lower = lower_copy(value);
            audio_diagnostics = !(lower == "off" || lower == "false" || lower == "no" || lower == "0" ||
                                  lower.empty());
        }
    }
    g_rt.audio_diagnostics = audio_diagnostics;
    g_rt.custom_song_prefix = marker_enabled ? prefix : std::string{};
    log_line(VISE_LOG_INFO, "[config] loaded " + path_utf8(path) + " prefix=\"" +
                                g_rt.custom_song_prefix + "\" diagnostics=" +
                                (g_rt.audio_diagnostics ? "on" : "off"));
}

bool load_bundle(const std::filesystem::path& plugin_dir, uint64_t image_base, std::string& error)
{
    load_config(plugin_dir);
    if (g_rt.resources_loaded) {
        if (image_base != 0u) {
            g_rt.image_base = image_base;
        }
        return true;
    }
    g_rt.base_dir = resolve_base_dir(plugin_dir);
    g_rt.data_dir = plugin_dir / L"extended-radios";
    if (image_base != 0u) {
        g_rt.image_base = image_base;
    }
    log_line(VISE_LOG_INFO, "[load] plugin_dir=" + path_utf8(plugin_dir) +
                                " data_dir=" + path_utf8(g_rt.data_dir) +
                                " image_base=" + hex64(image_base));
    if (!std::filesystem::is_directory(g_rt.data_dir)) {
        error = "missing data folder " + path_utf8(g_rt.data_dir);
        log_line(VISE_LOG_ERROR, "[load] " + error);
        return false;
    }
    if (!parse_index(g_rt.data_dir, error)) {
        log_line(VISE_LOG_ERROR, "[load] " + error);
        return false;
    }
    // Derive label hashes from our numeric text ids at runtime so they match
    // the game's lowercase %dS/%dA hash regardless of older index files.
    for (Song& song : g_rt.songs) {
        const std::string base = std::to_string(song.text_id);
        song.title_label = joaat_lower_ascii(base + "S");
        song.artist_label = joaat_lower_ascii(base + "A");
    }
    if (!read_file(g_rt.data_dir / L"family86.bin", g_rt.family86, error) ||
        !read_file(g_rt.data_dir / L"family166.bin", g_rt.family166, error)) {
        log_line(VISE_LOG_ERROR, "[load] " + error);
        return false;
    }
    auto check_family = [](const std::vector<uint8_t>& bytes, uint32_t family) -> bool {
        if (bytes.size() < 8u) {
            return false;
        }
        uint32_t got = 0;
        std::memcpy(&got, bytes.data(), 4u);
        return got == family;
    };
    if (!check_family(g_rt.family86, 86u) || !check_family(g_rt.family166, 166u)) {
        error = "native resource header mismatch";
        return false;
    }
    g_rt.resources_loaded = true;
    log_line(VISE_LOG_INFO, "[load] loaded " + std::to_string(g_rt.stations.size()) +
                                " stations, " + std::to_string(g_rt.songs.size()) +
                                " songs; family86=" + std::to_string(g_rt.family86.size()) +
                                " bytes; family166=" + std::to_string(g_rt.family166.size()) +
                                " bytes");
    return true;
}

// ---------------------------------------------------------------------------
// Early inline hooks for the audio-config resources
// ---------------------------------------------------------------------------

struct EarlyPatch {
    uint8_t* target = nullptr;
    uint8_t* relay = nullptr;
    void* detour = nullptr;
    uint32_t patch_len = 0;
    uint8_t original[32]{};
    const char* name = "hook";
};

uint8_t* alloc_near(uintptr_t near_address, std::size_t size) noexcept
{
    const uintptr_t granularity = 0x10000u;
    const uintptr_t start = near_address & ~(granularity - 1u);
    constexpr uintptr_t kReach = 0x70000000ull;
    for (uintptr_t distance = granularity; distance < kReach; distance += granularity) {
        for (int direction = -1; direction <= 1; direction += 2) {
            const uintptr_t candidate = direction < 0 ? start - distance : start + distance;
            if (candidate < 0x10000u || candidate > 0x7FFFFFFF0000ull - size) {
                continue;
            }
            MEMORY_BASIC_INFORMATION info{};
            if (VirtualQuery(reinterpret_cast<const void*>(candidate), &info, sizeof(info)) == 0 ||
                info.State != MEM_FREE) {
                continue;
            }
            const uintptr_t region_start = reinterpret_cast<uintptr_t>(info.BaseAddress);
            const uintptr_t region_end = region_start + info.RegionSize;
            const uintptr_t aligned = (candidate + granularity - 1u) & ~(granularity - 1u);
            if (aligned + size > region_end) {
                continue;
            }
            void* block = VirtualAlloc(reinterpret_cast<void*>(aligned), size,
                                       MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            if (block != nullptr) {
                return static_cast<uint8_t*>(block);
            }
        }
    }
    return nullptr;
}

bool install_early_patch(EarlyPatch& patch, uint64_t target_address, void* detour,
                         void** original_slot, const uint8_t* expected, std::size_t expected_len,
                         uint32_t patch_len, std::string& error)
{
    if (patch_len < 5u || patch_len > sizeof(patch.original) || expected_len < patch_len) {
        error = "bad early patch description";
        return false;
    }
    auto* target = reinterpret_cast<uint8_t*>(static_cast<uintptr_t>(target_address));
    if (std::memcmp(target, expected, expected_len) != 0) {
        error = "prologue mismatch";
        return false;
    }
    uint8_t* block = alloc_near(static_cast<uintptr_t>(target_address), 0x1000u);
    if (block == nullptr) {
        error = "no executable memory near target";
        return false;
    }
    uint8_t* trampoline = block;
    uint8_t* relay = block + 0x200u;
    std::memcpy(trampoline, target, patch_len);
    const uint8_t abs_jump[6] = {0xFF, 0x25, 0x00, 0x00, 0x00, 0x00};
    std::memcpy(trampoline + patch_len, abs_jump, sizeof(abs_jump));
    const uint64_t resume = target_address + patch_len;
    std::memcpy(trampoline + patch_len + sizeof(abs_jump), &resume, sizeof(resume));
    std::memcpy(relay, abs_jump, sizeof(abs_jump));
    const uint64_t detour_address = reinterpret_cast<uint64_t>(detour);
    std::memcpy(relay + sizeof(abs_jump), &detour_address, sizeof(detour_address));

    DWORD old = 0;
    if (!VirtualProtect(block, 0x1000u, PAGE_EXECUTE_READ, &old)) {
        error = "VirtualProtect(block) failed";
        return false;
    }
    const int64_t rel = static_cast<int64_t>(reinterpret_cast<uintptr_t>(relay)) -
                        static_cast<int64_t>(target_address + 5u);
    if (rel < std::numeric_limits<int32_t>::min() || rel > std::numeric_limits<int32_t>::max()) {
        error = "relay out of range";
        return false;
    }
    uint8_t code[16]{};
    code[0] = 0xE9;
    const int32_t rel32 = static_cast<int32_t>(rel);
    std::memcpy(code + 1, &rel32, sizeof(rel32));
    for (uint32_t i = 5u; i < patch_len; ++i) {
        code[i] = 0x90;
    }
    if (!VirtualProtect(target, patch_len, PAGE_EXECUTE_READWRITE, &old)) {
        error = "VirtualProtect(target) failed";
        return false;
    }
    std::memcpy(patch.original, target, patch_len);
    std::memcpy(target, code, patch_len);
    FlushInstructionCache(GetCurrentProcess(), target, patch_len);
    DWORD restored = 0;
    VirtualProtect(target, patch_len, old, &restored);
    patch.target = target;
    patch.relay = relay;
    patch.detour = detour;
    patch.patch_len = patch_len;
    if (original_slot != nullptr) {
        *original_slot = trampoline;
    }
    return true;
}

void revert_early_patch(EarlyPatch& patch) noexcept
{
    if (patch.target == nullptr || patch.patch_len == 0u) {
        return;
    }
    DWORD old = 0;
    if (VirtualProtect(patch.target, patch.patch_len, PAGE_EXECUTE_READWRITE, &old)) {
        std::memcpy(patch.target, patch.original, patch.patch_len);
        FlushInstructionCache(GetCurrentProcess(), patch.target, patch.patch_len);
        DWORD restored = 0;
        VirtualProtect(patch.target, patch.patch_len, old, &restored);
    }
    patch.target = nullptr;
    patch.relay = nullptr;
    patch.detour = nullptr;
    patch.patch_len = 0u;
}

EarlyPatch g_early_size_patch{};
EarlyPatch g_early_read_patch{};

bool early_patch_intact(const EarlyPatch& patch) noexcept
{
    if (patch.target == nullptr || patch.relay == nullptr || patch.patch_len < 5u) {
        return false;
    }
    if (patch.target[0] != 0xE9) {
        return false;
    }
    int32_t rel = 0;
    std::memcpy(&rel, patch.target + 1, sizeof(rel));
    const uintptr_t destination = reinterpret_cast<uintptr_t>(patch.target) + 5u +
                                  static_cast<intptr_t>(rel);
    return destination == reinterpret_cast<uintptr_t>(patch.relay);
}

void log_patch_status(const EarlyPatch& patch, const char* label) noexcept
{
    if (patch.target == nullptr) {
        log_line(VISE_LOG_WARN, std::string("[verify] ") + label + " not installed");
        return;
    }
    uint8_t bytes[16]{};
    std::memcpy(bytes, patch.target, std::min<uint32_t>(patch.patch_len, sizeof(bytes)));
    std::string hex;
    for (uint32_t i = 0; i < std::min<uint32_t>(patch.patch_len, 8u); ++i) {
        char part[4]{};
        std::snprintf(part, sizeof(part), "%02x", static_cast<unsigned>(bytes[i]));
        hex += part;
    }
    const bool intact = early_patch_intact(patch);
    log_line(intact ? VISE_LOG_INFO : VISE_LOG_WARN,
             std::string("[verify] ") + label + (intact ? " intact" : " CHANGED") +
                 " target=" + hex64(reinterpret_cast<uintptr_t>(patch.target)) +
                 " relay=" + hex64(reinterpret_cast<uintptr_t>(patch.relay)) +
                 " bytes=" + hex);
}

void log_target_bytes(const char* label, uint64_t rva) noexcept
{
    if (g_rt.image_base < 0x10000u) {
        return;
    }
    uint8_t bytes[8]{};
    const uint64_t address = g_rt.image_base + rva;
    std::memcpy(bytes, reinterpret_cast<const void*>(address), sizeof(bytes));
    std::string hex;
    for (uint8_t b : bytes) {
        char part[4]{};
        std::snprintf(part, sizeof(part), "%02x", static_cast<unsigned>(b));
        hex += part;
    }
    log_line(VISE_LOG_INFO, std::string("[verify] ") + label + " target=" + hex64(address) +
                                " bytes=" + hex);
}

// ---------------------------------------------------------------------------
// Config resource detours
// ---------------------------------------------------------------------------

int32_t config_read_detour(uint64_t entry, uint64_t state, void* dest, uint32_t count)
{
    auto* original = g_orig_config_read;
    if (original == nullptr) {
        static std::atomic<uint32_t> missing_logged{0};
        if (missing_logged.fetch_add(1u) < 8u) {
            log_line(VISE_LOG_ERROR, "[config-read] original pointer missing");
        }
        return -1;
    }
    uint32_t member_index = 0;
    const bool have_index = read_u32(state + kStateMemberIndex, member_index);
    uint64_t stock_size = 0;
    bool have_stock = false;
    if (g_orig_config_size != nullptr && have_index) {
        stock_size = g_orig_config_size(entry, member_index);
        have_stock = true;
    }
    const uint32_t call_no = g_config_read_calls.fetch_add(1u);
    const std::vector<uint8_t>* buffer = nullptr;
    if (have_stock && stock_size == kStockFamily86Size) {
        buffer = &g_rt.family86;
    } else if (have_stock && stock_size == kStockFamily166Size) {
        buffer = &g_rt.family166;
    }
    if (buffer == nullptr) {
        const uint32_t unmatched = g_config_read_unmatched_logs.fetch_add(1u);
        if (call_no < 24u || unmatched < 16u) {
            uint64_t offset = 0;
            const bool have_offset = read_u64(state + kStateCursor, offset);
            log_line(VISE_LOG_INFO,
                     "[config-read] passthrough call=" + std::to_string(call_no) +
                         " entry=" + hex64(entry) + " state=" + hex64(state) +
                         " idx=" + (have_index ? std::to_string(member_index) : std::string("?")) +
                         " stock=" + (have_stock ? std::to_string(stock_size) : std::string("?")) +
                         " offset=" + (have_offset ? std::to_string(offset) : std::string("?")) +
                         " count=" + std::to_string(count) + " dest=" + hex64(reinterpret_cast<uintptr_t>(dest)));
        }
        return original(entry, state, dest, count);
    }
    const char* name = buffer == &g_rt.family86 ? "family-86" : "family-166";
    uint64_t offset = 0;
    const bool have_offset = read_u64(state + kStateCursor, offset);
    if (!have_offset || offset >= buffer->size() || count == 0u) {
        static std::atomic<uint32_t> zero_logged{0};
        if (zero_logged.fetch_add(1u) < 12u) {
            log_line(VISE_LOG_WARN,
                     std::string("[config-read] matched ") + name + " call=" + std::to_string(call_no) +
                         " but have_offset=" + (have_offset ? "yes" : "no") +
                         " offset=" + std::to_string(offset) +
                         " size=" + std::to_string(buffer->size()) +
                         " count=" + std::to_string(count) + " -> 0");
        }
        return 0;
    }
    if (dest == nullptr) {
        log_line(VISE_LOG_WARN, std::string("[config-read] matched ") + name +
                                    " but dest is null -> -1");
        return -1;
    }
    const std::size_t take = std::min<std::size_t>(count, buffer->size() - static_cast<std::size_t>(offset));
    std::memcpy(dest, buffer->data() + offset, take);
    const uint64_t next = offset + take;
    if (!write_u64(state + kStateCursor, next)) {
        return -1;
    }
    auto& served = buffer == &g_rt.family86 ? g_served_family86 : g_served_family166;
    const uint32_t before = served.fetch_add(static_cast<uint32_t>(take));
    static std::atomic<uint32_t> matched_logs_f86{0};
    static std::atomic<uint32_t> matched_logs_f166{0};
    auto& matched_log = buffer == &g_rt.family86 ? matched_logs_f86 : matched_logs_f166;
    if (before == 0u || matched_log.fetch_add(1u) < 8u) {
        log_line(VISE_LOG_INFO,
                 std::string("[config] serving ") + name + " call=" + std::to_string(call_no) +
                     " entry=" + hex64(entry) + " state=" + hex64(state) +
                     " offset=" + std::to_string(offset) + " count=" + std::to_string(count) +
                     " take=" + std::to_string(take) +
                     " size=" + std::to_string(buffer->size()));
    }
    if (next == buffer->size()) {
        log_line(VISE_LOG_INFO,
                 std::string("[config] served ") + name + " complete");
    }
    return static_cast<int32_t>(take);
}

uint64_t config_size_detour(uint64_t entry, uint32_t index)
{
    auto* original = g_orig_config_size;
    if (original == nullptr) {
        return 0;
    }
    const uint64_t stock = original(entry, index);
    const uint32_t call_no = g_config_size_calls.fetch_add(1u);
    if (stock == kStockFamily86Size && !g_rt.family86.empty()) {
        if (g_rt.config_size_hits++ < 8u) {
            log_line(VISE_LOG_INFO, "[config] family-86 size call=" + std::to_string(call_no) +
                                        " entry=" + hex64(entry) + " idx=" + hex32(index) +
                                        " " + std::to_string(stock) + " -> " +
                                        std::to_string(g_rt.family86.size()));
        }
        return g_rt.family86.size();
    }
    if (stock == kStockFamily166Size && !g_rt.family166.empty()) {
        if (g_rt.config_size_hits++ < 8u) {
            log_line(VISE_LOG_INFO, "[config] family-166 size call=" + std::to_string(call_no) +
                                        " entry=" + hex64(entry) + " idx=" + hex32(index) +
                                        " " + std::to_string(stock) + " -> " +
                                        std::to_string(g_rt.family166.size()));
        }
        return g_rt.family166.size();
    }
    const uint32_t unmatched = g_config_size_unmatched_logs.fetch_add(1u);
    if (call_no < 24u || unmatched < 16u) {
        log_line(VISE_LOG_INFO, "[config-size] passthrough call=" + std::to_string(call_no) +
                                    " entry=" + hex64(entry) + " idx=" + hex32(index) +
                                    " stock=" + std::to_string(stock));
    }
    return stock;
}

// ---------------------------------------------------------------------------
// Stream name / AWC path detours
// ---------------------------------------------------------------------------

const char* name_by_id_detour(uint32_t id)
{
    const auto it = g_rt.by_name_id.find(id);
    if (it != g_rt.by_name_id.end()) {
        if (g_rt.name_hits++ < 32u) {
            try {
                log_line(VISE_LOG_INFO, "[name] " + hex32(id) + " -> " + it->second->stream_name);
            } catch (...) {
            }
        }
        return it->second->stream_name.c_str();
    }
    return g_orig_name_by_id != nullptr ? g_orig_name_by_id(id) : nullptr;
}

const Song* find_song_for_awc_path(const char* raw_path)
{
    if (raw_path == nullptr || *raw_path == '\0') {
        return nullptr;
    }
    std::string path = lower_ascii(raw_path);
    for (char& c : path) {
        if (c == '/') {
            c = '\\';
        }
    }
    if (path.size() >= 4u && path.compare(path.size() - 4u, 4u, ".awc") == 0) {
        path.resize(path.size() - 4u);
    }
    const auto at = path.rfind("core.radiostation.");
    if (at != std::string::npos) {
        const std::string key = path.substr(at);
        const auto it = g_rt.by_stream_name.find(key);
        if (it != g_rt.by_stream_name.end()) {
            return it->second;
        }
        return nullptr;
    }
    // A custom device path without the namespace still has to name RadioStation.
    if (path.find("radiostation") == std::string::npos) {
        return nullptr;
    }
    const auto slash = path.find_last_of("\\/");
    const std::string leaf = slash == std::string::npos ? path : path.substr(slash + 1);
    const auto it = g_rt.by_leaf.find(leaf);
    return it != g_rt.by_leaf.end() ? it->second : nullptr;
}

uint64_t device_open_detour(uint64_t a, const char* path, uint64_t c, uint64_t flag, uint64_t e)
{
    auto* original = g_orig_device_open;
    if (original == nullptr) {
        return 0;
    }
    if (g_rt.resources_loaded) {
        const Song* song = nullptr;
        try {
            song = find_song_for_awc_path(path);
        } catch (...) {
            song = nullptr;
        }
        if (song != nullptr && !song->absolute_awc.empty()) {
            const uint32_t awc_no = g_awc_redirect_logs.fetch_add(1u, std::memory_order_relaxed);
        if (awc_no < 512u) {
                try {
                    log_line(VISE_LOG_INFO, "[awc] open=" + std::to_string(awc_no) + " leaf=" +
                                                song->leaf + " path=" +
                                                std::string(path != nullptr ? path : "?") + " -> " +
                                                song->absolute_awc);
                } catch (...) {
                }
            }
            return original(a, song->absolute_awc.c_str(), c, 0u, e);
        }
    }
    return original(a, path, c, flag, e);
}

// ---------------------------------------------------------------------------
// Marker child write + native marker parser detour
// ---------------------------------------------------------------------------

bool marker_indices(uint64_t program, uint64_t& marker, uint32_t (&indices)[2])
{
    indices[0] = 0xFFFFFFFFu;
    indices[1] = 0xFFFFFFFFu;
    if (g_rt.image_base < 0x10000u || program < 0x10000u) {
        return false;
    }
    uint64_t carrier = 0, track = 0;
    if (!read_u64(program + 0x318u, carrier) || carrier < 0x10000u ||
        !read_u64(carrier + 0x48u, marker) || marker < 0x10000u ||
        !read_u64(program + kProgramCurrentTrack, track) || track < 0x10000u) {
        return false;
    }
    uint32_t handle = 0;
    if (!read_u32(track + 0xCu, handle)) {
        return false;
    }
    const auto key_fn = reinterpret_cast<TrackHandleKeyFn*>(g_rt.image_base + kRvaTrackHandleKey);
    const auto obj_fn = reinterpret_cast<MetadataObjectFn*>(g_rt.image_base + kRvaMetadataObject);
    const auto get_fn = reinterpret_cast<ObjectByKeyFn*>(g_rt.image_base + kRvaObjectByKey);
    const auto parse_fn = reinterpret_cast<MetadataParseFn*>(g_rt.image_base + kRvaMetadataParse);
    uint32_t key = 0;
    key_fn(handle, &key);
    const uint64_t obj = obj_fn(key);
    if (obj < 0x10000u) {
        return false;
    }
    uint8_t count = 0;
    read_u8(obj + 5u, count);
    count = std::min<uint8_t>(count, static_cast<uint8_t>(2));
    for (uint8_t i = 0; i < count; ++i) {
        uint32_t hash = 0;
        if (!read_u32(obj + 6u + static_cast<uint64_t>(i) * 4u, hash)) {
            continue;
        }
        uint32_t child_key = 0;
        key_fn(hash, &child_key);
        const uint64_t child = get_fn(child_key);
        uint8_t kind = 0;
        if (child < 0x10000u || !read_u8(child, kind) || kind != 0x0Cu) {
            continue;
        }
        uint8_t parsed[0x100]{};
        const uint64_t cursor = parse_fn(child, parsed);
        if (cursor >= 0x10000u) {
            uint32_t index = 0xFFFFFFFFu;
            if (read_u32(cursor + 4u, index)) {
                indices[i] = index;
            }
        }
    }
    return true;
}

struct SavedBankWrite {
    uint64_t data = 0;
    uint64_t record = 0;
    uint64_t old_packed = 0;
    std::vector<uint8_t> original;
};

void restore_bank_events(std::vector<SavedBankWrite>& saved) noexcept
{
    for (auto it = saved.rbegin(); it != saved.rend(); ++it) {
        if (!it->original.empty()) {
            write_bytes(it->data, it->original.data(), it->original.size());
        }
        write_u64(it->record, it->old_packed);
    }
}

bool write_custom_bank_events(uint64_t program, const Song& song,
                              std::vector<SavedBankWrite>& saved)
{
    if (song.markers.empty() || (song.markers.size() % 16u) != 0u ||
        g_rt.image_base < 0x10000u) {
        return false;
    }
    uint64_t marker = 0;
    uint32_t indices[2]{};
    if (!marker_indices(program, marker, indices)) {
        return false;
    }
    const auto ref_fn = reinterpret_cast<MarkerRefFn*>(g_rt.image_base + kRvaMarkerRef);
    const auto records_fn =
        reinterpret_cast<ChildRecordsFn*>(g_rt.image_base + kRvaMetadataChildRecords);
    const auto select_fn =
        reinterpret_cast<ChildSelectFn*>(g_rt.image_base + kRvaMetadataChildSelect);
    bool wrote = false;
    for (uint32_t index : indices) {
        if (index == 0xFFFFFFFFu) {
            continue;
        }
        uint8_t reference[8]{};
        reference[0] = 0xFF;
        reference[1] = 0xFF;
        reference[2] = 0xFF;
        reference[3] = 0xFF;
        if (ref_fn(reference, marker, index) == 0u) {
            continue;
        }
        int16_t bank_slot = 0;
        uint16_t index_word = 0;
        std::memcpy(&bank_slot, reference, sizeof(bank_slot));
        std::memcpy(&index_word, reference + 2, sizeof(index_word));
        if (bank_slot < 0 || index_word == 0xFFFFu) {
            continue;
        }
        uint64_t table = 0;
        if (!read_u64(g_rt.image_base + kRvaMetadataBankTable, table) || table < 0x10000u) {
            continue;
        }
        const uint64_t bank = table + static_cast<uint64_t>(bank_slot) * kMetadataBankStride;
        uint64_t block = 0;
        if (!read_u64(bank + 8u, block) || block < 0x10000u) {
            continue;
        }
        uint64_t child_source = 0;
        if (!read_u64(block + 0x30u, child_source) || child_source < 0x10000u) {
            continue;
        }
        const int32_t selected = select_fn(block + 0x30u, static_cast<int32_t>(index_word), 0xD4CB98BDu);
        const uint64_t records = records_fn(block + 0x30u, static_cast<int32_t>(index_word));
        if (selected < 0 || records < 0x10000u) {
            continue;
        }
        const uint64_t record_addr = records + static_cast<uint64_t>(selected) * 8u;
        uint64_t packed = 0;
        if (!read_u64(record_addr, packed)) {
            continue;
        }
        const uint64_t offset = packed & 0x0FFFFFFFull;
        const uint64_t old_size = (packed >> 28u) & 0x0FFFFFFFull;
        const uint8_t tag = static_cast<uint8_t>((packed >> 56u) & 0xFFu);
        if (tag != 0xBDu || song.markers.size() > old_size || old_size > (4ull << 20)) {
            continue;
        }
        const uint64_t data = child_source + offset;
        SavedBankWrite entry{};
        entry.data = data;
        entry.record = record_addr;
        entry.old_packed = packed;
        entry.original.resize(static_cast<std::size_t>(old_size));
        std::memcpy(entry.original.data(), reinterpret_cast<const void*>(data), entry.original.size());
        if (!write_bytes(data, song.markers.data(), song.markers.size())) {
            continue;
        }
        const uint64_t new_packed = (packed & ~(0x0FFFFFFFull << 28u)) |
                                    (static_cast<uint64_t>(song.markers.size()) << 28u);
        if (!write_u64(record_addr, new_packed)) {
            write_bytes(data, entry.original.data(), entry.original.size());
            continue;
        }
        saved.push_back(std::move(entry));
        wrote = true;
    }
    if (wrote && g_marker_bank_writes.fetch_add(1u) < 16u) {
        log_line(VISE_LOG_INFO, "[markers] staged " + std::to_string(song.markers.size() / 16u) +
                                    " events for " + song.leaf + " (restored after parse)");
    }
    return wrote;
}

struct BeatSection {
    uint32_t position_ms;
    uint32_t beats;
};

void beat_sections_for(const Song& song, std::vector<BeatSection>& sections, uint32_t& total_beats)
{
    const double step = song.bpm_milli > 0u ? 60000.0 / (static_cast<double>(song.bpm_milli) / 1000.0)
                                           : 500.0;
    total_beats = static_cast<uint32_t>(std::max(1.0, std::floor(static_cast<double>(song.duration_ms) / step)));
    uint32_t beat = 0;
    while (beat < total_beats) {
        const uint32_t value = std::min(total_beats - beat, 64u);
        sections.push_back({static_cast<uint32_t>(std::llround(static_cast<double>(beat) * step)), value});
        beat += value;
    }
    const uint32_t end = static_cast<uint32_t>(std::llround(static_cast<double>(total_beats) * step));
    if (!sections.empty() && sections.back().position_ms != end) {
        sections.push_back({end, 1u});
    }
}

void inject_custom_trackids(uint64_t program, const Song& song)
{
    if (song.markers.empty() || g_rt.image_base < 0x10000u) {
        return;
    }
    std::vector<std::pair<uint32_t, uint32_t>> entries;
    for (std::size_t at = 0; at + 16u <= song.markers.size(); at += 16u) {
        uint32_t tag = 0;
        std::memcpy(&tag, song.markers.data() + at, 4u);
        if (tag != kTagTrackId) {
            continue;
        }
        float value = 0.0f;
        uint32_t position = 0;
        std::memcpy(&value, song.markers.data() + at + 4u, 4u);
        std::memcpy(&position, song.markers.data() + at + 8u, 4u);
        const uint32_t position_ms = static_cast<uint32_t>(
            std::llround(static_cast<double>(position) * 1000.0 / 48000.0));
        entries.emplace_back(position_ms, static_cast<uint32_t>(std::llround(value)));
    }
    if (entries.empty()) {
        return;
    }
    uint32_t capacity = 0;
    if (!read_u32(program + 0xB8u, capacity)) {
        return;
    }
    const uint32_t needed = static_cast<uint32_t>(entries.size());
    if (capacity < needed) {
        const auto grow = reinterpret_cast<VectorGrow8Fn*>(
            g_rt.image_base + kRvaVectorGrow8TrackId);
        grow(program + 0xB8u, needed);
    }
    uint64_t data = 0;
    if (!read_u64(program + 0xC0u, data) || data < 0x10000u) {
        return;
    }
    for (std::size_t i = 0; i < entries.size(); ++i) {
        if (!write_u32(data + i * 8u, entries[i].first) ||
            !write_u32(data + i * 8u + 4u, entries[i].second)) {
            return;
        }
    }
    write_u32(program + 0xBCu, needed);
    if (g_rt.marker_hits++ < 8u) {
        log_line(VISE_LOG_INFO, "[markers] injected TRACKID fallback for " + song.leaf +
                                    " id=" + std::to_string(entries.front().second));
    }
}

void inject_custom_beats(uint64_t program, const Song& song)
{
    if (song.duration_ms == 0u || g_rt.image_base < 0x10000u) {
        return;
    }
    std::vector<BeatSection> sections;
    uint32_t total_beats = 0;
    beat_sections_for(song, sections, total_beats);
    if (sections.size() < 2u) {
        return;
    }
    uint32_t capacity = 0;
    if (!read_u32(program + 0xC8u, capacity)) {
        return;
    }
    const uint32_t needed = static_cast<uint32_t>(sections.size());
    if (capacity < needed) {
        const auto grow = reinterpret_cast<VectorGrow8Fn*>(g_rt.image_base + kRvaVectorGrow8);
        grow(program + 0xC8u, needed);
    }
    uint64_t data = 0;
    if (!read_u64(program + 0xD0u, data) || data < 0x10000u) {
        return;
    }
    for (std::size_t i = 0; i < sections.size(); ++i) {
        if (!write_u32(data + i * 8u, sections[i].position_ms) ||
            !write_u32(data + i * 8u + 4u, sections[i].beats)) {
            return;
        }
    }
    write_u32(program + 0xCCu, needed);
    if (g_rt.marker_hits++ < 8u) {
        log_line(VISE_LOG_INFO, "[markers] injected beat fallback for " + song.leaf +
                                    " sections=" + std::to_string(sections.size()));
    }
}

void marker_parse_detour(uint64_t program)
{
    // Staging temporarily edits a shared metadata bank child. Serialize the
    // parse calls that go through this detour so another audio thread cannot
    // parse a stock program while the custom events are staged.
    static std::atomic_flag parse_lock = ATOMIC_FLAG_INIT;
    while (parse_lock.test_and_set(std::memory_order_acquire)) {
        YieldProcessor();
    }
    struct Unlock {
        std::atomic_flag& flag;
        ~Unlock() { flag.clear(std::memory_order_release); }
    } unlock{parse_lock};

    const Song* custom = nullptr;
    if (program >= 0x10000u) {
        uint64_t track = 0;
        uint32_t slot = 0;
        if (read_u64(program + kProgramCurrentTrack, track) && track >= 0x10000u &&
            read_u32(track + 8u, slot)) {
            const auto it = g_rt.by_slot.find(slot);
            if (it != g_rt.by_slot.end()) {
                custom = it->second;
            }
        }
    }
    std::vector<SavedBankWrite> bank_writes;
    bool bank_written = false;
    if (custom != nullptr) {
        try {
            bank_written = write_custom_bank_events(program, *custom, bank_writes);
        } catch (...) {
            bank_written = false;
        }
    }
    if (g_orig_marker_parse != nullptr) {
        g_orig_marker_parse(program);
    }
    try {
        restore_bank_events(bank_writes);
    } catch (...) {
    }
    if (custom != nullptr) {
        try {
            if (bank_written) {
                if (g_rt.marker_hits++ < 8u) {
                    uint32_t track_count = 0, beat_count = 0;
                    read_u32(program + 0xBCu, track_count);
                    read_u32(program + 0xCCu, beat_count);
                    log_line(VISE_LOG_INFO, "[markers] native parser ran for " + custom->leaf +
                                                " trackids=" + std::to_string(track_count) +
                                                " beats=" + std::to_string(beat_count));
                }
            } else {
                inject_custom_trackids(program, *custom);
                inject_custom_beats(program, *custom);
            }
        } catch (...) {
        }
    }
}

// ---------------------------------------------------------------------------
// Block scheduler correction for custom streams
// ---------------------------------------------------------------------------

void block_schedule_detour(uint64_t bank, uint64_t event)
{
    // Diagnostics only. The native scheduler receives unmodified arguments.
    static std::atomic<uint32_t> calls{0};
    static std::atomic<uint32_t> custom_logs{0};
    static std::atomic<uint32_t> other_logs{0};
    static std::mutex log_mutex;
    static std::unordered_map<uint64_t, std::pair<double, uint32_t>> last_custom_logged;
    static std::unordered_map<uint64_t, double> last_other_logged;
    const uint32_t call_no = calls.fetch_add(1u);
    bool logged_custom = false;
    uint32_t pre_count = 0;
    if (bank >= 0x10000u && event >= 0x10000u) {
        uint64_t stream_entry = 0;
        uint32_t id = 0;
        const bool have_stream = read_u64(bank + 0xC0u, stream_entry) && stream_entry >= 0x10000u &&
                                 read_u32(stream_entry + 4u, id);
        const auto found = have_stream ? g_rt.by_name_id.find(id) : g_rt.by_name_id.end();
        const bool is_custom = have_stream && found != g_rt.by_name_id.end();
        uint64_t desc = 0;
        uint32_t samples = 0;
        uint16_t rate = 0;
        uint8_t channels = 0;
        const bool have_desc = read_u64(bank + 0xD0u, desc) && desc >= 0x10000u &&
                               read_u32(desc + 0x10u, samples) && read_u16(desc + 0x16u, rate) &&
                               read_u8(desc + 0x19u, channels);
        const double denominator = static_cast<double>(rate) * static_cast<double>(channels);
        const double duration = (have_desc && denominator > 0.0)
                                    ? static_cast<double>(samples) / denominator
                                    : 0.0;
        uint64_t bits = 0;
        double time = 0.0;
        const bool have_time = read_u64(event + 0x18u, bits);
        if (have_time) {
            std::memcpy(&time, &bits, sizeof(time));
        }
        uint8_t ev20 = 0, ev21 = 0;
        read_u8(event + 0x20u, ev20);
        read_u8(event + 0x21u, ev21);
        read_u32(event + 4u, pre_count);

        uint32_t desc_count = 0;
        uint64_t table_ptr = 0;
        bool table_ok = false;
        uint32_t table0 = 0, table1 = 0, table_last = 0;
        if (have_desc) {
            read_u32(desc, desc_count);
            table_ok = read_u64(bank + 0xD8u, table_ptr) && table_ptr >= 0x10000u &&
                       desc_count > 0u && desc_count <= 4096u;
        }
        if (table_ok) {
            uint32_t previous = 0;
            for (uint32_t i = 0; i < desc_count; ++i) {
                uint32_t entry = 0;
                if (!read_u32(table_ptr + static_cast<uint64_t>(i) * 4u, entry)) {
                    table_ok = false;
                    break;
                }
                if (i == 0u && entry != 0u) {
                    table_ok = false;
                    break;
                }
                if (i != 0u && entry <= previous) {
                    table_ok = false;
                    break;
                }
                if (i == 0u) table0 = entry;
                if (i == 1u) table1 = entry;
                if (i + 1u == desc_count) table_last = entry;
                previous = entry;
            }
            if (table_ok && desc_count > 0u && table_last >= samples) {
                table_ok = false;
            }
        }
        int predicted = -1;
        bool used_fallback = false;
        uint32_t pos = 0;
        if (have_desc && std::isfinite(time) && time >= 0.0 && rate != 0u && ev20 != 0u) {
            const double position_d =
                std::floor(static_cast<double>(rate) * static_cast<double>(ev20) * time);
            if (position_d >= 0.0 && position_d < static_cast<double>(samples)) {
                pos = static_cast<uint32_t>(position_d);
                if (table_ok) {
                    for (uint32_t i = 0; i < desc_count; ++i) {
                        uint32_t start = 0;
                        read_u32(table_ptr + static_cast<uint64_t>(i) * 4u, start);
                        const uint32_t end =
                            (i + 1u < desc_count) ? [&]() {
                                uint32_t next = 0;
                                read_u32(table_ptr + static_cast<uint64_t>(i + 1u) * 4u, next);
                                return next;
                            }()
                                                  : samples;
                        if (pos >= start && pos < end) {
                            predicted = static_cast<int>(i);
                            break;
                        }
                    }
                } else if (desc_count > 0u && rate == 48000u && ev20 == 2u) {
                    const uint64_t guess = static_cast<uint64_t>(pos) / kCustomBlockSamples;
                    predicted = static_cast<int>(std::min<uint64_t>(guess, desc_count - 1u));
                    used_fallback = true;
                }
            }
        }
        bool log_custom = false;
        if (is_custom) {
            std::lock_guard<std::mutex> lock(log_mutex);
            if (last_custom_logged.size() >= 2048u) {
                last_custom_logged.clear();
            }
            const auto previous = last_custom_logged.find(event);
            const bool near_end = duration > 0.0 && std::isfinite(time) &&
                                  time >= duration - 0.5;
            const bool changed = previous == last_custom_logged.end() ||
                                 previous->second.second != pre_count ||
                                 std::fabs(time - previous->second.first) >= 0.25 ||
                                 near_end;
            if (changed) {
                last_custom_logged[event] = {time, pre_count};
                log_custom = custom_logs.fetch_add(1u) < 2048u;
            }
        }
        if (log_custom) {
            logged_custom = true;
            char line[896]{};
            std::snprintf(line, sizeof(line),
                          "[voice] blocksched #%u bank=0x%llx event=0x%llx stream=0x%llx "
                          "id=0x%08x leaf=%s desc=0x%llx samples=%u rate=%u ch=%u dur=%.3f "
                          "time=%.3f ev20=%u ev21=%u evpre=%u pos=%u bcount=%u "
                          "pred=%d tbl_ok=%d fallback=%d tbl=0x%llx t0=%u t1=%u tlast=%u",
                          call_no, static_cast<unsigned long long>(bank),
                          static_cast<unsigned long long>(event),
                          static_cast<unsigned long long>(stream_entry), id,
                          found != g_rt.by_name_id.end() ? found->second->leaf.c_str() : "?",
                          static_cast<unsigned long long>(desc), samples,
                          static_cast<unsigned>(rate), static_cast<unsigned>(channels),
                          duration, time, static_cast<unsigned>(ev20), static_cast<unsigned>(ev21),
                          pre_count, pos, desc_count, predicted,
                          table_ok ? 1 : 0, used_fallback ? 1 : 0,
                          static_cast<unsigned long long>(table_ptr), table0, table1, table_last);
            log_line(VISE_LOG_INFO, line);
        } else if (!is_custom) {
            bool log_other = false;
            if (have_desc && duration > 0.0 && std::isfinite(time) && time >= duration - 0.5) {
                std::lock_guard<std::mutex> lock(log_mutex);
                if (last_other_logged.size() >= 1024u) {
                    last_other_logged.clear();
                }
                if (last_other_logged.find(event) == last_other_logged.end()) {
                    last_other_logged.emplace(event, time);
                    log_other = other_logs.fetch_add(1u) < 256u;
                }
            } else if (call_no < 64u) {
                log_other = other_logs.fetch_add(1u) < 24u;
            }
            if (log_other) {
                char line[512]{};
                std::snprintf(line, sizeof(line),
                              "[voice] blocksched-other #%u bank=0x%llx event=0x%llx stream=0x%llx "
                              "id=0x%08x desc=0x%llx samples=%u rate=%u ch=%u dur=%.3f time=%.3f "
                              "pred=%d bcount=%u evpre=%u",
                              call_no, static_cast<unsigned long long>(bank),
                              static_cast<unsigned long long>(event),
                              static_cast<unsigned long long>(stream_entry), id,
                              static_cast<unsigned long long>(desc), samples,
                              static_cast<unsigned>(rate), static_cast<unsigned>(channels),
                              duration, time, predicted, desc_count, pre_count);
                log_line(VISE_LOG_INFO, line);
            }
        }
    }
    if (g_orig_block_schedule != nullptr) {
        g_orig_block_schedule(bank, event);
    }
    if (logged_custom && event >= 0x10000u) {
        uint32_t post_count = 0;
        read_u32(event + 4u, post_count);
        std::string appended;
        for (uint32_t i = pre_count; i < post_count && i < pre_count + 4u; ++i) {
            uint64_t sound = 0;
            read_u64(event + 8u + static_cast<uint64_t>(i) * 8u, sound);
            uint32_t sid = 0, sblock = 0;
            if (sound >= 0x10000u) {
                read_u32(sound + 4u, sid);
                read_u32(sound + 8u, sblock);
            }
            if (!appended.empty()) appended += ",";
            appended += hex32(sid) + ":" + std::to_string(static_cast<int32_t>(sblock));
        }
        char line[256]{};
        std::snprintf(line, sizeof(line), "[voice] blocksched-post #%u pre=%u post=%u appended=%s",
                      call_no, pre_count, post_count, appended.empty() ? "-" : appended.c_str());
        log_line(VISE_LOG_INFO, line);
    }
}

uint64_t block_sound_create_detour(uint64_t list, uint64_t id_block, uint32_t base, uint32_t length,
                                   uint8_t release)
{
    // Diagnostics only. The native block sound receives unmodified arguments.
    auto* original = g_orig_block_sound_create;
    const uint32_t id = static_cast<uint32_t>(id_block);
    const uint32_t block = static_cast<uint32_t>(id_block >> 32u);
    const uint64_t caller = reinterpret_cast<uint64_t>(__builtin_return_address(0));
    const uint64_t caller_rva = caller >= g_rt.image_base ? caller - g_rt.image_base : caller;
    if (id >= 0x40000000u) {
        const auto found = g_rt.by_name_id.find(id);
        if (found != g_rt.by_name_id.end()) {
            static std::atomic<uint32_t> logs{0};
            if (logs.fetch_add(1u) < 192u) {
                char line[384]{};
                std::snprintf(line, sizeof(line),
                              "[voice] block-create caller=0x%llx id=0x%08x leaf=%s block=%d "
                              "base=0x%x len=0x%x list=0x%llx",
                              static_cast<unsigned long long>(caller_rva), id,
                              found->second->leaf.c_str(), static_cast<int32_t>(block),
                              base, length, static_cast<unsigned long long>(list));
                log_line(VISE_LOG_INFO, line);
            }
        }
    }
    return original != nullptr ? original(list, id_block, base, length, release) : 0u;
}

// ---------------------------------------------------------------------------
// Custom stream bank cleanup
// ---------------------------------------------------------------------------

bool query_game_pause_flags(uint32_t& out_flags) noexcept
{
    out_flags = 0u;
    if (g_rt.host == nullptr || g_rt.pause_state_native == 0u) {
        return false;
    }
    vise::NativeCall call;
    const vise::Host api(g_rt.host);
    if (api.invoke_native(g_rt.pause_state_native, call) != VISE_OK ||
        call.ctx.return_count < 1u) {
        return false;
    }
    out_flags = call.return_u32(0u);
    return true;
}

bool stream_bank_ref_slot(uint64_t bank, uint64_t& slot) noexcept
{
    constexpr uint64_t kMaxUserAddress = 0x00007FFFFFFFFFFFull;
    slot = 0;
    if (g_rt.image_base < 0x10000u || bank < 0x10000u ||
        bank > kMaxUserAddress - 0x1000ull) {
        return false;
    }
    uint16_t bank_id = 0;
    uint32_t count = 0;
    uint64_t table = 0;
    if (!read_u16(bank + 0xB4u, bank_id) ||
        !read_u32(g_rt.image_base + kRvaStreamBankCount, count) ||
        count == 0u || count > 4096u || bank_id >= count ||
        !read_u64(g_rt.image_base + kRvaStreamBankRefs, table) ||
        table < 0x10000u || table > kMaxUserAddress - static_cast<uint64_t>(count) * 4u) {
        return false;
    }
    slot = table + static_cast<uint64_t>(bank_id) * 4u;
    return true;
}

bool bank_control_holder_matches(uint64_t bank, uint32_t target_id) noexcept
{
    constexpr uint64_t kMaxUserAddress = 0x00007FFFFFFFFFFFull;
    uint64_t entry = 0;
    if (!read_u64(bank + 0xC0u, entry) || entry < 0x10000u ||
        entry > kMaxUserAddress - 0x100ull) {
        return false;
    }
    uint32_t id = 0;
    return read_u32(entry + 4u, id) && id == target_id;
}

void cleanup_custom_bank(uint64_t bank)
{
    if (g_rt.image_base < 0x10000u) {
        return;
    }
    const auto cleanup =
        reinterpret_cast<StreamBankCleanupFn*>(g_rt.image_base + kRvaStreamBankCleanup);
    if (cleanup != nullptr) {
        cleanup(bank);
    }
    // Stream update checks +0x861 before it uses the cleared descriptor.
    const uint8_t inactive = 0;
    write_bytes(bank + 0x861u, &inactive, sizeof(inactive));
    // The title skips bank reuse while the gate entry is non-zero.
    uint64_t slot = 0;
    if (stream_bank_ref_slot(bank, slot)) {
        write_u32(slot, 0u);
    }
}

void stream_control_setup_detour(uint64_t bank, uint32_t target_id)
{
    if (g_orig_stream_control_setup != nullptr) {
        g_orig_stream_control_setup(bank, target_id);
    }
    if (bank < 0x10000u) {
        return;
    }
    const auto found =
        target_id >= 0x40000000u ? g_rt.by_name_id.find(target_id) : g_rt.by_name_id.end();
    std::lock_guard<std::mutex> lock(g_custom_banks_mutex);
    if (found == g_rt.by_name_id.end()) {
        g_custom_banks.erase(bank);
        return;
    }
    if (g_custom_banks.size() >= 128u) {
        g_custom_banks.clear();
    }
    CustomBankState& state = g_custom_banks[bank];
    state.target_id = target_id;
    state.duration_ms = found->second->duration_ms;
    state.active_ms = 0.0;
    log_line(VISE_LOG_INFO, "[bank] tracking bank=" + hex64(bank) + " target=" +
                                hex32(target_id) + " duration_ms=" +
                                std::to_string(state.duration_ms));
}

void cleanup_finished_custom_banks(double dt_seconds)
{
    if (g_rt.image_base < 0x10000u || g_rt.pause_state_native == 0u) {
        return;
    }
    {
        std::lock_guard<std::mutex> lock(g_custom_banks_mutex);
        if (g_custom_banks.empty()) {
            return;
        }
    }
    uint32_t pause_flags = 0u;
    if (!query_game_pause_flags(pause_flags)) {
        static std::atomic<bool> warned{false};
        if (!warned.exchange(true, std::memory_order_acq_rel)) {
            log_line(VISE_LOG_WARN,
                     "[bank] pause-state native call failed; holding custom stream bank cleanup");
        }
        return;
    }
    // MISC::_GET_PAUSE_STATE_FLAGS: bit 0 system pause, bit 1 user pause,
    // bit 2 menu/pause-menu. Ignore the unrelated high state bit.
    if ((pause_flags & 0x07u) != 0u) {
        return;
    }
    double dt = 0.0;
    if (std::isfinite(dt_seconds) && dt_seconds > 0.0) {
        dt = std::min(dt_seconds, 0.25);
    }
    struct FinishedBank {
        uint64_t bank = 0;
        uint32_t target_id = 0;
        double active_ms = 0.0;
    };
    std::vector<FinishedBank> finished;
    {
        std::lock_guard<std::mutex> lock(g_custom_banks_mutex);
        for (auto& [bank, state] : g_custom_banks) {
            state.active_ms += dt * 1000.0;
            const double due = static_cast<double>(state.duration_ms) + 5000.0;
            if (state.active_ms >= due) {
                finished.push_back({bank, state.target_id, state.active_ms});
            }
        }
    }
    for (const FinishedBank& item : finished) {
        {
            std::lock_guard<std::mutex> lock(g_custom_banks_mutex);
            const auto it = g_custom_banks.find(item.bank);
            if (it == g_custom_banks.end() || it->second.target_id != item.target_id) {
                continue;
            }
            g_custom_banks.erase(it);
        }
        if (!bank_control_holder_matches(item.bank, item.target_id)) {
            continue;
        }
        cleanup_custom_bank(item.bank);
        log_line(VISE_LOG_INFO, "[bank] cleaned bank=" + hex64(item.bank) + " target=" +
                                    hex32(item.target_id) + " active_ms=" +
                                    std::to_string(static_cast<unsigned long long>(item.active_ms)));
    }
}

// ---------------------------------------------------------------------------
// Stream build / sound state diagnostics
// ---------------------------------------------------------------------------

void stream_build_detour(uint64_t sound)
{
    auto* original = g_orig_stream_build;
    if (original == nullptr) {
        return;
    }
    if (sound >= 0x10000u) {
        static std::atomic<uint32_t> build_logs{0};
        uint32_t id = 0;
        if (read_u32(sound + 4u, id)) {
            const auto found = g_rt.by_name_id.find(id);
            if (found != g_rt.by_name_id.end() && build_logs.fetch_add(1u) < 256u) {
                uint32_t block = 0, base = 0, max_len = 0, stride = 0, state = 0;
                uint8_t voice = 0, release = 0;
                uint64_t ptr = 0;
                read_u32(sound + 8u, block);
                read_u32(sound + 0x90u, base);
                read_u32(sound + 0x94u, max_len);
                read_u32(sound + 0x98u, stride);
                read_u64(sound + 0xA0u, ptr);
                read_u8(sound + 0xA8u, voice);
                read_u8(sound + 0xAAu, release);
                read_u32(sound + 0xCu, state);
                const uint64_t range_offset = block == 0xFFFFFFFFu
                                                  ? 0ull
                                                  : static_cast<uint64_t>(base) +
                                                        static_cast<uint64_t>(stride) *
                                                            static_cast<uint64_t>(block);
                const uint32_t range_len = stride != 0u ? stride : max_len;
                const uint32_t queue_cap = g_rt.image_base >= 0x10000u
                                               ? [&]() { uint32_t v = 0; read_u32(g_rt.image_base + 0x09AB8170ull, v); return v; }()
                                               : 0u;
                const uint32_t queue_head = g_rt.image_base >= 0x10000u
                                                ? [&]() { uint32_t v = 0; read_u32(g_rt.image_base + 0x09AB8174ull, v); return v; }()
                                                : 0u;
                const uint32_t queue_tail = g_rt.image_base >= 0x10000u
                                                ? [&]() { uint32_t v = 0; read_u32(g_rt.image_base + 0x09AB8178ull, v); return v; }()
                                                : 0u;
                char line[512]{};
                std::snprintf(line, sizeof(line),
                              "[voice] build sound=0x%llx id=0x%08x leaf=%s state=%u voice=%u "
                              "block=%d base=0x%x max_len=0x%x stride=0x%x ptr=0x%llx "
                              "range_offset=0x%llx range_len=0x%x release=%u "
                              "qcap=%u qhead=%u qtail=%u",
                              static_cast<unsigned long long>(sound), id,
                              found->second->leaf.c_str(), state,
                              static_cast<unsigned>(voice), static_cast<int32_t>(block), base,
                              max_len, stride, static_cast<unsigned long long>(ptr),
                              static_cast<unsigned long long>(range_offset), range_len,
                              static_cast<unsigned>(release), queue_cap, queue_head, queue_tail);
                log_line(VISE_LOG_INFO, line);
            }
        }
    }
    original(sound);
}

struct SoundSnapshot {
    uint32_t state = 0;
    uint32_t block = 0;
    uint32_t base = 0;
    uint32_t len = 0;
    uint32_t stride = 0;
    uint64_t ptr = 0;
    uint8_t voice = 0;
    uint8_t release = 0;
    bool operator==(const SoundSnapshot& other) const noexcept
    {
        return state == other.state && block == other.block && base == other.base &&
               len == other.len && stride == other.stride && ptr == other.ptr &&
               voice == other.voice && release == other.release;
    }
};

SoundSnapshot read_sound_snapshot(uint64_t sound) noexcept
{
    SoundSnapshot snap{};
    read_u32(sound + 0xCu, snap.state);
    read_u32(sound + 8u, snap.block);
    read_u32(sound + 0x90u, snap.base);
    read_u32(sound + 0x94u, snap.len);
    read_u32(sound + 0x98u, snap.stride);
    read_u64(sound + 0xA0u, snap.ptr);
    read_u8(sound + 0xA8u, snap.voice);
    read_u8(sound + 0xAAu, snap.release);
    return snap;
}

void sound_state_detour(uint64_t sound)
{
    auto* original = g_orig_sound_state;
    if (original == nullptr) {
        return;
    }
    if (sound >= 0x10000u) {
        uint32_t id = 0;
        read_u32(sound + 4u, id);
        const auto found = g_rt.by_name_id.find(id);
        if (found != g_rt.by_name_id.end()) {
            static std::mutex state_mutex;
            static std::unordered_map<uint64_t, SoundSnapshot> state_cache;
            static std::atomic<uint32_t> state_logs{0};
            const SoundSnapshot pre = read_sound_snapshot(sound);
            original(sound);
            const SoundSnapshot post = read_sound_snapshot(sound);
            bool changed = false;
            {
                std::lock_guard<std::mutex> lock(state_mutex);
                auto it = state_cache.find(sound);
                if (it == state_cache.end() || !(it->second == post)) {
                    changed = true;
                    if (state_cache.size() >= 4096u) {
                        state_cache.clear();
                    }
                    state_cache[sound] = post;
                }
            }
            if (changed && state_logs.fetch_add(1u) < 512u) {
                char line[383]{};
                std::snprintf(line, sizeof(line),
                              "[voice] state sound=0x%llx id=0x%08x leaf=%s state=%u->%u "
                              "voice=%u block=%d base=0x%x len=0x%x stride=0x%x ptr=0x%llx "
                              "release=%u",
                              static_cast<unsigned long long>(sound), id,
                              found->second->leaf.c_str(), pre.state, post.state,
                              static_cast<unsigned>(post.voice), static_cast<int32_t>(post.block),
                              post.base, post.len, post.stride,
                              static_cast<unsigned long long>(post.ptr),
                              static_cast<unsigned>(post.release));
                log_line(VISE_LOG_INFO, line);
            }
            return;
        }
    }
    original(sound);
}

// ---------------------------------------------------------------------------
// VISE text labels for custom TRACKID values
// ---------------------------------------------------------------------------

extern const void* const g_ui_text_vtable[6];

std::string display_title_for(const Song& song)
{
    std::string title = song.title;
    const std::string& prefix = g_rt.custom_song_prefix;
    if (!prefix.empty() && !title.starts_with(prefix)) {
        title.insert(0, prefix);
        if (!prefix.empty() && !(prefix.back() == ' ' || prefix.back() == '\t')) {
            title.insert(prefix.size(), 1, ' ');
        }
    }
    return title;
}

void prepare_ui_labels()
{
    g_rt.ui_labels.clear();
    g_rt.ui_labels.reserve(g_rt.songs.size() * 2u);
    for (const Song& song : g_rt.songs) {
        g_rt.ui_labels.emplace(song.title_label, display_title_for(song));
        g_rt.ui_labels.emplace(song.artist_label, song.artist);
    }
    g_rt.ui_entries.clear();
    g_rt.ui_entries.reserve(g_rt.ui_labels.size());
    g_rt.ui_dict_index.clear();
    g_rt.ui_dict_index.reserve(g_rt.ui_labels.size());
    g_rt.ui_dict_hashes.clear();
    g_rt.ui_dict_hashes.reserve(g_rt.ui_labels.size());
    std::size_t dict_index = 0;
    for (const auto& pair : g_rt.ui_labels) {
        UiTextEntry entry{};
        entry.vtable = g_ui_text_vtable;
        entry.text = pair.second.c_str();
        g_rt.ui_entries.emplace(pair.first, entry);
        g_rt.ui_dict_index.emplace(pair.first, dict_index++);
        g_rt.ui_dict_hashes.push_back(pair.first);
    }
    constexpr std::size_t kDictBufferStride = 512u;
    g_rt.ui_dict_objects.assign(g_rt.ui_dict_hashes.size(), UiTextObject{});
    g_rt.ui_dict_buffers.assign(g_rt.ui_dict_hashes.size() * kDictBufferStride, 0u);
    g_rt.ui_dict_template_ready.store(false, std::memory_order_release);
    g_rt.ui_dict_objects_ready.store(false, std::memory_order_release);
    g_rt.ui_dict_vtable = nullptr;
    g_rt.ui_dict_encoding = 0;
    log_line(VISE_LOG_INFO, "[ui] prepared " + std::to_string(g_rt.ui_labels.size()) +
                                " custom text labels prefix=\"" + g_rt.custom_song_prefix + "\"");
}

uint8_t detect_ui_text_encoding(uint64_t address)
{
    if (address < 0x10000ull || address >= 0x0000800000000000ull) {
        return 0;
    }
    uint8_t bytes[128]{};
    std::memcpy(bytes, reinterpret_cast<const void*>(static_cast<uintptr_t>(address)),
                sizeof(bytes));
    std::size_t text_len = 0;
    while (text_len < sizeof(bytes) && bytes[text_len] != 0u) {
        if (bytes[text_len] < 0x20u && bytes[text_len] != '\t') {
            break;
        }
        ++text_len;
    }
    if (text_len >= 2u && text_len < sizeof(bytes) && bytes[text_len] == 0u) {
        return 1u; // UTF-8
    }
    std::size_t units = 0;
    while (units * 2u + 1u < sizeof(bytes) && bytes[units * 2u + 1u] == 0u &&
           bytes[units * 2u] >= 0x20u) {
        ++units;
    }
    if (units > 0u && units * 2u + 1u < sizeof(bytes) && bytes[units * 2u] == 0u &&
        bytes[units * 2u + 1u] == 0u) {
        return 2u; // UTF-16LE
    }
    return 0u;
}

void fill_ui_text_buffer(uint8_t* buffer, std::size_t capacity, std::string_view text, uint8_t kind)
{
    if (buffer == nullptr || capacity == 0u) {
        return;
    }
    std::memset(buffer, 0, capacity);
    if (kind == 2u) {
        auto* units = reinterpret_cast<uint16_t*>(buffer);
        const std::size_t max_units = capacity / 2u;
        std::size_t out = 0;
        std::size_t at = 0;
        while (at < text.size() && out + 1u < max_units) {
            const auto b0 = static_cast<unsigned char>(text[at]);
            uint32_t cp = 0xFFFDu;
            std::size_t need = 1;
            if (b0 < 0x80u) {
                cp = b0;
            } else if ((b0 & 0xE0u) == 0xC0u && at + 1u < text.size()) {
                cp = (static_cast<uint32_t>(b0 & 0x1Fu) << 6u) |
                     (static_cast<unsigned char>(text[at + 1u]) & 0x3Fu);
                need = 2;
            } else if ((b0 & 0xF0u) == 0xE0u && at + 2u < text.size()) {
                cp = (static_cast<uint32_t>(b0 & 0x0Fu) << 12u) |
                     ((static_cast<unsigned char>(text[at + 1u]) & 0x3Fu) << 6u) |
                     (static_cast<unsigned char>(text[at + 2u]) & 0x3Fu);
                need = 3;
            } else if ((b0 & 0xF8u) == 0xF0u && at + 3u < text.size()) {
                cp = (static_cast<uint32_t>(b0 & 0x07u) << 18u) |
                     ((static_cast<unsigned char>(text[at + 1u]) & 0x3Fu) << 12u) |
                     ((static_cast<unsigned char>(text[at + 2u]) & 0x3Fu) << 6u) |
                     (static_cast<unsigned char>(text[at + 3u]) & 0x3Fu);
                need = 4;
            }
            at += need;
            if (cp <= 0xFFFFu) {
                units[out++] = static_cast<uint16_t>(cp);
            } else if (out + 2u < max_units) {
                cp -= 0x10000u;
                units[out++] = static_cast<uint16_t>(0xD800u + (cp >> 10u));
                units[out++] = static_cast<uint16_t>(0xDC00u + (cp & 0x3FFu));
            }
        }
        if (out < max_units) {
            units[out] = 0u;
        }
    } else {
        const std::size_t take = std::min(text.size(), capacity - 1u);
        if (take != 0u) {
            std::memcpy(buffer, text.data(), take);
        }
    }
}

void initialize_ui_dict_objects_locked()
{
    constexpr std::size_t kDictBufferStride = 512u;
    const auto vtable = g_rt.ui_dict_vtable;
    const uint8_t encoding = g_rt.ui_dict_encoding;
    if (vtable == nullptr || encoding == 0u) {
        return;
    }
    for (std::size_t i = 0; i < g_rt.ui_dict_hashes.size(); ++i) {
        const auto found = g_rt.ui_labels.find(g_rt.ui_dict_hashes[i]);
        if (found == g_rt.ui_labels.end()) {
            continue;
        }
        uint8_t* buffer = g_rt.ui_dict_buffers.data() + i * kDictBufferStride;
        fill_ui_text_buffer(buffer, kDictBufferStride, found->second, encoding);
        g_rt.ui_dict_objects[i].vtable = vtable;
        g_rt.ui_dict_objects[i].text = reinterpret_cast<const char*>(buffer);
    }
}

void capture_ui_dict_template(uint64_t answer)
{
    if (answer < 0x10000ull || g_rt.ui_dict_template_ready.load(std::memory_order_acquire)) {
        return;
    }
    uint64_t vtable = 0, text = 0;
    if (!read_u64(answer, vtable) || !read_u64(answer + 8u, text)) {
        return;
    }
    if (vtable < g_rt.image_base || vtable >= g_rt.image_base + 0x10000000ull) {
        return;
    }
    const uint8_t encoding = detect_ui_text_encoding(text);
    if (encoding == 0u) {
        return;
    }
    std::lock_guard<std::mutex> lock(g_rt.ui_dict_mutex);
    if (g_rt.ui_dict_template_ready.load(std::memory_order_acquire)) {
        return;
    }
    g_rt.ui_dict_vtable = reinterpret_cast<const void*>(static_cast<uintptr_t>(vtable));
    g_rt.ui_dict_encoding = encoding;
    initialize_ui_dict_objects_locked();
    g_rt.ui_dict_template_ready.store(true, std::memory_order_release);
    g_rt.ui_dict_objects_ready.store(true, std::memory_order_release);
    log_line(VISE_LOG_INFO,
             "[ui] dict template vtable=" + hex64(vtable) + " encoding=" +
                 (encoding == 2u ? "UTF-16LE" : "UTF-8") + " labels=" +
                 std::to_string(g_rt.ui_dict_objects.size()));
}

void* dict_lookup_detour(uint32_t dictionary, uint32_t hash)
{
    static std::atomic<uint32_t> passthrough_logs{0};
    static std::atomic<uint32_t> served_logs{0};
    static std::atomic<uint32_t> waiting_logs{0};
    const auto it = g_rt.ui_dict_index.find(hash);
    if (it != g_rt.ui_dict_index.end()) {
        if (g_rt.ui_dict_objects_ready.load(std::memory_order_acquire)) {
            if (served_logs.fetch_add(1u) < 16u) {
                const auto label = g_rt.ui_labels.find(hash);
                log_line(VISE_LOG_INFO, "[ui] dict served hash=" + hex32(hash) +
                                            " dictionary=" + hex32(dictionary) + " text=\"" +
                                            (label != g_rt.ui_labels.end() ? label->second : "") +
                                            "\"");
            }
            return &g_rt.ui_dict_objects[it->second];
        }
        if (waiting_logs.fetch_add(1u) < 4u) {
            log_line(VISE_LOG_INFO, "[ui] dict custom lookup before template hash=" +
                                        hex32(hash));
        }
    } else if (passthrough_logs.fetch_add(1u) < 8u) {
        log_line(VISE_LOG_INFO, "[ui] dict passthrough hash=" + hex32(hash) +
                                    " dictionary=" + hex32(dictionary));
    }
    void* answer = g_orig_dict_lookup != nullptr ? g_orig_dict_lookup(dictionary, hash) : nullptr;
    if (answer != nullptr && !g_rt.ui_dict_template_ready.load(std::memory_order_acquire)) {
        capture_ui_dict_template(reinterpret_cast<uint64_t>(answer));
    }
    return answer;
}

bool install_dict_lookup_slot_hook(std::string& note)
{
    if (g_rt.image_base < 0x10000u) {
        note = "image base unavailable";
        return false;
    }
    const uint64_t target = g_rt.image_base + kRvaDictLookup;
    const auto* code = reinterpret_cast<const uint8_t*>(static_cast<uintptr_t>(target));
    if (code[0] == 0xFFu && code[1] == 0x25u) {
        int32_t disp = 0;
        std::memcpy(&disp, code + 2u, sizeof(disp));
        const uint64_t slot = target + 6u + static_cast<int64_t>(disp);
        uint64_t previous = 0;
        if (!read_u64(slot, previous) || previous < 0x10000u ||
            previous == reinterpret_cast<uint64_t>(&dict_lookup_detour)) {
            note = "LMB entry slot target invalid";
            return false;
        }
        DWORD old_protect = 0;
        if (VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                           PAGE_EXECUTE_READWRITE, &old_protect) == 0) {
            note = "LMB entry slot is not writable";
            return false;
        }
        const uint64_t replacement = reinterpret_cast<uint64_t>(&dict_lookup_detour);
        const bool wrote = write_u64(slot, replacement);
        FlushInstructionCache(GetCurrentProcess(),
                              reinterpret_cast<const void*>(static_cast<uintptr_t>(slot)),
                              sizeof(replacement));
        DWORD ignored = 0;
        VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                       old_protect, &ignored);
        if (!wrote) {
            note = "LMB entry slot write failed";
            return false;
        }
        g_orig_dict_lookup = reinterpret_cast<DictLookupFn*>(static_cast<uintptr_t>(previous));
        g_rt.dict_lookup_slot_hook = true;
        note = "LMB entry slot -> " + hex64(previous);
        return true;
    }
    return false;
}

bool VISE_CALL ui_text_entry_get(void* self, int, void* record) noexcept
{
    const auto* entry = static_cast<const UiTextEntry*>(self);
    if (entry == nullptr || record == nullptr || entry->text == nullptr) {
        return false;
    }
    std::memcpy(static_cast<uint8_t*>(record) + 0x18u, &entry->text, sizeof(entry->text));
    return true;
}

bool VISE_CALL ui_text_entry_other(void*, int, void*) noexcept
{
    return false;
}

const void* const g_ui_text_vtable[6] = {
    reinterpret_cast<const void*>(&ui_text_entry_other),
    reinterpret_cast<const void*>(&ui_text_entry_get),
    reinterpret_cast<const void*>(&ui_text_entry_other),
    reinterpret_cast<const void*>(&ui_text_entry_other),
    reinterpret_cast<const void*>(&ui_text_entry_other),
    reinterpret_cast<const void*>(&ui_text_entry_other),
};

void* text_find_detour(void* table, uint32_t hash, uint8_t exact, void* table_found)
{
    static std::atomic<uint32_t> served_logs{0};
    const auto it = g_rt.ui_entries.find(hash);
    if (it != g_rt.ui_entries.end()) {
        if (table != nullptr) {
            write_u64(reinterpret_cast<uint64_t>(table), kTextAnyTable);
        }
        if (table_found != nullptr) {
            write_u64(reinterpret_cast<uint64_t>(table_found), kTextAnyTable);
        }
        if (served_logs.fetch_add(1u) < 16u) {
            log_line(VISE_LOG_INFO, "[ui] served hash=" + hex32(hash) + " exact=" +
                                        std::to_string(exact) + " text=\"" +
                                        (it->second.text != nullptr ? it->second.text : "") + "\"");
        }
        return &it->second;
    }
    return g_orig_text_find != nullptr ? g_orig_text_find(table, hash, exact, table_found)
                                       : nullptr;
}

bool install_text_find_slot_hook(std::string& note)
{
    if (g_rt.image_base < 0x10000u) {
        note = "image base unavailable";
        return false;
    }
    const uint64_t target = g_rt.image_base + kRvaTextFind;
    const auto* code = reinterpret_cast<const uint8_t*>(static_cast<uintptr_t>(target));
    // LMB's static-TLS commit can replace the entry with:
    //   FF 25 00 00 00 00 <u64 target>   (jmp qword ptr [rip+0])
    // The qword is part of the same stub, so redirect the slot to our detour.
    if (code[0] == 0xFFu && code[1] == 0x25u && code[2] == 0u && code[3] == 0u &&
        code[4] == 0u && code[5] == 0u) {
        uint64_t previous = 0;
        if (!read_u64(target + 6u, previous) || previous < 0x10000u ||
            previous == reinterpret_cast<uint64_t>(&text_find_detour)) {
            note = "LMB entry slot target invalid";
            return false;
        }
        DWORD old_protect = 0;
        const uint64_t slot = target + 6u;
        if (VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                           PAGE_EXECUTE_READWRITE, &old_protect) == 0) {
            note = "LMB entry slot is not writable";
            return false;
        }
        const uint64_t replacement = reinterpret_cast<uint64_t>(&text_find_detour);
        const bool wrote = write_u64(slot, replacement);
        FlushInstructionCache(GetCurrentProcess(),
                              reinterpret_cast<const void*>(static_cast<uintptr_t>(slot)),
                              sizeof(replacement));
        DWORD ignored = 0;
        VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                       old_protect, &ignored);
        if (!wrote) {
            note = "LMB entry slot write failed";
            return false;
        }
        g_orig_text_find = reinterpret_cast<TextFindFn*>(static_cast<uintptr_t>(previous));
        g_rt.text_find_slot_hook = true;
        note = "LMB entry slot -> " + hex64(previous);
        return true;
    }
    return false;
}

uint32_t track_text_id_detour(uint64_t program)
{
    static std::atomic<uint32_t> served_logs{0};
    if (program >= 0x10000u) {
        uint64_t track = 0;
        uint32_t slot = 0;
        if (read_u64(program + kProgramCurrentTrack, track) && track >= 0x10000u &&
            read_u32(track + 8u, slot)) {
            const auto it = g_rt.by_slot.find(slot);
            if (it != g_rt.by_slot.end()) {
                g_radio_getter_song = it->second;
                if (served_logs.fetch_add(1u) < 8u) {
                    log_line(VISE_LOG_INFO, "[ui] track text served slot=" + hex32(slot) +
                                                " leaf=" + it->second->leaf + " id=" +
                                                std::to_string(it->second->text_id));
                }
                return it->second->text_id;
            }
        }
    }
    return g_orig_track_text_id != nullptr ? g_orig_track_text_id(program) : 0u;
}

bool install_track_text_slot_hook(std::string& note)
{
    if (g_rt.image_base < 0x10000u) {
        note = "image base unavailable";
        return false;
    }
    const uint64_t target = g_rt.image_base + kRvaTrackTextId;
    const auto* code = reinterpret_cast<const uint8_t*>(static_cast<uintptr_t>(target));
    if (code[0] == 0xFFu && code[1] == 0x25u) {
        int32_t disp = 0;
        std::memcpy(&disp, code + 2u, sizeof(disp));
        const uint64_t slot = target + 6u + static_cast<int64_t>(disp);
        uint64_t previous = 0;
        if (!read_u64(slot, previous) || previous < 0x10000u ||
            previous == reinterpret_cast<uint64_t>(&track_text_id_detour)) {
            note = "LMB entry slot target invalid";
            return false;
        }
        DWORD old_protect = 0;
        if (VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                           PAGE_EXECUTE_READWRITE, &old_protect) == 0) {
            note = "LMB entry slot is not writable";
            return false;
        }
        const uint64_t replacement = reinterpret_cast<uint64_t>(&track_text_id_detour);
        const bool wrote = write_u64(slot, replacement);
        FlushInstructionCache(GetCurrentProcess(),
                              reinterpret_cast<const void*>(static_cast<uintptr_t>(slot)),
                              sizeof(replacement));
        DWORD ignored = 0;
        VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                       old_protect, &ignored);
        if (!wrote) {
            note = "LMB entry slot write failed";
            return false;
        }
        g_orig_track_text_id = reinterpret_cast<TrackTextIdFn*>(static_cast<uintptr_t>(previous));
        g_rt.track_text_slot_hook = true;
        note = "LMB entry slot -> " + hex64(previous);
        return true;
    }
    return false;
}

uint32_t radio_text_getter_common(const uint64_t* entity, bool artist)
{
    RadioTextGetterFn* original = artist ? g_orig_artist_text_getter : g_orig_song_text_getter;
    if (original == nullptr) {
        return 0u;
    }
    const Song* outer_song = g_radio_getter_song;
    g_radio_getter_song = nullptr;
    const uint32_t stock = original(entity);
    const Song* song = g_radio_getter_song;
    g_radio_getter_song = outer_song;
    if (song != nullptr) {
        const uint32_t label = artist ? song->artist_label : song->title_label;
        if (label != 0u) {
            static std::atomic<uint32_t> getter_logs{0};
            if (getter_logs.fetch_add(1u) < 16u) {
                log_line(VISE_LOG_INFO,
                         std::string("[ui] getter ") + (artist ? "artist" : "song") +
                             " slot=" + hex32(song->slot_key) + " leaf=" + song->leaf +
                             " label=" + hex32(label) + " stock=" + hex32(stock));
            }
            return label;
        }
    }
    return stock;
}

uint32_t radio_song_text_detour(const uint64_t* entity)
{
    return radio_text_getter_common(entity, false);
}

uint32_t radio_artist_text_detour(const uint64_t* entity)
{
    return radio_text_getter_common(entity, true);
}

bool install_radio_getter_slot_hook(uint64_t rva, RadioTextGetterFn* detour,
                                    RadioTextGetterFn** original, bool& slot_used,
                                    std::string& note)
{
    if (g_rt.image_base < 0x10000u) {
        note = "image base unavailable";
        return false;
    }
    const uint64_t target = g_rt.image_base + rva;
    const auto* code = reinterpret_cast<const uint8_t*>(static_cast<uintptr_t>(target));
    if (code[0] == 0xFFu && code[1] == 0x25u) {
        int32_t disp = 0;
        std::memcpy(&disp, code + 2u, sizeof(disp));
        const uint64_t slot = target + 6u + static_cast<int64_t>(disp);
        uint64_t previous = 0;
        if (!read_u64(slot, previous) || previous < 0x10000u ||
            previous == reinterpret_cast<uint64_t>(detour)) {
            note = "LMB entry slot target invalid";
            return false;
        }
        DWORD old_protect = 0;
        if (VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                           PAGE_EXECUTE_READWRITE, &old_protect) == 0) {
            note = "LMB entry slot is not writable";
            return false;
        }
        const uint64_t replacement = reinterpret_cast<uint64_t>(detour);
        const bool wrote = write_u64(slot, replacement);
        FlushInstructionCache(GetCurrentProcess(),
                              reinterpret_cast<const void*>(static_cast<uintptr_t>(slot)),
                              sizeof(replacement));
        DWORD ignored = 0;
        VirtualProtect(reinterpret_cast<void*>(static_cast<uintptr_t>(slot)), sizeof(previous),
                       old_protect, &ignored);
        if (!wrote) {
            note = "LMB entry slot write failed";
            return false;
        }
        *original = reinterpret_cast<RadioTextGetterFn*>(static_cast<uintptr_t>(previous));
        slot_used = true;
        note = "LMB entry slot -> " + hex64(previous);
        return true;
    }
    return false;
}

using GetGameUiApiFn = int(VISE_CALL*)(void*, uint32_t);

GetGameUiApiFn resolve_game_ui_api() noexcept
{
    static GetGameUiApiFn cached = nullptr;
    static std::atomic<bool> searched{false};
    if (searched.load(std::memory_order_acquire)) {
        return cached;
    }
    HMODULE core = GetModuleHandleW(L"vise_core.dll");
    if (core != nullptr) {
        cached = reinterpret_cast<GetGameUiApiFn>(
            reinterpret_cast<void*>(GetProcAddress(core, "vise_core_get_gameui_api")));
        searched.store(true, std::memory_order_release);
    }
    return cached;
}

void try_register_labels()
{
    if (g_rt.text_find_hook_installed) {
        g_rt.labels_registered = true;
        return;
    }
    if (g_rt.labels_registered) {
        return;
    }
    if (g_rt.songs.empty()) {
        g_rt.labels_registered = true;
        return;
    }
    ++g_rt.label_attempts;
    const GetGameUiApiFn get_api = resolve_game_ui_api();
    if (get_api == nullptr) {
        if (g_rt.label_attempts == 1u || g_rt.label_attempts % 600u == 0u) {
            log_line(VISE_LOG_WARN,
                     "[labels] vise_core_get_gameui_api not available yet; will retry");
        }
        return;
    }
    vise_gameui_api_v1 api{};
    if (get_api(&api, sizeof(api)) == 0 ||
        api.size < offsetof(vise_gameui_api_v1, text_set) + sizeof(api.text_set) ||
        api.ctx == nullptr || api.text_set == nullptr) {
        if (g_rt.label_attempts == 1u || g_rt.label_attempts % 600u == 0u) {
            log_line(VISE_LOG_INFO, "[labels] waiting for VISE GameUI text bridge");
        }
        return;
    }
    uint32_t ok = 0, failed = 0;
    std::string first_error;
    for (const Song& song : g_rt.songs) {
        const std::string marked_title = display_title_for(song);
        const vise_status_t st_title = api.text_set(api.ctx, song.title_label, marked_title.c_str());
        if (st_title == VISE_OK) {
            ++ok;
        } else {
            ++failed;
            if (first_error.empty()) {
                first_error = "title " + hex32(song.title_label) + " status " +
                              std::to_string(static_cast<int>(st_title));
            }
        }
        const vise_status_t st_artist = api.text_set(api.ctx, song.artist_label, song.artist.c_str());
        if (st_artist == VISE_OK) {
            ++ok;
        } else {
            ++failed;
            if (first_error.empty()) {
                first_error = "artist " + hex32(song.artist_label) + " status " +
                              std::to_string(static_cast<int>(st_artist));
            }
        }
    }
    g_rt.labels_registered = true;
    log_line(failed == 0u ? VISE_LOG_INFO : VISE_LOG_WARN,
             "[labels] registered " + std::to_string(ok) + " labels for " +
                 std::to_string(g_rt.songs.size()) + " songs" +
                 (failed != 0u ? "; failed=" + std::to_string(failed) + " (" + first_error + ")" : ""));
}

void VISE_CALL on_tick(void*, double dt_seconds)
{
    try {
        static std::atomic<bool> checked_initial{false};
        if (!checked_initial.exchange(true, std::memory_order_acq_rel)) {
            if (g_rt.early_hooks_installed) {
                log_patch_status(g_early_size_patch, "config-size");
                log_patch_status(g_early_read_patch, "config-read");
            }
            if (g_rt.image_base >= 0x10000u) {
                uint8_t block_head = 0;
                uint8_t text_head = 0;
                std::memcpy(&block_head,
                            reinterpret_cast<const void*>(g_rt.image_base + kRvaBlockSchedule), 1);
                std::memcpy(&text_head,
                            reinterpret_cast<const void*>(g_rt.image_base + kRvaTextFind), 1);
                uint8_t dict_head = 0;
                std::memcpy(&dict_head,
                            reinterpret_cast<const void*>(g_rt.image_base + kRvaDictLookup), 1);
                bool text_ok = text_head == 0xE9;
                if (g_rt.text_find_slot_hook) {
                    uint64_t slot_target = 0;
                    text_ok = read_u64(g_rt.image_base + kRvaTextFind + 6u, slot_target) &&
                              slot_target == reinterpret_cast<uint64_t>(&text_find_detour);
                }
                bool dict_ok = false;
                if (g_rt.dict_lookup_slot_hook) {
                    uint64_t slot_target = 0;
                    const auto* code = reinterpret_cast<const uint8_t*>(
                        static_cast<uintptr_t>(g_rt.image_base + kRvaDictLookup));
                    int32_t disp = 0;
                    std::memcpy(&disp, code + 2u, sizeof(disp));
                    dict_ok = read_u64(g_rt.image_base + kRvaDictLookup + 6u +
                                           static_cast<int64_t>(disp),
                                       slot_target) &&
                              slot_target == reinterpret_cast<uint64_t>(&dict_lookup_detour);
                } else {
                    dict_ok = dict_head == 0xE9;
                }
                uint8_t track_head = 0;
                std::memcpy(&track_head,
                            reinterpret_cast<const void*>(g_rt.image_base + kRvaTrackTextId), 1);
                bool track_ok = track_head == 0xE9;
                if (g_rt.track_text_slot_hook) {
                    uint64_t slot_target = 0;
                    const auto* code = reinterpret_cast<const uint8_t*>(
                        static_cast<uintptr_t>(g_rt.image_base + kRvaTrackTextId));
                    int32_t disp = 0;
                    std::memcpy(&disp, code + 2u, sizeof(disp));
                    track_ok = read_u64(g_rt.image_base + kRvaTrackTextId + 6u +
                                            static_cast<int64_t>(disp),
                                        slot_target) &&
                               slot_target == reinterpret_cast<uint64_t>(&track_text_id_detour);
                }
                auto entry_ok = [](uint64_t rva, bool slot_hook, const void* detour) -> bool {
                    if (slot_hook) {
                        uint64_t slot_target = 0;
                        const auto* code = reinterpret_cast<const uint8_t*>(
                            static_cast<uintptr_t>(g_rt.image_base + rva));
                        int32_t disp = 0;
                        std::memcpy(&disp, code + 2u, sizeof(disp));
                        return read_u64(g_rt.image_base + rva + 6u + static_cast<int64_t>(disp),
                                        slot_target) &&
                               slot_target == reinterpret_cast<uint64_t>(detour);
                    }
                    uint8_t head = 0;
                    std::memcpy(&head,
                                reinterpret_cast<const void*>(g_rt.image_base + rva), 1);
                    return head == 0xE9;
                };
                const bool song_text_ok = entry_ok(kRvaSongText, g_rt.song_text_slot_hook,
                                                   reinterpret_cast<const void*>(&radio_song_text_detour));
                const bool artist_text_ok = entry_ok(kRvaArtistText, g_rt.artist_text_slot_hook,
                                                     reinterpret_cast<const void*>(&radio_artist_text_detour));
                log_line((block_head == 0xE9 && text_ok && dict_ok && track_ok && song_text_ok &&
                          artist_text_ok)
                             ? VISE_LOG_INFO
                             : VISE_LOG_WARN,
                         std::string("[verify] runtime hooks block_head=") + hex32(block_head) +
                             " text_head=" + hex32(text_head) +
                             " text_store=" + (text_ok ? "ok" : "changed") +
                             " dict_head=" + hex32(dict_head) +
                             " dict_lookup=" + (dict_ok ? "ok" : "changed") +
                             " track_head=" + hex32(track_head) +
                             " track_text=" + (track_ok ? "ok" : "changed") +
                             " getters=" + ((song_text_ok && artist_text_ok) ? "ok" : "changed"));
            }
        }
        if (g_rt.early_hooks_installed && !g_patch_drift_reported.load(std::memory_order_acquire)) {
            if (!early_patch_intact(g_early_size_patch) || !early_patch_intact(g_early_read_patch)) {
                g_patch_drift_reported.store(true, std::memory_order_release);
                log_line(VISE_LOG_WARN, "[verify] early config hook bytes changed at runtime");
                log_patch_status(g_early_size_patch, "config-size");
                log_patch_status(g_early_read_patch, "config-read");
            }
        }
        if (g_rt.audio_diagnostics && g_rt.image_base >= 0x10000u) {
            static std::atomic<uint32_t> diagnostic_ticks{0};
            if (diagnostic_ticks.fetch_add(1u) % 600u == 0u) {
                uint32_t cap = 0, head = 0, tail = 0;
                read_u32(g_rt.image_base + 0x09AB8170ull, cap);
                read_u32(g_rt.image_base + 0x09AB8174ull, head);
                read_u32(g_rt.image_base + 0x09AB8178ull, tail);
                log_line(VISE_LOG_INFO,
                         "[diag] sound voice queue cap=" + std::to_string(cap) +
                             " head=" + std::to_string(head) +
                             " tail=" + std::to_string(tail));
            }
        }
        cleanup_finished_custom_banks(dt_seconds);
        try_register_labels();
    } catch (...) {
    }
}

// ---------------------------------------------------------------------------
// VISE hook registration helpers
// ---------------------------------------------------------------------------

template <typename Fn>
bool register_vise_hook(const vise::Host& api, uint64_t rva, Fn* detour, Fn** original,
                        const uint8_t* expected, std::size_t expected_len, const char* what)
{
    vise_handle_t handle{};
    const auto status = api.register_hook<Fn>(
        rva, detour, original, &handle,
        std::span<const uint8_t>(expected, expected_len));
    if (status != VISE_OK) {
        log_line(VISE_LOG_WARN, std::string("[hooks] ") + what + " failed: " + vise_status_name(status));
        g_hook_errors.fetch_add(1u);
        return false;
    }
    g_rt.hook_handles.push_back(handle);
    return true;
}

} // namespace

// ---------------------------------------------------------------------------
// VISE exports
// ---------------------------------------------------------------------------

VISE_PLUGIN_START_EARLY(const vise_target_image_info_v1* image)
{
    try {
        if (g_rt.resources_loaded) {
            return;
        }
        const std::filesystem::path plugin_dir = current_module_dir();
        const uint64_t image_base = image != nullptr ? image->base_address : 0u;
        log_line(VISE_LOG_INFO, "[early] start version=" EXTENDED_RADIOS_VERSION +
                                    std::string(" plugin_dir=") + path_utf8(plugin_dir) +
                                    " image_base=" + hex64(image_base) +
                                    " build=" +
                                    (image != nullptr && image->build.data != nullptr
                                         ? std::string(image->build.data, image->build.len)
                                         : std::string("?")));
        std::string error;
        if (!load_bundle(plugin_dir, image_base, error)) {
            g_rt.load_error = error;
            log_line(VISE_LOG_ERROR, "[early] load failed: " + error);
            return;
        }
        if (image_base == 0u) {
            g_rt.early_note = "early image base missing";
            log_line(VISE_LOG_WARN, "[early] " + g_rt.early_note);
            return;
        }
        g_early_size_patch.name = "config-size";
        g_early_read_patch.name = "config-read";
        std::string error_size;
        if (!install_early_patch(g_early_size_patch, image_base + kRvaConfigSize,
                                 reinterpret_cast<void*>(&config_size_detour),
                                 reinterpret_cast<void**>(&g_orig_config_size),
                                 kExpectedConfigSize, sizeof(kExpectedConfigSize), 6u,
                                 error_size)) {
            g_rt.early_note = "config size hook failed: " + error_size;
            log_line(VISE_LOG_ERROR, "[early] " + g_rt.early_note);
            return;
        }
        log_line(VISE_LOG_INFO, "[early] installed config-size hook target=" +
                                    hex64(image_base + kRvaConfigSize));
        std::string error_read;
        if (!install_early_patch(g_early_read_patch, image_base + kRvaConfigRead,
                                 reinterpret_cast<void*>(&config_read_detour),
                                 reinterpret_cast<void**>(&g_orig_config_read),
                                 kExpectedConfigRead, sizeof(kExpectedConfigRead), 16u,
                                 error_read)) {
            revert_early_patch(g_early_size_patch);
            g_orig_config_size = nullptr;
            g_rt.early_note = "config read hook failed: " + error_read;
            log_line(VISE_LOG_ERROR, "[early] " + g_rt.early_note);
            return;
        }
        log_line(VISE_LOG_INFO, "[early] installed config-read hook target=" +
                                    hex64(image_base + kRvaConfigRead));
        g_rt.early_hooks_installed = true;
        g_rt.early_note = "installed early config overlay";
        log_patch_status(g_early_size_patch, "config-size");
        log_patch_status(g_early_read_patch, "config-read");
    } catch (...) {
        g_rt.early_note = "early start threw an exception";
        log_line(VISE_LOG_ERROR, "[early] " + g_rt.early_note);
    }
}

VISE_PLUGIN_ENTRY(const vise_host_api_v1* host, vise_plugin_info_v1* info)
{
    try {
        vise::Host api(host);
        if (const auto status = api.check(); status != VISE_OK) {
            return status;
        }
        if (const auto status = vise::fill_info(info, "extended-radios",
                                                EXTENDED_RADIOS_VERSION, "extended-radios");
            status != VISE_OK) {
            return status;
        }
        if (g_rt.host != nullptr) {
            return VISE_ERR_ALREADY_REGISTERED;
        }
        g_rt.host = host;

        if (!g_rt.resources_loaded) {
            const std::filesystem::path plugin_dir = current_module_dir();
            std::string error;
            if (!load_bundle(plugin_dir, g_rt.image_base, error)) {
                log_line(VISE_LOG_ERROR, "[extended-radios] " + error);
                return VISE_OK; // stay loaded; nothing was hooked
            }
        }
        vise_target_image_info_v1 image{};
        image.size = sizeof(image);
        if (api.target_image(&image) == VISE_OK && image.base_address != 0u) {
            g_rt.image_base = image.base_address;
        }
        if (g_rt.image_base == 0u) {
            log_line(VISE_LOG_ERROR, "[extended-radios] game image base is unknown; standby");
            return VISE_OK;
        }

        if (!api.has_hooks()) {
            log_line(VISE_LOG_ERROR, "[extended-radios] host does not offer the hooks capability");
            return VISE_OK;
        }
        if (api.has_natives()) {
            uint64_t pause_hash = 0u;
            if (api.resolve_native_name("MISC::_GET_PAUSE_STATE_FLAGS", &pause_hash) == VISE_OK &&
                pause_hash != 0u) {
                g_rt.pause_state_native = pause_hash;
            }
        }
        if (g_rt.pause_state_native == 0u) {
            log_line(VISE_LOG_WARN,
                     "[bank] MISC::_GET_PAUSE_STATE_FLAGS unavailable; custom stream bank cleanup disabled");
        } else {
            log_line(VISE_LOG_INFO, "[bank] pause-state native ready; cleanup timer excludes paused playback");
        }

        log_line(VISE_LOG_INFO, "[init] version=" EXTENDED_RADIOS_VERSION +
                                    std::string(" plugin_dir=") + path_utf8(current_module_dir()) +
                                    " image_base=" + hex64(g_rt.image_base) +
                                    " stations=" + std::to_string(g_rt.stations.size()) +
                                    " songs=" + std::to_string(g_rt.songs.size()) +
                                    " early=" + (g_rt.early_hooks_installed ? "yes" : "no") +
                                    " ini_prefix=\"" + g_rt.custom_song_prefix + "\"");
        if (g_rt.early_hooks_installed &&
            (!early_patch_intact(g_early_size_patch) || !early_patch_intact(g_early_read_patch))) {
            log_line(VISE_LOG_WARN,
                     "[early] config hook bytes were rewritten before init; re-registering via VISE");
            log_patch_status(g_early_size_patch, "config-size");
            log_patch_status(g_early_read_patch, "config-read");
            if (early_patch_intact(g_early_size_patch)) {
                revert_early_patch(g_early_size_patch);
            }
            if (early_patch_intact(g_early_read_patch)) {
                revert_early_patch(g_early_read_patch);
            }
            g_early_size_patch.target = nullptr;
            g_early_size_patch.relay = nullptr;
            g_early_size_patch.patch_len = 0u;
            g_early_read_patch.target = nullptr;
            g_early_read_patch.relay = nullptr;
            g_early_read_patch.patch_len = 0u;
            g_orig_config_size = nullptr;
            g_orig_config_read = nullptr;
            g_rt.early_hooks_installed = false;
            g_rt.early_note = "early hooks were rewritten before init; using VISE hooks";
        }
        if (!g_rt.early_hooks_installed) {
            if (!g_rt.early_note.empty()) {
                log_line(VISE_LOG_WARN, "[early] " + g_rt.early_note);
            }
            const bool config_size_ok = register_vise_hook(
                api, kRvaConfigSize, &config_size_detour, &g_orig_config_size,
                kExpectedConfigSize, sizeof(kExpectedConfigSize), "config size");
            const bool config_read_ok = register_vise_hook(
                api, kRvaConfigRead, &config_read_detour, &g_orig_config_read,
                kExpectedConfigRead, sizeof(kExpectedConfigRead), "config read");
            log_line((config_size_ok && config_read_ok) ? VISE_LOG_INFO : VISE_LOG_ERROR,
                     std::string("[hooks] config fallback size=") +
                         (config_size_ok ? "on" : "off") +
                         " read=" + (config_read_ok ? "on" : "off"));
        } else {
            log_line(VISE_LOG_INFO, "[early] " + g_rt.early_note);
            log_patch_status(g_early_size_patch, "config-size");
            log_patch_status(g_early_read_patch, "config-read");
        }

        prepare_ui_labels();
        std::string text_slot_note;
        bool text_ok = install_text_find_slot_hook(text_slot_note);
        if (text_ok) {
            log_line(VISE_LOG_INFO,
                     "[ui] text store hook=on (" + text_slot_note + ", serving " +
                         std::to_string(g_rt.ui_entries.size()) + " labels directly)");
        } else {
            if (!text_slot_note.empty()) {
                log_line(VISE_LOG_INFO, "[ui] text store entry-slot hook skipped: " + text_slot_note);
            }
            text_ok = register_vise_hook(
                api, kRvaTextFind, &text_find_detour, &g_orig_text_find,
                kExpectedTextFind, sizeof(kExpectedTextFind), "text store find");
            log_line(text_ok ? VISE_LOG_INFO : VISE_LOG_WARN,
                     std::string("[ui] text store hook=") + (text_ok ? "on (VISE entry hook)" : "off") +
                         (text_ok ? " (serving " + std::to_string(g_rt.ui_entries.size()) +
                                        " labels directly)" : ""));
        }
        g_rt.text_find_hook_installed = text_ok;
        if (text_ok) {
            g_rt.labels_registered = true;
        }

        std::string dict_slot_note;
        bool dict_ok = install_dict_lookup_slot_hook(dict_slot_note);
        if (dict_ok) {
            log_line(VISE_LOG_INFO,
                     "[ui] dict lookup hook=on (" + dict_slot_note + ", " +
                         std::to_string(g_rt.ui_dict_objects.size()) +
                         " labels; template captured on first stock lookup)");
        } else {
            if (!dict_slot_note.empty()) {
                log_line(VISE_LOG_INFO, "[ui] dict entry-slot hook skipped: " + dict_slot_note);
            }
            dict_ok = register_vise_hook(
                api, kRvaDictLookup, &dict_lookup_detour, &g_orig_dict_lookup,
                kExpectedDictLookup, sizeof(kExpectedDictLookup), "radio text dictionary");
            log_line(dict_ok ? VISE_LOG_INFO : VISE_LOG_WARN,
                     std::string("[ui] dict lookup hook=") +
                         (dict_ok ? "on (VISE entry hook)" : "off"));
        }
        g_rt.dict_lookup_hook_installed = dict_ok;

        std::string track_slot_note;
        bool track_ok = install_track_text_slot_hook(track_slot_note);
        if (track_ok) {
            log_line(VISE_LOG_INFO, "[ui] track text hook=on (" + track_slot_note + ")");
        } else {
            if (!track_slot_note.empty()) {
                log_line(VISE_LOG_INFO, "[ui] track text entry-slot hook skipped: " + track_slot_note);
            }
            track_ok = register_vise_hook(
                api, kRvaTrackTextId, &track_text_id_detour, &g_orig_track_text_id,
                kExpectedTrackTextId, sizeof(kExpectedTrackTextId), "radio track text id");
            log_line(track_ok ? VISE_LOG_INFO : VISE_LOG_WARN,
                     std::string("[ui] track text hook=") +
                         (track_ok ? "on (VISE entry hook)" : "off"));
        }
        g_rt.track_text_hook_installed = track_ok;

        std::string song_slot_note;
        bool song_ok = install_radio_getter_slot_hook(
            kRvaSongText, &radio_song_text_detour, &g_orig_song_text_getter,
            g_rt.song_text_slot_hook, song_slot_note);
        if (!song_ok) {
            if (!song_slot_note.empty()) {
                log_line(VISE_LOG_INFO, "[ui] song text getter slot hook skipped: " + song_slot_note);
            }
            song_ok = register_vise_hook(
                api, kRvaSongText, &radio_song_text_detour, &g_orig_song_text_getter,
                kExpectedRadioGetter, sizeof(kExpectedRadioGetter), "radio song text getter");
        }
        std::string artist_slot_note;
        bool artist_ok = install_radio_getter_slot_hook(
            kRvaArtistText, &radio_artist_text_detour, &g_orig_artist_text_getter,
            g_rt.artist_text_slot_hook, artist_slot_note);
        if (!artist_ok) {
            if (!artist_slot_note.empty()) {
                log_line(VISE_LOG_INFO, "[ui] artist text getter slot hook skipped: " + artist_slot_note);
            }
            artist_ok = register_vise_hook(
                api, kRvaArtistText, &radio_artist_text_detour, &g_orig_artist_text_getter,
                kExpectedRadioGetter, sizeof(kExpectedRadioGetter), "radio artist text getter");
        }
        log_line((song_ok && artist_ok) ? VISE_LOG_INFO : VISE_LOG_WARN,
                 std::string("[ui] radio getter hooks song=") + (song_ok ? "on" : "off") +
                     " artist=" + (artist_ok ? "on" : "off"));

        const bool name_ok = register_vise_hook(
            api, kRvaNameById, &name_by_id_detour, &g_orig_name_by_id,
            kExpectedNameById, sizeof(kExpectedNameById), "stream name lookup");
        const bool awc_ok = register_vise_hook(
            api, kRvaDeviceOpen, &device_open_detour, &g_orig_device_open,
            kExpectedDeviceOpen, sizeof(kExpectedDeviceOpen), "AWC device open");
        const bool marker_ok = register_vise_hook(
            api, kRvaMarkerParse, &marker_parse_detour, &g_orig_marker_parse,
            kExpectedMarkerParse, sizeof(kExpectedMarkerParse), "marker parser");
        const bool bank_ok = register_vise_hook(
            api, kRvaStreamControlSetup, &stream_control_setup_detour,
            &g_orig_stream_control_setup, kExpectedStreamControlSetup,
            sizeof(kExpectedStreamControlSetup), "stream control setup");
        bool block_ok = false, build_ok = false, state_ok = false, block_create_ok = false;
        if (g_rt.audio_diagnostics) {
            block_ok = register_vise_hook(
                api, kRvaBlockSchedule, &block_schedule_detour, &g_orig_block_schedule,
                kExpectedBlockSchedule, sizeof(kExpectedBlockSchedule), "stream block schedule");
            build_ok = register_vise_hook(
                api, kRvaStreamBuild, &stream_build_detour, &g_orig_stream_build,
                kExpectedStreamBuild, sizeof(kExpectedStreamBuild), "stream build");
            state_ok = register_vise_hook(
                api, kRvaSoundState, &sound_state_detour, &g_orig_sound_state,
                kExpectedSoundState, sizeof(kExpectedSoundState), "sound state");
            block_create_ok = register_vise_hook(
                api, kRvaBlockSoundCreate, &block_sound_create_detour, &g_orig_block_sound_create,
                kExpectedBlockSoundCreate, sizeof(kExpectedBlockSoundCreate), "block sound create");
        }

        if (api.register_tick(&on_tick, nullptr, &g_rt.tick_handle) != VISE_OK) {
            log_line(VISE_LOG_WARN, "[extended-radios] could not register label tick");
            g_rt.tick_handle = {};
        }

        log_target_bytes("text-store", kRvaTextFind);
        log_target_bytes("dict-lookup", kRvaDictLookup);
        log_target_bytes("track-text", kRvaTrackTextId);
        log_target_bytes("song-text", kRvaSongText);
        log_target_bytes("artist-text", kRvaArtistText);
        log_target_bytes("name-by-id", kRvaNameById);
        log_target_bytes("device-open", kRvaDeviceOpen);
        log_target_bytes("marker-parse", kRvaMarkerParse);
        if (g_rt.audio_diagnostics) {
            log_target_bytes("block-schedule", kRvaBlockSchedule);
            log_target_bytes("block-create", kRvaBlockSoundCreate);
            log_target_bytes("stream-build", kRvaStreamBuild);
            log_target_bytes("sound-state", kRvaSoundState);
        }
        log_line(VISE_LOG_INFO,
                 "[extended-radios] " + std::string(EXTENDED_RADIOS_VERSION) +
                     " ready: " + std::to_string(g_rt.stations.size()) + " stations, " +
                     std::to_string(g_rt.songs.size()) + " songs; config=" +
                     (g_rt.early_hooks_installed ? "early" : "late") +
                     " text=" + (text_ok ? "on" : "off") +
                     " dict=" + (dict_ok ? "on" : "off") +
                     " tracktext=" + (track_ok ? "on" : "off") +
                     " getters=" + ((song_ok && artist_ok) ? "on" : "off") +
                     " name=" + (name_ok ? "on" : "off") + " awc=" + (awc_ok ? "on" : "off") +
                     " marker=" + (marker_ok ? "on" : "off") +
                     " bank=" + (bank_ok ? "on" : "off") +
                     " diagnostics=" + (g_rt.audio_diagnostics ? "on" : "off") +
                     ((g_rt.audio_diagnostics && (!block_ok || !build_ok || !state_ok || !block_create_ok))
                          ? " diagnostic_hooks=partial"
                          : "") +
                     " prefix=\"" + g_rt.custom_song_prefix + "\"");
        return VISE_OK;
    } catch (...) {
        return VISE_ERR_INTERNAL;
    }
}

VISE_PLUGIN_SHUTDOWN(const vise_host_api_v1* host)
{
    if (g_rt.host == nullptr || host != g_rt.host) {
        return;
    }
    try {
        vise::Host api(host);
        if (vise_handle_valid(g_rt.tick_handle)) {
            api.unregister_tick(g_rt.tick_handle);
            g_rt.tick_handle = {};
        }
        log_line(VISE_LOG_INFO, "[extended-radios] shutting down");
    } catch (...) {
    }
    g_rt.host = nullptr;
}
