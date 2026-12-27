use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use radios_core::analysis::{self, AnalysisOptions};
use radios_core::catalog;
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

COMMANDS:
    prepare           Prepare source audio into a target tree with sidecars
    analyze           Run the audio analyzer and print/write its JSON fragment
    build-prepared    Encode AWCs and build a bundle from a prepared music tree
    verify-stock      Extract/cache and verify local stock resources against catalog
    stock-list        Alias for verify-stock
    catalog           Print the embedded stock catalog (use --json for full JSON)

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
    --analyze / --no-analyze  Generate missing .meta sidecars (default: analyze)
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
    --target <DIR>            Prepared tree with <station>/<audio> + .meta sidecars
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
