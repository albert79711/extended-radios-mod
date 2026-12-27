use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use radios_core::analysis::{self, AnalysisOptions};
use radios_core::build::{BuildRequest, build_library};
use radios_core::catalog;
use radios_core::components::{self, ComponentStatus};
use radios_core::config::{BuilderConfig, DataPaths};
use radios_core::install::{self, InstallOptions};
use radios_core::jobs::BuildEvent;
use radios_core::library;
use radios_core::media::{MediaOptions, MediaTools};
use radios_core::native::BuildOptions;
use radios_core::native::bundle::build_bundle_from_prepared;
use radios_core::prepare::{self, PrepareOptions, TargetValue};
use radios_core::stock::{self, EnsureStockOptions};

const HELP: &str = "\
radios-cli - headless builder for Extended Radios

USAGE:
    radios-cli prepare <source> <target> [OPTIONS]
    radios-cli analyze <audio> [-o <meta.json>] [OPTIONS]
    radios-cli build-prepared --target <prepared-dir> --out <bundle-dir> --stock-dir <dir> [OPTIONS]
    radios-cli verify-stock --game-dir <dir> [--data-dir <dir>] [--stock-dir <dir>] [OPTIONS]
    radios-cli stock-list --game-dir <dir> [OPTIONS]
    radios-cli catalog [--json]
    radios-cli components list|install|locate|remove [OPTIONS]
    radios-cli library scan|import|remove [OPTIONS]
    radios-cli build <library-root> --data-dir <dir> (--stock-dir <dir> | --game-dir <dir>) [OPTIONS]
    radios-cli install --bundle <dir> --runner <dir> --data-dir <dir> [OPTIONS]
    radios-cli uninstall|rollback --data-dir <dir>
    radios-cli export-zip --bundle <dir> --out <zip>

COMMANDS:
    prepare           Prepare source audio into a target tree with sidecars
    analyze           Run the audio analyzer and print/write its JSON fragment
    build-prepared    Encode AWCs and build a bundle from a prepared music tree
    verify-stock      Extract/cache and verify local stock resources against catalog
    stock-list        Alias for verify-stock
    catalog           Print the embedded stock catalog (use --json for full JSON)
    components        List/download/locate/remove managed media components
    library           Scan/import/remove songs in a library tree
    build             Incremental prepare/analyze + bundle build from a library
    install           Install a built bundle into a VISE runner with backup
    uninstall         Remove installed bundle files and restore backups
    rollback          Restore the last install backup
    export-zip        Zip a built bundle folder for sharing

prepare OPTIONS:
    --flat-station <NAME>     Treat the source root as one station folder
    --only <FOLDER>           Process only this station folder (repeatable)
    --overwrite               Rewrite existing prepared audio
    --trim / --no-trim        Trim leading/trailing near-silence (default: off)
    --fade-out <SECONDS>      Fade-out before the end, clamped (default: 0)
    --no-fade-out             Disable fade-out
    --silence-db <DB>         Silence threshold for --trim (default: -50)
    --silence-pad <SECONDS>   Silence padding retained with --trim (default: 0.03)
    --target-lufs <LUFS|auto> Integrated loudness target (default: auto)
    --target-tp <DBTP|auto>   True-peak limit (default: auto)
    --target-lra <LU>         Loudness range target (default: 11)
    --reference-dir <DIR>     Native reference folder for auto targets
    --analyze / --no-analyze  Generate missing metadata sidecars (default: analyze)
    --reanalyze               Replace existing sidecars with fresh analysis
    --jobs <N>                Parallel files; 0 = auto (default: 0)
    --dry-run                 List files without writing output
    --ffmpeg <FILE>           Explicit ffmpeg executable
    --ffprobe <FILE>          Explicit ffprobe executable
    --components-dir <DIR>    Managed components folder containing ffmpeg/
    -h, --help                Show this help

analyze OPTIONS:
    -o, --out <FILE>          Write JSON fragment to a file instead of stdout
    --indent <N>              JSON indent spaces (default: 2)
    --no-beats                Do not emit dense markers.beats
    --no-beat-sections        Do not emit markers.beat_sections
    --no-sections             Skip section/DJ detection
    --section-beats <N>       Maximum beats per sparse section (default: 64)
    --section-tolerance <S>   Max beat deviation before splitting (default: 0.08)
    --max-beats <N>           Omit dense beat grid above this count (default: 8192)
    --sample-rate <HZ>        Analysis sample rate (default: 22050)
    --ffmpeg <FILE>           Explicit ffmpeg executable
    --ffprobe <FILE>          Explicit ffprobe executable
    --components-dir <DIR>    Managed components folder containing ffmpeg/

build-prepared OPTIONS:
    --target <DIR>            Prepared tree with <station>/<audio> + .meta.json sidecars
    --out <DIR>               Output bundle folder (must be outside --target)
    --stock-dir <DIR>         Folder with decoded family86.bin and family166.bin
    --family86 <FILE>         Decoded family-86 resource (overrides --stock-dir)
    --family166 <FILE>        Decoded family-166 resource (overrides --stock-dir)
    --station-folder <NAME>   Build one station folder, or a flat tree
    --station <HASH>          Override the station hash for a single station
    --target-station <NAME>   Only build matching station folders/names/hashes (repeatable)
    --allow-talk              Allow talk stations (experimental)
    --station-map <FILE>      Extra JSON map of folder -> {hash, namespace, name}
    --awc-dir <DIR>           Where to write <station>/<leaf>.awc (default: target)
    --bitrate <N>             Opus bitrate in bits/s (default: 120000)
    --jobs <N>                Parallel encodes; 0 = auto, 1 = sequential
    --plugin <FILE>           VISE plugin .asi to copy into the bundle
    --ini <FILE>              Plugin INI (default: beside --plugin or embedded)
    --no-decode               Skip Opus sample decoding
    --keep-build              Keep family bins and batch meta under <out>/build
    --quiet                   Suppress progress logging
    -h, --help                Show this help

verify-stock / stock-list OPTIONS:
    --game-dir <DIR>          Game folder containing audio.rpf and the title executable
    --stock-dir <DIR>         Already-decoded folder with family86.bin and family166.bin
    --decoded-dir <DIR>       Alias for --stock-dir
    --data-dir <DIR>          Builder data root (cache at <data-dir>/cache/stock)
    --audio-rpf <FILE>        Explicit audio.rpf path (with --exe if needed)
    --exe <FILE>              Explicit title executable for directory decryption
    --refresh                 Re-extract and recompute the cached report
    --json                    Print the full verification report as JSON
    --out <FILE>              Write the verification report JSON to a file
    --quiet                   Suppress the human summary when writing --out

catalog OPTIONS:
    --json                    Print the joined catalog as JSON

components OPTIONS:
    list [--data-dir DIR] [--config FILE] [--json]
    install <id> [--data-dir DIR] [--config FILE]
    locate <id> --path <binary-or-folder> [--data-dir DIR] [--config FILE]
    remove <id> [--data-dir DIR] [--config FILE]

library OPTIONS:
    scan <root> [--json] [--data-dir DIR]
    import <root> <station> <files-or-folders...> [--allow-talk]
    remove <root> <song> [--data-dir DIR] [--permanent]

build OPTIONS:
    --data-dir <DIR>          Builder data root (required in practice)
    --stock-dir <DIR>         Decoded family86.bin/family166.bin folder
    --game-dir <DIR>          Game folder for stock extraction (audio.rpf + title exe)
    --out <DIR>               Bundle output (default <data>/bundles/latest)
    --keep-history            Also copy output under <data>/bundles/history/
    --only <FOLDER>           Limit to a station folder (repeatable)
    --trim / --no-trim        Trim leading/trailing near-silence (default off)
    --fade-out <SECONDS>      Fade-out before the end
    --target-lufs <LUFS|auto> Integrated loudness target
    --target-tp <DBTP|auto>   True peak limit
    --target-lra <LU>         Loudness range target
    --reference-dir <DIR>     Native reference folder
    --analyze / --no-analyze  Generate missing metadata sidecars (default analyze)
    --reanalyze               Reanalyze prepared sidecars
    --jobs <N>                Parallel jobs (0 = auto)
    --ffmpeg <FILE>           Explicit ffmpeg executable
    --ffprobe <FILE>          Explicit ffprobe executable
    --components-dir <DIR>    Managed components folder
    --allow-talk              Allow talk stations (experimental)
    --bitrate <N>             Opus bitrate bits/s (default 120000)
    --station-map <FILE>      Extra folder map JSON
    --plugin <FILE>           VISE plugin .asi override
    --ini <FILE>              Plugin INI override
    --no-decode               Skip Opus sample decoding
    --keep-build              Keep family bins and batch meta under <out>/build
    --quiet                   Suppress progress/log output

install OPTIONS:
    --bundle <DIR>            Built bundle folder
    --runner <DIR>            VISE runner folder (plugins/ / vise.ini)
    --data-dir <DIR>          Builder data root for backups/state
    --prefix <TEXT>           Explicit custom title prefix override
    --fix-vise-ini            Set enable_plugin_watch = false if it is true
    --allow-in-use            Allow install while target files are in use
    --preview                 Print the install diff without changing files
    --json                    Print JSON output
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print!("{HELP}");
        return Ok(());
    }
    match args[0].as_str() {
        "prepare" => cmd_prepare(&args[1..]),
        "analyze" => cmd_analyze(&args[1..]),
        "build-prepared" => cmd_build_prepared(&args[1..]),
        "verify-stock" | "stock-list" => cmd_verify_stock(&args[1..]),
        "catalog" => cmd_catalog(&args[1..]),
        "components" => cmd_components(&args[1..]),
        "library" => cmd_library(&args[1..]),
        "build" => cmd_build(&args[1..]),
        "install" => cmd_install(&args[1..]),
        "uninstall" => cmd_uninstall(&args[1..], false),
        "rollback" => cmd_uninstall(&args[1..], true),
        "export-zip" => cmd_export_zip(&args[1..]),
        other => bail!("unknown command {other:?}; try --help"),
    }
}

fn next_value(args: &[String], index: &mut usize, flag: &str) -> Result<String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| anyhow!("missing value for {flag}"))
}

fn parse_f64(value: &str, flag: &str) -> Result<f64> {
    value
        .parse::<f64>()
        .map_err(|_| anyhow!("bad {flag} {value:?}"))
}

fn parse_usize(value: &str, flag: &str) -> Result<usize> {
    value
        .parse::<usize>()
        .map_err(|_| anyhow!("bad {flag} {value:?}"))
}

fn parse_target(value: &str, flag: &str) -> Result<TargetValue> {
    value
        .parse::<TargetValue>()
        .map_err(|_| anyhow!("bad {flag} {value:?}"))
}

fn cmd_prepare(args: &[String]) -> Result<()> {
    let mut positional: Vec<String> = Vec::new();
    let mut options = PrepareOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--overwrite" => options.overwrite = true,
            "--trim" => options.trim = true,
            "--no-trim" => options.trim = false,
            "--fade-out" => {
                let raw = next_value(args, &mut index, flag)?;
                options.fade_out = parse_f64(&raw, flag)?;
            }
            "--no-fade-out" => options.fade_out = 0.0,
            "--silence-db" => {
                let raw = next_value(args, &mut index, flag)?;
                options.silence_db = parse_f64(&raw, flag)?;
            }
            "--silence-pad" => {
                let raw = next_value(args, &mut index, flag)?;
                options.silence_pad = parse_f64(&raw, flag)?;
            }
            "--target-lufs" => {
                let raw = next_value(args, &mut index, flag)?;
                options.target_lufs = parse_target(&raw, flag)?;
            }
            "--target-tp" => {
                let raw = next_value(args, &mut index, flag)?;
                options.target_tp = parse_target(&raw, flag)?;
            }
            "--target-lra" => {
                let raw = next_value(args, &mut index, flag)?;
                options.target_lra = parse_f64(&raw, flag)?;
            }
            "--reference-dir" => {
                options.reference_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--flat-station" => {
                options.flat_station = Some(next_value(args, &mut index, flag)?);
            }
            "--only" => options.only.push(next_value(args, &mut index, flag)?),
            "--analyze" => options.analyze = true,
            "--no-analyze" => options.analyze = false,
            "--reanalyze" => options.reanalyze = true,
            "--jobs" => {
                let raw = next_value(args, &mut index, flag)?;
                let parsed = raw
                    .parse::<i64>()
                    .map_err(|_| anyhow!("bad {flag} {raw:?}"))?;
                if parsed < 0 {
                    bail!("{flag} must be 0 (auto) or positive");
                }
                options.jobs = parsed as usize;
            }
            "--dry-run" => options.dry_run = true,
            "--ffmpeg" => {
                options.ffmpeg = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--ffprobe" => {
                options.ffprobe = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--components-dir" => {
                options.components_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            value if value.starts_with('-') => {
                bail!("unknown prepare option {value:?}; try --help");
            }
            value => positional.push(value.to_string()),
        }
        index += 1;
    }
    if positional.len() != 2 {
        bail!("prepare needs <source> <target>; try --help");
    }
    let source = PathBuf::from(&positional[0]);
    let target = PathBuf::from(&positional[1]);
    let sink = |event: prepare::PrepareEvent| {
        if let prepare::PrepareEvent::Log(message) = event {
            println!("{message}");
        }
    };
    let outcome = prepare::prepare_with_events(&source, &target, &options, None, Some(&sink))?;
    if outcome.summary.failed > 0 {
        bail!("{} file(s) failed", outcome.summary.failed);
    }
    Ok(())
}

fn cmd_analyze(args: &[String]) -> Result<()> {
    let mut audio: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut indent = 2usize;
    let mut options = AnalysisOptions::default();
    let mut media_options = MediaOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-o" | "--out" => {
                out = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--indent" => {
                let raw = next_value(args, &mut index, flag)?;
                indent = parse_usize(&raw, flag)?;
            }
            "--no-beats" => options.include_beats = false,
            "--no-beat-sections" => options.include_beat_sections = false,
            "--no-sections" => options.include_sections = false,
            "--section-beats" => {
                let raw = next_value(args, &mut index, flag)?;
                options.section_beats = parse_usize(&raw, flag)?;
            }
            "--section-tolerance" => {
                let raw = next_value(args, &mut index, flag)?;
                options.section_tolerance_s = parse_f64(&raw, flag)?;
            }
            "--max-beats" => {
                let raw = next_value(args, &mut index, flag)?;
                options.max_beats = parse_usize(&raw, flag)?;
            }
            "--sample-rate" => {
                let raw = next_value(args, &mut index, flag)?;
                let rate = parse_usize(&raw, flag)?;
                if rate > u32::MAX as usize {
                    bail!("--sample-rate is too large");
                }
                options.sample_rate = rate as u32;
            }
            "--ffmpeg" => {
                media_options.ffmpeg = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--ffprobe" => {
                media_options.ffprobe = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--components-dir" => {
                media_options.components_dir =
                    Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            value if value.starts_with('-') => {
                bail!("unknown analyze option {value:?}; try --help");
            }
            value => {
                if audio.is_some() {
                    bail!("analyze accepts one audio file; got extra {value:?}");
                }
                audio = Some(PathBuf::from(value));
            }
        }
        index += 1;
    }
    let audio = audio.ok_or_else(|| anyhow!("analyze needs <audio>; try --help"))?;
    if !audio.is_file() {
        bail!("audio file not found: {}", audio.display());
    }
    if options.section_beats < 1 {
        bail!("--section-beats must be positive");
    }
    if options.max_beats < 1 {
        bail!("--max-beats must be positive");
    }
    if options.section_tolerance_s < 0.0 {
        bail!("--section-tolerance must be non-negative");
    }
    if options.sample_rate < 8_000 {
        bail!("--sample-rate must be at least 8000");
    }
    let tools = MediaTools::resolve(&media_options)?;
    let result = analysis::analyze_file_with_media(&audio, &options, &tools, None)?;
    let value = result.to_value()?;
    if let Some(out) = out {
        analysis::write_json_file(&out, &value, indent)?;
        eprintln!("wrote {}", out.display());
    } else {
        println!("{}", analysis::to_json_string(&value, indent)?);
    }
    Ok(())
}

fn cmd_catalog(args: &[String]) -> Result<()> {
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            other => bail!("unknown catalog option {other:?}"),
        }
        index += 1;
    }
    let catalog = catalog::embedded();
    if json {
        println!("{}", serde_json::to_string_pretty(catalog)?);
    } else {
        println!(
            "{} stations, {} songs, kinds: {}",
            catalog.station_count(),
            catalog.total_song_count(),
            catalog.station_kinds().join(", ")
        );
        for station in &catalog.stations {
            println!(
                "{:<24} {:<10} {:<12} {:>4} songs  {}",
                station.folder.as_deref().unwrap_or("-"),
                station.kind,
                station.hash.as_deref().unwrap_or("-"),
                station.song_count,
                station.name
            );
        }
    }
    Ok(())
}

fn cmd_build_prepared(args: &[String]) -> Result<()> {
    let mut target: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut options = BuildOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--target" => target = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--out" => out = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--stock-dir" => {
                options.stock_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?))
            }
            "--family86" => {
                options.family86 = Some(PathBuf::from(next_value(args, &mut index, flag)?))
            }
            "--family166" => {
                options.family166 = Some(PathBuf::from(next_value(args, &mut index, flag)?))
            }
            "--station-folder" => {
                options.station_folder = Some(next_value(args, &mut index, flag)?)
            }
            "--station" => options.station = Some(next_value(args, &mut index, flag)?),
            "--target-station" => {
                options
                    .target_stations
                    .push(next_value(args, &mut index, flag)?);
            }
            "--allow-talk" => options.allow_talk = true,
            "--station-map" => {
                options.station_map = Some(PathBuf::from(next_value(args, &mut index, flag)?))
            }
            "--awc-dir" => {
                options.awc_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?))
            }
            "--bitrate" => {
                let raw = next_value(args, &mut index, flag)?;
                options.bitrate = raw
                    .parse::<u32>()
                    .map_err(|_| anyhow!("bad --bitrate {raw:?}"))?;
            }
            "--jobs" => {
                let raw = next_value(args, &mut index, flag)?;
                let parsed = raw
                    .parse::<i64>()
                    .map_err(|_| anyhow!("bad --jobs {raw:?}"))?;
                if parsed < 0 {
                    bail!("--jobs must be 0 (auto) or positive");
                }
                options.jobs = parsed as usize;
            }
            "--plugin" => options.plugin = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--ini" => options.ini = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--encoder" => {
                options.encoder = Some(next_value(args, &mut index, flag)?);
            }
            "--no-decode" => options.no_decode = true,
            "--keep-build" => options.keep_build = true,
            "--quiet" => options.quiet = true,
            other => bail!("unknown build-prepared option {other:?}; try --help"),
        }
        index += 1;
    }
    let target = target.ok_or_else(|| anyhow!("--target is required"))?;
    let out = out.ok_or_else(|| anyhow!("--out is required"))?;
    let outcome = build_bundle_from_prepared(&target, &out, &options)?;
    if options.quiet {
        println!("{}", outcome.out_dir.display());
    }
    Ok(())
}

fn cmd_verify_stock(args: &[String]) -> Result<()> {
    let mut options = EnsureStockOptions::default();
    let mut json = false;
    let mut out: Option<PathBuf> = None;
    let mut refresh = false;
    let mut quiet = false;
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--game-dir" => {
                options.game_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--stock-dir" | "--decoded-dir" => {
                options.stock_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--data-dir" => {
                options.data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--audio-rpf" => {
                options.audio_rpf = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--exe" => {
                options.title_exe = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--refresh" => refresh = true,
            "--json" => json = true,
            "--out" => out = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--quiet" => quiet = true,
            other => bail!("unknown verify-stock option {other:?}; try --help"),
        }
        index += 1;
    }
    if options.game_dir.is_none()
        && options.stock_dir.is_none()
        && options.audio_rpf.is_none()
    {
        bail!("verify-stock needs --game-dir <DIR> or --stock-dir <DIR>; try --help");
    }
    let report = stock::verify_stock(&options, refresh)?;
    let serialized = serde_json::to_string_pretty(&report)?;
    if let Some(path) = &out {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(path, format!("{serialized}\n"))?;
    }
    if json {
        println!("{serialized}");
    } else if !quiet {
        print_stock_report_summary(&report);
        if let Some(path) = &out {
            println!("wrote {}", path.display());
        }
    }
    Ok(())
}

fn print_stock_report_summary(report: &stock::NativeStockReport) {
    let summary = &report.summary;
    let source = &report.source;
    println!(
        "source: {} ({})",
        source.source_kind,
        if source.source_kind == "game_extraction" {
            source
                .audio_rpf
                .as_ref()
                .map(|fp| fp.path.as_str())
                .unwrap_or("-")
        } else {
            source.stock_dir.as_deref().unwrap_or("-")
        }
    );
    println!(
        "stock: family86={} bytes sha256={} family166={} bytes sha256={}",
        report.source.family86.size,
        report.source.family86.sha256,
        report.source.family166.size,
        report.source.family166.sha256
    );
    println!(
        "catalog: {} stations ({} with hash, {} matched native), {} songs",
        summary.catalog_station_count,
        summary.catalog_stations_with_hash,
        summary.catalog_stations_matched_native,
        summary.catalog_song_count
    );
    println!(
        "native: {} stations ({} with records, {} native-only), {} station records, {} indexed slots",
        summary.native_station_count,
        summary.native_station_with_records_count,
        summary.native_only_station_count,
        summary.native_station_record_count,
        summary.indexed_native_slot_count
    );
    println!(
        "rows: NativeSlotVerified={} NativeMember={} PublicCredit={} CatalogOnly={} NativeUnknown={}",
        summary.native_slot_verified_count,
        summary.native_member_count,
        summary.public_credit_count,
        summary.catalog_only_count,
        summary.native_unknown_count
    );
    println!(
        "unmatched catalog rows: {} (matched catalog rows: {})",
        summary.unmatched_catalog_row_count, summary.matched_catalog_row_count
    );
    println!(
        "anomalies: {} duplicate pool entries: {} bankless native records: {}",
        summary.anomaly_count,
        summary.duplicate_pool_entry_count,
        summary.bankless_native_record_count
    );
    println!("stations:");
    for station in &report.stations {
        let key = station
            .native_station_key
            .map(|key| format!("0x{key:08x}"))
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  {:<26} {:<8} native={:<10} records={:<4} verified={:<3} member={:<3} credit={:<3} unknown={:<3}",
            station.station_name,
            if station.catalog_station { "catalog" } else { "native" },
            key,
            station.native_records.len(),
            station.counts.native_slot_verified,
            station.counts.native_member,
            station.counts.public_credit + station.counts.catalog_only,
            station.counts.native_unknown,
        );
    }
    if !report.unmatched_catalog_rows.is_empty() {
        println!(
            "unmatched catalog rows: {} (first: {})",
            report.unmatched_catalog_rows.len(),
            report
                .unmatched_catalog_rows
                .first()
                .map(|row| format!("{} - {}", row.station_name, row.title))
                .unwrap_or_default()
        );
    }
}

// ---------------------------------------------------------------------------
// Phase 4 commands: components / library / build / install
// ---------------------------------------------------------------------------

fn resolve_data_paths(explicit: &Option<PathBuf>) -> Result<DataPaths> {
    match explicit {
        Some(root) => Ok(DataPaths::new(root.clone())),
        None => DataPaths::resolve(),
    }
}

fn load_cli_config(paths: &DataPaths, explicit_config: &Option<PathBuf>) -> Result<(BuilderConfig, PathBuf)> {
    let config_path = explicit_config
        .clone()
        .unwrap_or_else(|| paths.config_file.clone());
    let config = BuilderConfig::load_resolved(&config_path)?;
    Ok((config, config_path))
}

fn status_name(status: ComponentStatus) -> &'static str {
    match status {
        ComponentStatus::Available => "Available",
        ComponentStatus::Installed => "Installed",
        ComponentStatus::Missing => "Missing",
        ComponentStatus::NeedsUpdate => "NeedsUpdate",
        ComponentStatus::Ready => "Ready",
    }
}

fn cmd_components(args: &[String]) -> Result<()> {
    let Some(action) = args.first().map(String::as_str) else {
        bail!("components needs list|install|locate|remove; try --help");
    };
    if matches!(action, "-h" | "--help") {
        print!("{HELP}");
        return Ok(());
    }
    let mut positional: Vec<String> = Vec::new();
    let mut data_dir: Option<PathBuf> = None;
    let mut config_file: Option<PathBuf> = None;
    let mut locate_path: Option<PathBuf> = None;
    let mut json = false;
    let mut index = 1usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--data-dir" => data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--config" => config_file = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--path" => locate_path = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--json" => json = true,
            value if value.starts_with('-') => bail!("unknown components option {value:?}"),
            value => positional.push(value.to_string()),
        }
        index += 1;
    }
    let paths = resolve_data_paths(&data_dir)?;
    let (config, config_path) = load_cli_config(&paths, &config_file)?;
    match action {
        "list" => {
            let items = components::list_components(&paths.root, &config)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else {
                for item in &items {
                    println!(
                        "{:<10} {:<12} version={:<26} installed={} platform={} size={}",
                        item.id,
                        status_name(item.status),
                        item.version,
                        item.installed,
                        item.platform,
                        item.size
                    );
                    println!("  {}", item.description);
                    println!(
                        "  license: {} ({})",
                        item.license.name, item.license.source_url
                    );
                    if let Some(path) = &item.resolved_path {
                        println!("  resolved: {path}");
                    }
                    if let Some(detail) = &item.status_detail {
                        println!("  detail: {detail}");
                    }
                    for artifact in &item.artifacts {
                        println!(
                            "  artifact[{}]: {} bytes sha256={} {}",
                            artifact.platform,
                            artifact.size,
                            artifact.sha256,
                            artifact.url
                        );
                    }
                }
            }
            Ok(())
        }
        "install" => {
            let id = positional
                .first()
                .ok_or_else(|| anyhow!("components install needs <id>"))?;
            println!("downloading and installing component {id} ...");
            let mut last_decile = 0usize;
            let outcome = components::install_component_with_progress(
                id,
                &paths.root,
                None,
                |progress| {
                    if let Some(fraction) = progress.fraction {
                        let decile = (fraction * 10.0).floor() as usize;
                        if decile >= last_decile.saturating_add(1) || decile == 10 {
                            last_decile = decile;
                            eprintln!(
                                "  downloaded {}/{} bytes ({:.0}%)",
                                progress.downloaded,
                                progress
                                    .total
                                    .map(|total| total.to_string())
                                    .unwrap_or_else(|| "?".to_string()),
                                fraction * 100.0
                            );
                        }
                    }
                },
            )?;
            println!("installed {} {} at {}", outcome.id, outcome.version, outcome.installed_dir);
            println!("  ffmpeg: {} ({})", outcome.ffmpeg, outcome.ffmpeg_version);
            println!("  ffprobe: {} ({})", outcome.ffprobe, outcome.ffprobe_version);
            if let Some(license) = &outcome.license_path {
                println!("  license: {license}");
            }
            println!("  state: {}", outcome.state_path);
            Ok(())
        }
        "locate" => {
            let id = positional
                .first()
                .ok_or_else(|| anyhow!("components locate needs <id>"))?;
            let path = locate_path.ok_or_else(|| anyhow!("components locate needs --path <file-or-folder>"))?;
            let tools = components::store_located_component(id, &path, &config_path)?;
            println!("configured {id}:");
            println!("  ffmpeg: {}", tools.ffmpeg.display());
            println!("  ffprobe: {}", tools.ffprobe.display());
            println!("  config: {}", config_path.display());
            Ok(())
        }
        "remove" => {
            let id = positional
                .first()
                .ok_or_else(|| anyhow!("components remove needs <id>"))?;
            let outcome = components::remove_component(id, &paths.root)?;
            let cleared = components::clear_component_location(id, &config_path)?;
            match &outcome.removed_dir {
                Some(dir) => println!(
                    "removed managed component {id} ({} files) from {dir}",
                    outcome.removed_files
                ),
                None => println!("no managed component {id} was installed under {}", paths.root.display()),
            }
            if cleared {
                println!("cleared configured location in {}", config_path.display());
            }
            Ok(())
        }
        other => bail!("unknown components action {other:?}"),
    }
}

fn cmd_library(args: &[String]) -> Result<()> {
    let Some(action) = args.first().map(String::as_str) else {
        bail!("library needs scan|import|remove; try --help");
    };
    if matches!(action, "-h" | "--help") {
        print!("{HELP}");
        return Ok(());
    }
    match action {
        "scan" => {
            let mut positional = Vec::new();
            let mut data_dir: Option<PathBuf> = None;
            let mut json = false;
            let mut index = 1usize;
            while index < args.len() {
                let flag = args[index].as_str();
                match flag {
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(());
                    }
                    "--json" => json = true,
                    "--data-dir" => {
                        data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
                    }
                    value if value.starts_with('-') => bail!("unknown library scan option {value:?}"),
                    value => positional.push(value.to_string()),
                }
                index += 1;
            }
            let root = PathBuf::from(
                positional
                    .first()
                    .ok_or_else(|| anyhow!("library scan needs <root>"))?,
            );
            let data_root = match &data_dir {
                Some(dir) => Some(dir.clone()),
                None => None,
            };
            let snapshot = library::scan_library_with_data(&root, data_root.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snapshot)?);
            } else {
                println!(
                    "library: {} song(s) under {}",
                    snapshot.songs.len(),
                    snapshot.library_root
                );
                for song in &snapshot.songs {
                    let status = serde_json::to_value(song.status)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_default();
                    let stations = if song.stations.is_empty() {
                        "(unassigned)".to_string()
                    } else {
                        song.stations.join(", ")
                    };
                    println!(
                        "  {:<48} {:>10} bytes  {:<14} title={} stations={}",
                        song.filename,
                        song.size,
                        status,
                        song.title.as_deref().unwrap_or("-"),
                        stations
                    );
                    for warning in &song.warnings {
                        println!("    warning: {warning}");
                    }
                }
            }
            Ok(())
        }
        "import" => {
            let mut positional = Vec::new();
            let mut allow_talk = false;
            let mut data_dir: Option<PathBuf> = None;
            let mut index = 1usize;
            while index < args.len() {
                let flag = args[index].as_str();
                match flag {
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(());
                    }
                    "--allow-talk" => allow_talk = true,
                    "--data-dir" => {
                        data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
                    }
                    value if value.starts_with('-') => {
                        bail!("unknown library import option {value:?}");
                    }
                    value => positional.push(value.to_string()),
                }
                index += 1;
            }
            if positional.len() < 3 {
                bail!("library import needs <root> <station> <files-or-folders...>");
            }
            let root = PathBuf::from(&positional[0]);
            let station = &positional[1];
            let sources: Vec<PathBuf> = positional[2..].iter().map(PathBuf::from).collect();
            let data_paths = resolve_data_paths(&data_dir)?;
            let result = library::import_audio(
                &root,
                station,
                &sources,
                &library::ImportOptions {
                    allow_talk,
                    data_dir: Some(data_paths.root.clone()),
                },
            )?;
            for warning in &result.warnings {
                println!("warning: {warning}");
            }
            for imported in &result.imported {
                println!(
                    "imported {} -> {}{}",
                    imported.source,
                    imported.relative_path,
                    if imported.renamed { " (renamed)" } else { "" }
                );
                if let Some(sidecar) = &imported.sidecar {
                    println!("  sidecar: {sidecar}");
                }
            }
            for skipped in &result.skipped {
                println!("skipped {}: {}", skipped.source, skipped.reason);
            }
            for error in &result.errors {
                eprintln!("error {}: {}", error.source, error.reason);
            }
            match &result.station {
                Some(station) => println!(
                    "{} imported, {} skipped, {} error(s) into {} ({})",
                    result.imported.len(),
                    result.skipped.len(),
                    result.errors.len(),
                    station.name,
                    station.folder
                ),
                None => println!(
                    "{} imported, {} skipped, {} error(s) unassigned",
                    result.imported.len(),
                    result.skipped.len(),
                    result.errors.len()
                ),
            }
            if !result.errors.is_empty() {
                bail!("import completed with {} error(s)", result.errors.len());
            }
            Ok(())
        }
        "remove" => {
            let mut positional = Vec::new();
            let mut data_dir: Option<PathBuf> = None;
            let mut permanent = false;
            let mut index = 1usize;
            while index < args.len() {
                let flag = args[index].as_str();
                match flag {
                    "-h" | "--help" => {
                        print!("{HELP}");
                        return Ok(());
                    }
                    "--permanent" => permanent = true,
                    "--data-dir" => {
                        data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
                    }
                    value if value.starts_with('-') => {
                        bail!("unknown library remove option {value:?}");
                    }
                    value => positional.push(value.to_string()),
                }
                index += 1;
            }
            if positional.len() < 2 {
                bail!("library remove needs <root> <song>");
            }
            let root = PathBuf::from(&positional[0]);
            let data_paths = resolve_data_paths(&data_dir)?;
            let song = library::find_song_in_library(&root, &positional[1])?;
            let outcome = library::remove_song(
                &root,
                &song,
                &library::RemoveOptions {
                    data_dir: Some(data_paths.root.clone()),
                    permanent,
                },
            )?;
            if let Some(trash) = &outcome.trash_dir {
                println!("moved {} to {}", outcome.song, trash);
            } else {
                println!("permanently deleted {}", outcome.song);
            }
            println!("removed {} file(s)", outcome.removed.len());
            Ok(())
        }
        other => bail!("unknown library action {other:?}"),
    }
}

fn cmd_build(args: &[String]) -> Result<()> {
    let mut positional: Vec<String> = Vec::new();
    let mut data_dir: Option<PathBuf> = None;
    let mut stock_dir: Option<PathBuf> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut keep_history = false;
    let mut prepare = PrepareOptions::default();
    let mut build = BuildOptions {
        quiet: true,
        ..Default::default()
    };
    let mut quiet = false;
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--stock-dir" => {
                stock_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--game-dir" => {
                game_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--out" => out_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--keep-history" => keep_history = true,
            "--only" => prepare.only.push(next_value(args, &mut index, flag)?),
            "--trim" => prepare.trim = true,
            "--no-trim" => prepare.trim = false,
            "--fade-out" => {
                let raw = next_value(args, &mut index, flag)?;
                prepare.fade_out = parse_f64(&raw, flag)?;
            }
            "--no-fade-out" => prepare.fade_out = 0.0,
            "--target-lufs" => {
                let raw = next_value(args, &mut index, flag)?;
                prepare.target_lufs = parse_target(&raw, flag)?;
            }
            "--target-tp" => {
                let raw = next_value(args, &mut index, flag)?;
                prepare.target_tp = parse_target(&raw, flag)?;
            }
            "--target-lra" => {
                let raw = next_value(args, &mut index, flag)?;
                prepare.target_lra = parse_f64(&raw, flag)?;
            }
            "--reference-dir" => {
                prepare.reference_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--analyze" => prepare.analyze = true,
            "--no-analyze" => prepare.analyze = false,
            "--reanalyze" => prepare.reanalyze = true,
            "--jobs" => {
                let raw = next_value(args, &mut index, flag)?;
                let parsed = raw
                    .parse::<i64>()
                    .map_err(|_| anyhow!("bad {flag} {raw:?}"))?;
                if parsed < 0 {
                    bail!("{flag} must be 0 (auto) or positive");
                }
                prepare.jobs = parsed as usize;
                build.jobs = parsed as usize;
            }
            "--ffmpeg" => {
                let path = PathBuf::from(next_value(args, &mut index, flag)?);
                prepare.ffmpeg = Some(path.clone());
                build.ffmpeg = Some(path);
            }
            "--ffprobe" => {
                let path = PathBuf::from(next_value(args, &mut index, flag)?);
                prepare.ffprobe = Some(path.clone());
                build.ffprobe = Some(path);
            }
            "--components-dir" => {
                prepare.components_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--allow-talk" => build.allow_talk = true,
            "--bitrate" => {
                let raw = next_value(args, &mut index, flag)?;
                build.bitrate = raw
                    .parse::<u32>()
                    .map_err(|_| anyhow!("bad --bitrate {raw:?}"))?;
            }
            "--station-map" => {
                build.station_map = Some(PathBuf::from(next_value(args, &mut index, flag)?));
            }
            "--plugin" => build.plugin = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--ini" => build.ini = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--no-decode" => build.no_decode = true,
            "--keep-build" => build.keep_build = true,
            "--quiet" => {
                quiet = true;
                build.quiet = true;
            }
            value if value.starts_with('-') => bail!("unknown build option {value:?}; try --help"),
            value => positional.push(value.to_string()),
        }
        index += 1;
    }
    if positional.len() != 1 {
        bail!("build needs exactly one <library-root>; try --help");
    }
    let paths = resolve_data_paths(&data_dir)?;
    let request = BuildRequest {
        library_root: PathBuf::from(&positional[0]),
        data_dir: paths.root.clone(),
        out_dir,
        stock_dir,
        game_dir,
        prepare,
        build,
        keep_history,
    };
    let sink = |event: BuildEvent| match &event {
        BuildEvent::Stage { stage, message } => {
            if !quiet {
                match message {
                    Some(message) => println!("[stage {}] {message}", stage.as_str()),
                    None => println!("[stage {}]", stage.as_str()),
                }
            }
        }
        BuildEvent::Progress {
            stage,
            current,
            total,
            song,
            percent,
        } => {
            if !quiet {
                let song = song
                    .as_ref()
                    .map(|song| format!(" {song}"))
                    .unwrap_or_default();
                let percent = percent
                    .map(|value| format!(" ({value:.0}%)"))
                    .unwrap_or_default();
                println!(
                    "[{}] {current}/{total}{percent}{song}",
                    stage.as_str()
                );
            }
        }
        BuildEvent::Log { message, .. } => {
            if !quiet {
                println!("{message}");
            }
        }
        BuildEvent::Warning { message, song, .. } => {
            match song {
                Some(song) => eprintln!("warning: {song}: {message}"),
                None => eprintln!("warning: {message}"),
            }
        }
        BuildEvent::Error { message, song, .. } => {
            match song {
                Some(song) => eprintln!("error: {song}: {message}"),
                None => eprintln!("error: {message}"),
            }
        }
        BuildEvent::Song {
            station,
            song,
            status,
            message,
            index,
            total,
            ..
        } => {
            if !quiet {
                let station = station
                    .as_ref()
                    .map(|station| format!("{station}/"))
                    .unwrap_or_default();
                let message = message
                    .as_ref()
                    .map(|message| format!(" ({message})"))
                    .unwrap_or_default();
                println!("[{index}/{total}] {station}{song}: {status}{message}");
            }
        }
        BuildEvent::Finished {
            success,
            cancelled,
            out_dir,
            stations,
            songs,
            warnings,
        } => {
            if !quiet {
                println!(
                    "finished success={success} cancelled={cancelled} stations={stations} songs={songs} warnings={warnings} out={}",
                    out_dir.as_deref().unwrap_or("-")
                );
            }
        }
    };
    let result = build_library(&request, Some(&sink), None);
    if let Some(out) = &result.out_dir {
        if !quiet {
            println!("bundle: {out}");
        }
    }
    if let Some(log_path) = &result.log_path {
        if !quiet {
            println!("log: {log_path}");
        }
    }
    if !result.success {
        if result.cancelled {
            bail!("build cancelled");
        }
        let errors = if result.errors.is_empty() {
            result
                .error
                .clone()
                .unwrap_or_else(|| "unknown build failure".to_string())
        } else {
            result.errors.join("; ")
        };
        bail!("build failed: {errors}");
    }
    Ok(())
}

fn cmd_install(args: &[String]) -> Result<()> {
    let mut bundle: Option<PathBuf> = None;
    let mut runner: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut prefix: Option<String> = None;
    let mut fix_vise_ini = false;
    let mut allow_in_use = false;
    let mut preview = false;
    let mut json = false;
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--bundle" => bundle = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--runner" => runner = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--data-dir" => data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--prefix" => prefix = Some(next_value(args, &mut index, flag)?),
            "--fix-vise-ini" => fix_vise_ini = true,
            "--allow-in-use" | "--allow-running" => allow_in_use = true,
            "--preview" => preview = true,
            "--json" => json = true,
            other => bail!("unknown install option {other:?}; try --help"),
        }
        index += 1;
    }
    let bundle = bundle.ok_or_else(|| anyhow!("install needs --bundle <DIR>"))?;
    let runner = runner.ok_or_else(|| anyhow!("install needs --runner <DIR>"))?;
    let paths = resolve_data_paths(&data_dir)?;
    let options = InstallOptions {
        allow_in_use,
        fix_vise_ini,
        custom_song_prefix: prefix,
    };
    if preview {
        let plan = install::preview_install(&bundle, &runner, &paths.root, &options)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            println!("runner: {} ({})", plan.runner_dir, plan.runner_description);
            println!(
                "diff: {} add, {} replace, {} unchanged, {} remove",
                plan.add_count, plan.replace_count, plan.unchanged_count, plan.remove_count
            );
            for diff in &plan.files {
                println!("  {:<8} {}", diff.action, diff.relative_path);
            }
            if let Some(prefix) = &plan.custom_song_prefix {
                println!(
                    "custom_song_prefix: {:?} (preserved={}, override={})",
                    prefix, plan.custom_song_prefix_preserved, plan.prefix_override
                );
            }
            println!("vise.ini: {} {}", plan.vise_ini.status, plan.vise_ini.warning.clone().unwrap_or_default());
            if !plan.locked_files.is_empty() {
                println!("files in use: {}", plan.locked_files.join(", "));
            }
        }
        return Ok(());
    }
    let report = install::install_bundle(&bundle, &runner, &paths.root, &options)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "installed into {} ({} added, {} replaced, {} unchanged, {} removed, {} verified)",
            report.runner_dir,
            report.added,
            report.replaced,
            report.unchanged,
            report.removed,
            report.verified_files
        );
        println!("backup: {}", report.backup_dir);
        println!("state: {}", report.state_path);
        println!(
            "custom_song_prefix: {:?} (preserved={})",
            report.prefix, report.prefix_preserved
        );
        println!(
            "vise.ini: {}{}",
            report.vise_ini.status,
            report
                .vise_ini
                .warning
                .as_ref()
                .map(|warning| format!(" ({warning})"))
                .unwrap_or_default()
        );
        for warning in &report.warnings {
            println!("warning: {warning}");
        }
    }
    Ok(())
}

fn cmd_uninstall(args: &[String], rollback: bool) -> Result<()> {
    let mut data_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--data-dir" => data_dir = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--json" => json = true,
            other => bail!("unknown uninstall option {other:?}; try --help"),
        }
        index += 1;
    }
    let paths = resolve_data_paths(&data_dir)?;
    let report = if rollback {
        install::rollback_install(&paths.root)?
    } else {
        install::uninstall(&paths.root)?
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "{} complete: restored {} file(s), removed {} installed file(s) from {}",
            report.action,
            report.restored_files,
            report.removed_files,
            report.runner_dir
        );
        println!("backup: {}", report.backup_dir);
        for warning in &report.warnings {
            println!("warning: {warning}");
        }
    }
    Ok(())
}

fn cmd_export_zip(args: &[String]) -> Result<()> {
    let mut bundle: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut json = false;
    let mut index = 0usize;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "--bundle" => bundle = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--out" => out = Some(PathBuf::from(next_value(args, &mut index, flag)?)),
            "--json" => json = true,
            other => bail!("unknown export-zip option {other:?}; try --help"),
        }
        index += 1;
    }
    let bundle = bundle.ok_or_else(|| anyhow!("export-zip needs --bundle <DIR>"))?;
    let out = out.ok_or_else(|| anyhow!("export-zip needs --out <FILE.zip>"))?;
    let path = install::export_bundle_zip(&bundle, &out)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"zip": path.to_string_lossy()}))?);
    } else {
        println!("wrote {}", path.display());
    }
    Ok(())
}
