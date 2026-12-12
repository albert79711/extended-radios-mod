//! Portable front-end scaffold for the Extended Radios bundle builder.
//!
//! Phase 0 only: collect the source/station/output paths, validate them, and
//! print the workflow that `tools/build_bundle.py` will run. It deliberately
//! does not encode audio, spawn Python, or write bundle files.

#![forbid(unsafe_code)]

mod envcheck;
mod options;
mod plan;
mod scan;

use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("error: {message}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let args = options::parse_args(env::args_os().skip(1))
        .map_err(|error| (2, format!("{error}\n\n{}", options::USAGE)))?;
    if args.help {
        print!("{}", options::USAGE);
        return Ok(());
    }
    if args.version {
        println!("extended-radios {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let interactive = options::interactive(args.non_interactive);

    let target = resolve_target(&args, interactive)?;
    let station_folder = resolve_station_folder(&args, interactive)?;
    let station = resolve_station(&args, interactive)?;
    let out = resolve_output(&args, interactive)?;

    let stock_dir = resolve_optional_dir(args.stock_dir.as_ref())?;
    let game_dir = resolve_optional_dir(args.game_dir.as_ref())?;
    let builder = args
        .builder
        .as_ref()
        .map(|path| options::expand_pathbuf(path));

    let plan = plan::prepare(
        target,
        out,
        station_folder,
        station,
        stock_dir,
        game_dir,
        builder,
        args.python.clone(),
    )
    .map_err(|errors| {
        (
            1,
            format!("validation failed:\n  - {}", errors.join("\n  - ")),
        )
    })?;

    plan.print();
    Ok(())
}

fn resolve_target(
    args: &options::Args,
    interactive: bool,
) -> Result<std::path::PathBuf, (u8, String)> {
    let input = match &args.target {
        Some(path) => options::expand_pathbuf(path),
        None => {
            let value = options::prompt("Source folder", None, interactive, "--target")
                .map_err(|error| (2, error))?;
            options::expand_path(&value)
        }
    };

    let absolute = options::absolute_path(&input).map_err(|error| (1, error))?;
    let canonical = fs::canonicalize(&absolute).map_err(|error| {
        (
            1,
            format!("source folder not found: {} ({error})", absolute.display()),
        )
    })?;
    if !canonical.is_dir() {
        return Err((
            1,
            format!("source is not a folder: {}", canonical.display()),
        ));
    }
    Ok(canonical)
}

fn resolve_station_folder(args: &options::Args, interactive: bool) -> Result<String, (u8, String)> {
    let folder = match &args.station_folder {
        Some(value) => value.clone(),
        None => options::prompt(
            "Station folder",
            Some(options::DEFAULT_STATION_FOLDER),
            interactive,
            "--station-folder",
        )
        .map_err(|error| (2, error))?,
    };

    let normalized = folder.trim();
    if normalized.is_empty() {
        return Err((2, "station folder is empty".to_string()));
    }
    if normalized == "."
        || normalized == ".."
        || normalized.contains('/')
        || normalized.contains('\\')
        || std::path::Path::new(normalized).is_absolute()
    {
        return Err((
            2,
            format!(
                "invalid station folder {normalized:?}; use a plain subfolder name such as flash_fm"
            ),
        ));
    }
    Ok(normalized.to_string())
}

fn resolve_station(args: &options::Args, interactive: bool) -> Result<u32, (u8, String)> {
    match args.station {
        Some(station) => Ok(station),
        None => {
            let default = options::format_station(options::DEFAULT_STATION);
            let value = options::prompt("Station hash", Some(&default), interactive, "--station")
                .map_err(|error| (2, error))?;
            options::parse_station(&value).map_err(|error| (2, error))
        }
    }
}

fn resolve_output(
    args: &options::Args,
    interactive: bool,
) -> Result<std::path::PathBuf, (u8, String)> {
    match &args.out {
        Some(path) => Ok(options::expand_pathbuf(path)),
        None => {
            let value = options::prompt("Output folder", None, interactive, "--out")
                .map_err(|error| (2, error))?;
            Ok(options::expand_path(&value))
        }
    }
}

fn resolve_optional_dir(
    input: Option<&std::path::PathBuf>,
) -> Result<Option<std::path::PathBuf>, (u8, String)> {
    match input {
        None => Ok(None),
        Some(path) => {
            let expanded = options::expand_pathbuf(path);
            options::normalize_absolute(&expanded)
                .map(Some)
                .map_err(|error| (1, error))
        }
    }
}
