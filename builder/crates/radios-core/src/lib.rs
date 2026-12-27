//! Core format and bundle pipeline for the radio builder.

pub mod analysis;
pub mod awc;
pub mod build;
pub mod catalog;
pub mod components;
pub mod config;
pub mod install;
pub mod jobs;
mod json;
pub mod library;
pub mod media;
pub mod meta;
pub mod native;
pub mod path_util;
pub mod plan;
pub mod prepare;
pub mod sidecar;
pub mod stock;

pub use media::CancelToken;

pub(crate) mod embedded_assets {
    include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));
}

pub use build::{BuildRequest, BuildResult, build_library, load_last_build};
pub use jobs::{BuildEvent, BuildEventSink, BuildStage};
pub use native::bundle::{
    BuildOptions, BuildOutcome, StationDesc, build_bundle_from_prepared, find_title_executable,
    sanitize_leaf, station_slug,
};

/// Embedded plugin binary, if the build found one beside the repository.
pub fn embedded_plugin() -> Option<&'static [u8]> {
    if embedded_assets::HAS_EMBEDDED_PLUGIN {
        Some(embedded_assets::EMBEDDED_PLUGIN)
    } else {
        None
    }
}

/// Embedded plugin INI text, if the build found one in the repository.
pub fn embedded_ini() -> Option<&'static str> {
    if embedded_assets::HAS_EMBEDDED_INI {
        Some(embedded_assets::EMBEDDED_INI)
    } else {
        None
    }
}

/// Raw embedded catalog JSON strings.
pub fn embedded_catalog_json(name: &str) -> Option<&'static str> {
    match name {
        "radio_stations.json" => Some(embedded_assets::RADIO_STATIONS_JSON),
        "station_folders.json" => Some(embedded_assets::STATION_FOLDERS_JSON),
        "native_slots.json" => Some(embedded_assets::NATIVE_SLOTS_JSON),
        _ => None,
    }
}
