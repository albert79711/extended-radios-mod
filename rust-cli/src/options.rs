//! Command-line parsing and interactive prompts.
//!
//! This module deliberately uses only `std`. The eventual double-click build
//! will replace the console prompts with `rfd` native dialogs (see
//! `docs/portable-cli.md`), but the prompt/flag contract should stay the same.

use std::env;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

pub const DEFAULT_STATION_FOLDER: &str = "flash_fm";
pub const DEFAULT_STATION: u32 = 0x8929_0e4e;

pub const USAGE: &str = "\
Extended Radios portable builder (phase-0 scaffold)

Usage:
  extended-radios [OPTIONS]

The scaffold validates inputs and prints the workflow that the Python builder
will run. It does not encode audio or write a bundle.

Options:
  --target <DIR>           Source folder containing <station>/<audio> + .meta
  --station-folder <NAME>  Station subfolder (default: flash_fm)
  --station <HASH>         Station hash, decimal or 0x-prefixed (default: 0x89290e4e)
  --out <DIR>              Output bundle folder (required, outside the source)
  --stock-dir <DIR>        Folder with decoded family86.bin and family166.bin
  --game-dir <DIR>         Game folder with audio.rpf and game_scarlett_master.exe
  --builder <FILE>         Path to tools/build_bundle.py (auto-detected)
  --python <EXE>           Python interpreter (default: python3, python, py)
  --non-interactive        Never prompt; missing required values are errors
  --dry-run                Accepted for compatibility; phase 0 is always dry-run
  -h, --help               Show this help
  -V, --version            Show the scaffold version

Examples:
  extended-radios
  extended-radios --target ~/Music/gta-radio --out ~/gta-radio-bundle \\
      --stock-dir ./stock --non-interactive
";

#[derive(Debug, Default)]
pub struct Args {
    pub target: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub station_folder: Option<String>,
    pub station: Option<u32>,
    pub stock_dir: Option<PathBuf>,
    pub game_dir: Option<PathBuf>,
    pub builder: Option<PathBuf>,
    pub python: Option<String>,
    pub non_interactive: bool,
    pub help: bool,
    pub version: bool,
}

pub fn parse_args<I>(args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut parsed = Args::default();
    let mut iter = args.into_iter();

    while let Some(raw) = iter.next() {
        let flag = raw.to_string_lossy();
        if let Some((name, inline)) = flag.split_once('=') {
            match name {
                "--target" => parsed.target = Some(PathBuf::from(inline)),
                "--out" => parsed.out = Some(PathBuf::from(inline)),
                "--station-folder" => parsed.station_folder = Some(inline.to_string()),
                "--station" => parsed.station = Some(parse_station(inline)?),
                "--stock-dir" => parsed.stock_dir = Some(PathBuf::from(inline)),
                "--game-dir" => parsed.game_dir = Some(PathBuf::from(inline)),
                "--builder" => parsed.builder = Some(PathBuf::from(inline)),
                "--python" => parsed.python = Some(inline.to_string()),
                _ => return Err(format!("unknown argument: {flag}")),
            }
            continue;
        }

        match flag.as_ref() {
            "-h" | "--help" => parsed.help = true,
            "-V" | "--version" => parsed.version = true,
            "--non-interactive" => parsed.non_interactive = true,
            "--dry-run" => {}
            "--target" => {
                parsed.target = Some(PathBuf::from(next_value(&mut iter, "--target")?));
            }
            "--out" => {
                parsed.out = Some(PathBuf::from(next_value(&mut iter, "--out")?));
            }
            "--station-folder" => {
                parsed.station_folder = Some(next_string(&mut iter, "--station-folder")?);
            }
            "--station" => {
                let value = next_string(&mut iter, "--station")?;
                parsed.station = Some(parse_station(&value)?);
            }
            "--stock-dir" => {
                parsed.stock_dir = Some(PathBuf::from(next_value(&mut iter, "--stock-dir")?));
            }
            "--game-dir" => {
                parsed.game_dir = Some(PathBuf::from(next_value(&mut iter, "--game-dir")?));
            }
            "--builder" => {
                parsed.builder = Some(PathBuf::from(next_value(&mut iter, "--builder")?));
            }
            "--python" => {
                parsed.python = Some(next_string(&mut iter, "--python")?);
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }

    Ok(parsed)
}

fn next_value<I>(iter: &mut I, flag: &str) -> Result<OsString, String>
where
    I: Iterator<Item = OsString>,
{
    iter.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn next_string<I>(iter: &mut I, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = OsString>,
{
    let value = next_value(iter, flag)?;
    value
        .into_string()
        .map_err(|_| format!("{flag} value is not valid UTF-8"))
}

/// Parse a station hash exactly like the builder: decimal or a `0x` prefix.
pub fn parse_station(raw: &str) -> Result<u32, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("station hash is empty".to_string());
    }

    let (digits, radix) =
        if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (rest, 16)
        } else if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
            (rest, 8)
        } else if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
            (rest, 2)
        } else {
            (text, 10)
        };

    if digits.is_empty() {
        return Err(format!("invalid station hash {raw:?}"));
    }

    u32::from_str_radix(digits, radix).map_err(|_| {
        format!("invalid station hash {raw:?}; expected a 32-bit decimal or 0x-prefixed value")
    })
}

pub fn format_station(hash: u32) -> String {
    format!("0x{hash:08x}")
}

pub fn interactive(non_interactive: bool) -> bool {
    !non_interactive && io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Prompt for a value, or return the default when input is not interactive.
pub fn prompt(
    label: &str,
    default: Option<&str>,
    interactive: bool,
    flag_hint: &str,
) -> Result<String, String> {
    if !interactive {
        return default.map(str::to_string).ok_or_else(|| {
            format!("{label} is required; pass {flag_hint} (or run in a terminal)")
        });
    }

    loop {
        match default {
            Some(value) => print!("{label} [{value}]: "),
            None => print!("{label}: "),
        }
        io::stdout()
            .flush()
            .map_err(|error| format!("cannot write prompt: {error}"))?;

        let mut line = String::new();
        let read = io::stdin()
            .read_line(&mut line)
            .map_err(|error| format!("cannot read prompt: {error}"))?;
        if read == 0 {
            return Err(format!("input closed while reading {label}"));
        }

        let value = line.trim();
        if !value.is_empty() {
            return Ok(value.to_string());
        }
        if let Some(value) = default {
            return Ok(value.to_string());
        }
        println!("A value is required.");
    }
}

/// Expand a leading `~` without pulling in a home-directory crate.
pub fn expand_path(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from(raw));
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

pub fn expand_pathbuf(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) => expand_path(text),
        None => path.to_path_buf(),
    }
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(|| {
            let drive = env::var_os("HOMEDRIVE")?;
            let path = env::var_os("HOMEPATH")?;
            let mut home = PathBuf::from(drive);
            home.push(path);
            Some(home)
        })
}

pub fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("cannot resolve {}: {error}", path.display()))
}

/// Make a path absolute and resolve `.`/`..` lexically, without requiring the
/// path to exist. This keeps output-containment checks predictable.
pub fn normalize_absolute(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;

    let absolute = absolute_path(path)?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_accepts_hex_and_decimal() {
        assert_eq!(parse_station("0x89290e4e").unwrap(), 0x8929_0e4e);
        assert_eq!(parse_station("0X89290E4E").unwrap(), 0x8929_0e4e);
        assert_eq!(parse_station("2301169230").unwrap(), 0x8929_0e4e);
        assert_eq!(parse_station("0o10").unwrap(), 8);
        assert_eq!(parse_station("0b101").unwrap(), 5);
    }

    #[test]
    fn station_rejects_invalid_values() {
        assert!(parse_station("").is_err());
        assert!(parse_station("0x").is_err());
        assert!(parse_station("not-a-hash").is_err());
        assert!(parse_station("0x1_0000_0000").is_err());
    }

    #[test]
    fn station_formats_with_eight_digits() {
        assert_eq!(format_station(0x8929_0e4e), "0x89290e4e");
        assert_eq!(format_station(1), "0x00000001");
    }
}
