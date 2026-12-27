//! Stock audio-config discovery, verification and catalog join.

pub mod cache;
pub mod native;
pub mod rpf;
pub mod verify;

pub use cache::{
    EnsureStockOptions, FileFingerprint, ReportSource, ResolvedStock, StockFileInfo,
    StockSourceKind, ensure_stock_config, load_cached_report, save_cached_report,
    stock_cache_dir, verification_cache_path, verify_stock,
};
pub use native::{
    NativeConfig, NativeRecord, NativeStation, NativeTag, PoolEntry, parse_native_config,
};
pub use rpf::{
    RpfDirectory, RpfEntry, RpfHeader, RpfLimits, RpfMemberResult, RpfStockResult, RpfTable,
    StockConfig, extract_member, extract_stock_audio, extract_stock_audio_entry,
    extract_stock_config, find_title_executable_in, read_directory, read_directory_range,
    read_member, read_member_range, resolve_audio_rpf,
};
pub use rpf::find_title_executable_in as find_title_executable;
pub use verify::{
    NativeSlotValidation, NativeStockReport, ProvenanceStatus, StationCounts,
    StationVerification, UnmatchedCatalogRow, VerificationInputs, VerificationRow,
    VerificationSummary, build_report, build_report_from_resolved, current_catalog_fingerprint,
};
