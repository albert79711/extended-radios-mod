//! Native family-86/166 resource builders, ERIX index and bundle assembly.

pub mod bundle;
pub mod combined;
pub mod family166;
pub mod family86;
pub mod index;
pub mod resource;

pub use bundle::{
    BuildOptions, BuildOutcome, SongInput, StationDesc, StationMap, StationResult,
    build_bundle_from_prepared, collect_songs, discover_stations, find_title_executable,
    load_station_map, probe_duration, resolve_station, sanitize_leaf, station_slug, validate_song,
    verify_native_resources, write_batch,
};
pub use combined::{Batch, build_combined, build_combined_with_members};
pub use family86::{build_family86, build_family86_multi};
pub use family166::{Family166, build_family166};
pub use index::{compiled_markers, write_native_index};
pub use resource::{Resource, bank_name, build_clone, find_bank, find_station, joaat, u32_at};
