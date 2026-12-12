//! Validation report and the phase-0 plan renderer.

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::envcheck::{self, Tool};
use crate::options::{self, DEFAULT_STATION_FOLDER};
use crate::scan::{self, Scan};

#[derive(Debug)]
pub enum Stock {
    Dir {
        dir: PathBuf,
        family86_bytes: u64,
        family166_bytes: u64,
    },
    Game {
        dir: PathBuf,
    },
}

#[derive(Debug)]
pub struct Plan {
    pub target: PathBuf,
    pub station_dir: PathBuf,
    pub station_folder: String,
    pub station: u32,
    pub out: PathBuf,
    pub stock: Option<Stock>,
    pub builder: Tool,
    pub python: Tool,
    pub ffmpeg: Tool,
    pub ffprobe: Tool,
    pub probe_dll: Option<PathBuf>,
    pub gta6x: Option<PathBuf>,
    pub scan: Scan,
    pub warnings: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn prepare(
    target: PathBuf,
    out: PathBuf,
    station_folder: String,
    station: u32,
    stock_dir: Option<PathBuf>,
    game_dir: Option<PathBuf>,
    builder: Option<PathBuf>,
    python: Option<String>,
) -> Result<Plan, Vec<String>> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let out = match normalize_output(&out) {
        Ok(path) => path,
        Err(error) => {
            errors.push(error);
            out
        }
    };
    validate_output(&target, &out, &mut errors, &mut warnings);

    let station_dir = match scan::resolve_station_dir(&target, &station_folder) {
        Ok(path) => path,
        Err(error) => {
            errors.push(error);
            return Err(errors);
        }
    };
    let scan = match scan::scan_songs(&station_dir) {
        Ok(scan) => scan,
        Err(error) => {
            errors.push(error);
            return Err(errors);
        }
    };

    if scan.missing_meta > 0 {
        warnings.push(format!(
            "{} song(s) have no .meta sidecar; the builder uses the filename and \"Unknown\"",
            scan.missing_meta
        ));
    }
    if scan.approximate_leaves > 0 {
        warnings.push(format!(
            "{} leaf name(s) contain non-ASCII characters; this preview is approximate \
             (Python applies NFKD first)",
            scan.approximate_leaves
        ));
    }
    if !scan.renamed_leaves.is_empty() {
        let examples = scan
            .renamed_leaves
            .iter()
            .take(5)
            .map(|(base, renamed)| format!("{base} -> {renamed}"))
            .collect::<Vec<_>>()
            .join(", ");
        let more = scan.renamed_leaves.len().saturating_sub(5);
        warnings.push(format!(
            "{} duplicate leaf name(s) were renamed: {}{}",
            scan.renamed_leaves.len(),
            examples,
            if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            }
        ));
    }

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe = env::current_exe().unwrap_or_else(|_| cwd.join("extended-radios"));
    let builder = envcheck::locate_builder(builder.as_deref(), &cwd, &exe);
    let python = envcheck::locate_python(python.as_deref());
    let ffmpeg = envcheck::locate_tool("ffmpeg");
    let ffprobe = envcheck::locate_tool("ffprobe");
    let probe_dll = envcheck::locate_probe_dll(&builder, &cwd);
    let gta6x = envcheck::locate_gta6x(&builder, &cwd);

    if !builder.found() {
        warnings.push(
            "tools/build_bundle.py was not found; pass --builder or set EXTENDED_RADIOS_ROOT"
                .to_string(),
        );
    }
    if !python.found() {
        warnings.push(
            "no Python interpreter was found on PATH; the portable release must bundle one"
                .to_string(),
        );
    }
    if !ffprobe.found() {
        warnings.push(
            "ffprobe was not found; every song needs duration_ms/duration_s in its .meta"
                .to_string(),
        );
    }
    if !ffmpeg.found() {
        warnings.push("ffmpeg was not found; only a local libopus encoder can be used".to_string());
    }
    if probe_dll.is_none() {
        warnings.push(
            "probe DLL was not found under probe/target or probe/dist; pass --dll when building"
                .to_string(),
        );
    }

    let stock = match (stock_dir, game_dir) {
        (Some(dir), Some(_)) => {
            warnings.push(
                "both --stock-dir and --game-dir were supplied; --stock-dir takes precedence"
                    .to_string(),
            );
            match validate_stock_dir(&dir) {
                Ok((family86_bytes, family166_bytes)) => Some(Stock::Dir {
                    dir,
                    family86_bytes,
                    family166_bytes,
                }),
                Err(error) => {
                    errors.push(error);
                    None
                }
            }
        }
        (Some(dir), None) => match validate_stock_dir(&dir) {
            Ok((family86_bytes, family166_bytes)) => Some(Stock::Dir {
                dir,
                family86_bytes,
                family166_bytes,
            }),
            Err(error) => {
                errors.push(error);
                None
            }
        },
        (None, Some(dir)) => match validate_game_dir(&dir) {
            Ok(()) => {
                if gta6x.is_none() {
                    warnings.push(
                        "gta6x was not detected; stock auto-extraction needs the gta6x package, \
                         an installed package, or --stock-dir"
                            .to_string(),
                    );
                }
                Some(Stock::Game { dir })
            }
            Err(error) => {
                errors.push(error);
                None
            }
        },
        (None, None) => {
            warnings.push(
                "no stock config supplied; the builder needs --stock-dir or --game-dir".to_string(),
            );
            None
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(Plan {
        target,
        station_dir,
        station_folder,
        station,
        out,
        stock,
        builder,
        python,
        ffmpeg,
        ffprobe,
        probe_dll,
        gta6x,
        scan,
        warnings,
    })
}

fn normalize_output(input: &Path) -> Result<PathBuf, String> {
    let absolute = options::normalize_absolute(input)?;
    if absolute.exists() {
        let canonical = fs::canonicalize(&absolute)
            .map_err(|error| format!("cannot resolve output {}: {error}", absolute.display()))?;
        if !canonical.is_dir() {
            return Err(format!(
                "output path exists and is not a directory: {}",
                canonical.display()
            ));
        }
        return Ok(canonical);
    }

    // Canonicalize the nearest existing ancestor, then append the remaining
    // components. This resolves symlinked parents without creating anything.
    let mut cursor = absolute.clone();
    let mut missing = Vec::new();
    while !cursor.exists() {
        match cursor.file_name() {
            Some(name) => missing.push(name.to_os_string()),
            None => break,
        }
        if !cursor.pop() {
            break;
        }
    }

    let mut resolved = fs::canonicalize(&cursor)
        .map_err(|error| format!("cannot resolve output parent {}: {error}", cursor.display()))?;
    for name in missing.iter().rev() {
        resolved.push(name.as_os_str());
    }
    if resolved.exists() && !resolved.is_dir() {
        return Err(format!(
            "output path exists and is not a directory: {}",
            resolved.display()
        ));
    }
    Ok(resolved)
}

fn validate_output(
    target: &Path,
    out: &Path,
    errors: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    if out == target || out.starts_with(target) {
        errors.push(format!(
            "--out must be outside the input folder (source: {}, output: {})",
            target.display(),
            out.display()
        ));
    } else if target.starts_with(out) {
        warnings.push(format!(
            "output {} is an ancestor of the source folder; the bundle will sit beside the source tree",
            out.display()
        ));
    }

    if out.exists() {
        match fs::read_dir(out) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    warnings.push(format!(
                        "output folder is not empty; the builder will replace its managed files: {}",
                        out.display()
                    ));
                }
            }
            Err(error) => errors.push(format!(
                "cannot inspect output folder {}: {error}",
                out.display()
            )),
        }
    }

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            if !parent.exists() {
                warnings.push(format!(
                    "output parent {} does not exist and will be created",
                    parent.display()
                ));
            } else if !parent.is_dir() {
                errors.push(format!(
                    "output parent is not a directory: {}",
                    parent.display()
                ));
            }
        }
    }
}

fn validate_stock_dir(dir: &Path) -> Result<(u64, u64), String> {
    if !dir.is_dir() {
        return Err(format!("stock folder not found: {}", dir.display()));
    }
    let family86 = read_family(&dir.join("family86.bin"), 86)?;
    let family166 = read_family(&dir.join("family166.bin"), 166)?;
    Ok((family86, family166))
}

fn read_family(path: &Path, expected: u32) -> Result<u64, String> {
    let mut file =
        File::open(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let length = file
        .metadata()
        .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
        .len();
    if length < 8 {
        return Err(format!(
            "{} is too short to be a family resource",
            path.display()
        ));
    }

    let mut head = [0u8; 4];
    file.read_exact(&mut head)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let family = u32::from_le_bytes(head);
    if family != expected {
        return Err(format!(
            "{} starts with family {family}, expected {expected}",
            path.display()
        ));
    }
    Ok(length)
}

fn validate_game_dir(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("game folder not found: {}", dir.display()));
    }
    for name in ["audio.rpf", "game_scarlett_master.exe"] {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("game folder is missing {name}: {}", path.display()));
        }
    }
    Ok(())
}

impl Plan {
    pub fn print(&self) {
        println!(
            "Extended Radios portable CLI (scaffold {})",
            env!("CARGO_PKG_VERSION")
        );
        println!("Phase 0: validate inputs and show the planned workload. Nothing is written.\n");

        println!("Inputs");
        println!("  source root : {}", self.target.display());
        println!("  station dir : {}", self.station_dir.display());
        println!(
            "  station     : {} ({})",
            self.station_folder,
            options::format_station(self.station)
        );
        println!("  output      : {}", self.out.display());
        println!(
            "  songs       : {} ({} missing .meta, {} approximate leaf, {} renamed)",
            self.scan.songs.len(),
            self.scan.missing_meta,
            self.scan.approximate_leaves,
            self.scan.renamed_leaves.len()
        );
        println!("  source audio: {}", format_bytes(self.scan.total_bytes));
        println!();

        println!("Detected songs (leaf preview; * = non-ASCII approximation)");
        for (index, song) in self.scan.songs.iter().take(12).enumerate() {
            let relative = song
                .path
                .strip_prefix(&self.station_dir)
                .unwrap_or(&song.path);
            let meta = if song.meta.is_some() {
                "meta"
            } else {
                "no meta"
            };
            println!(
                "  {:2}. {:<30} {:>9}  {:<8} {}",
                index + 1,
                format!(
                    "{}{}",
                    song.leaf,
                    if song.approximate_leaf { " *" } else { "" }
                ),
                format_bytes(song.bytes),
                meta,
                relative.display()
            );
        }
        if self.scan.songs.len() > 12 {
            println!("  ... {} more", self.scan.songs.len() - 12);
        }
        println!();

        println!("Environment");
        println!("  python      : {}", self.python.display());
        println!("  builder     : {}", self.builder.display());
        println!("  ffmpeg      : {}", self.ffmpeg.display());
        println!("  ffprobe     : {}", self.ffprobe.display());
        println!(
            "  probe DLL   : {}",
            self.probe_dll
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(not found; pass --dll)".to_string())
        );
        println!(
            "  gta6x       : {}",
            self.gta6x
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(
                    || "(not detected; use --stock-dir or an installed package)".to_string()
                )
        );
        match &self.stock {
            Some(Stock::Dir {
                dir,
                family86_bytes,
                family166_bytes,
            }) => println!(
                "  stock       : {} (family86 {} B, family166 {} B)",
                dir.display(),
                family86_bytes,
                family166_bytes
            ),
            Some(Stock::Game { dir }) => println!(
                "  stock       : auto-extract from {} (audio.rpf + game_scarlett_master.exe)",
                dir.display()
            ),
            None => println!("  stock       : not supplied"),
        }
        println!();

        println!("Planned workflow (implemented by tools/build_bundle.py; not run here)");
        println!(
            "  1/6 scan {} and read .meta sidecars",
            self.station_dir.display()
        );
        println!("  2/6 decode to 48 kHz stereo and encode 120 kbps CBR Opus (parallel)");
        println!("  3/6 build family-86/166 records and runtime library.bin");
        println!("  4/6 validate AWC descriptors, markers, durations and library rows");
        println!("  5/6 copy the probe DLL/INI and write manifest.json/report.txt/README.txt");
        println!("  6/6 print the bundle summary");
        println!();

        println!("Expected bundle layout");
        println!("  {}/", self.out.display());
        println!("    extended-radios-probe.dll");
        println!("    extended-radios.ini");
        println!("    extended-radios/library.bin");
        println!("    extended-radios/songs/<leaf>.awc");
        println!("    manifest.json");
        println!("    report.txt");
        println!("    README.txt");
        println!();

        println!("Equivalent command");
        println!("  {}", self.command_line());
        if self.stock.is_none() {
            println!("  # add --stock-dir DIR or --game-dir DIR");
        }
        println!();

        if self.warnings.is_empty() {
            println!("Warnings: none");
            println!("Validation: OK (dry run; no files written)");
        } else {
            println!("Warnings:");
            for warning in &self.warnings {
                println!("  - {warning}");
            }
            println!(
                "Validation: OK with {} warning(s) (dry run; no files written)",
                self.warnings.len()
            );
        }
    }

    pub fn command_line(&self) -> String {
        let mut parts = Vec::new();
        parts.push(if self.python.command.contains(' ') {
            self.python.command.clone()
        } else {
            quote(&self.python.command)
        });
        parts.push(match &self.builder.path {
            Some(path) => quote(&path.display().to_string()),
            None => "<tools/build_bundle.py>".to_string(),
        });
        push_flag(&mut parts, "--target", &self.target.display().to_string());
        push_flag(&mut parts, "--out", &self.out.display().to_string());
        if self.station_folder != DEFAULT_STATION_FOLDER {
            push_flag(&mut parts, "--station-folder", &self.station_folder);
        }
        push_flag(
            &mut parts,
            "--station",
            &options::format_station(self.station),
        );
        match &self.stock {
            Some(Stock::Dir { dir, .. }) => {
                push_flag(&mut parts, "--stock-dir", &dir.display().to_string())
            }
            Some(Stock::Game { dir }) => {
                push_flag(&mut parts, "--game-dir", &dir.display().to_string())
            }
            None => {}
        }
        parts.join(" ")
    }
}

fn push_flag(parts: &mut Vec<String>, flag: &str, value: &str) {
    parts.push(flag.to_string());
    parts.push(quote(value));
}

fn quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| !character.is_whitespace() && character != '"')
    {
        return value.to_string();
    }
    format!("\"{}\"", value.replace('"', "\\\""))
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_values_with_spaces() {
        assert_eq!(quote("plain/path"), "plain/path");
        assert_eq!(quote("with space"), "\"with space\"");
        assert_eq!(quote(""), "\"\"");
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(12), "12 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MiB");
    }
}
