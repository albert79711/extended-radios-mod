//! External media tool resolution and safe process execution.
//!
//! All ffmpeg/ffprobe invocations use argument arrays (`Command::args`) and
//! never a shell. Tools are located in this order:
//!
//! 1. an explicit path in [`MediaOptions`] (or the CLI `--ffmpeg`/`--ffprobe`),
//! 2. the `FFMPEG_PATH` / `FFPROBE_PATH` environment overrides,
//! 3. a managed download under `data/components/ffmpeg/<version>/...`,
//! 4. `PATH`.
//!
//! The runner supports cancellation through [`CancelToken`] and optional
//! `-progress pipe:1` parsing for callers that want live progress.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::config;

/// Cooperative cancellation flag shared by the media runner and higher layers.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation. Safe to call from any thread.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// A child token that cancels when either this token or the child is
    /// cancelled.
    pub fn child(&self) -> Self {
        Self {
            flag: Arc::clone(&self.flag),
        }
    }
}

/// Marker error used when an operation stops because [`CancelToken`] fired.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub fn cancelled_error() -> anyhow::Error {
    anyhow::Error::new(Cancelled)
}

pub fn is_cancelled_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<Cancelled>())
}

/// Overrides for locating media tools.
#[derive(Debug, Clone, Default)]
pub struct MediaOptions {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub components_dir: Option<PathBuf>,
}

/// Resolved ffmpeg and ffprobe executables.
#[derive(Debug, Clone)]
pub struct MediaTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

/// Completed process output.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.status.success()
    }

    pub fn stderr_tail(&self, max_chars: usize) -> &str {
        tail_chars(&self.stderr, max_chars)
    }

    pub fn require_success(&self, context: &str) -> Result<()> {
        if self.status.success() {
            Ok(())
        } else {
            let tail = self.stderr_tail(4000);
            if tail.is_empty() {
                bail!("{context}: exit status {}", self.status);
            }
            bail!("{context}: exit status {}: {tail}", self.status)
        }
    }
}

/// Parsed ffmpeg `-progress` key/value state.
#[derive(Debug, Clone, Default)]
pub struct FfmpegProgress {
    pub out_time_us: Option<i64>,
    pub out_time_ms: Option<f64>,
    pub frame: Option<u64>,
    pub fps: Option<f64>,
    pub speed: Option<String>,
    pub done: bool,
    pub raw: BTreeMap<String, String>,
}

impl FfmpegProgress {
    pub fn out_time_s(&self) -> Option<f64> {
        self.out_time_us.map(|us| us as f64 / 1_000_000.0)
    }
}

/// Parse one `key=value` line from ffmpeg's `-progress` output.
///
/// Returns `true` when the line updated a known field. Unknown keys are kept
/// in [`FfmpegProgress::raw`].
pub fn parse_progress_line(line: &str, state: &mut FfmpegProgress) -> bool {
    let line = line.trim();
    let Some((key, value)) = line.split_once('=') else {
        return false;
    };
    let key = key.trim();
    let value = value.trim();
    let known = match key {
        "out_time_us" => {
            if let Ok(parsed) = value.parse::<i64>() {
                state.out_time_us = Some(parsed);
            }
            true
        }
        "out_time_ms" => {
            if let Ok(parsed) = value.parse::<f64>() {
                state.out_time_ms = Some(parsed);
            }
            true
        }
        "frame" => {
            if let Ok(parsed) = value.parse::<u64>() {
                state.frame = Some(parsed);
            }
            true
        }
        "fps" => {
            if let Ok(parsed) = value.parse::<f64>() {
                state.fps = Some(parsed);
            }
            true
        }
        "speed" => {
            state.speed = Some(value.to_string());
            true
        }
        "progress" => {
            state.done = value == "end";
            true
        }
        _ => false,
    };
    state.raw.insert(key.to_string(), value.to_string());
    known
}

fn tail_chars(text: &str, max_chars: usize) -> &str {
    if text.chars().count() <= max_chars {
        return text;
    }
    let skip = text.chars().count() - max_chars;
    let byte_index = text
        .char_indices()
        .nth(skip)
        .map(|(index, _)| index)
        .unwrap_or(0);
    &text[byte_index..]
}

fn tool_file_names(tool: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![format!("{tool}.exe")]
    }
    #[cfg(not(windows))]
    {
        vec![tool.to_string()]
    }
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

fn find_in_directory(directory: &Path, tool: &str) -> Option<PathBuf> {
    for name in tool_file_names(tool) {
        let candidate = directory.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Search a managed `components/ffmpeg` tree for a tool executable.
///
/// The newest-looking directory name wins when several versions are present.
pub fn find_managed_tool(components_dir: &Path, tool: &str) -> Option<PathBuf> {
    let root = components_dir.join("ffmpeg");
    if !root.is_dir() {
        return None;
    }
    let names = tool_file_names(tool);
    let mut found = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                if depth < 5 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(OsStr::to_str) else {
                continue;
            };
            if names.iter().any(|candidate| candidate == name) {
                found.push(path);
            }
        }
    }
    found.sort();
    found.pop()
}

fn default_components_dir() -> Option<PathBuf> {
    if let Ok(raw) = env::var(config::DATA_DIR_ENV) {
        if !raw.trim().is_empty() {
            return Some(PathBuf::from(raw.trim()).join("components"));
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            let candidate = parent.join("data").join("components");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            if !local.trim().is_empty() {
                let candidate = PathBuf::from(local)
                    .join("ExtendedRadios")
                    .join("components");
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            let candidate = PathBuf::from(xdg)
                .join("extended-radios")
                .join("components");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            let candidate = PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("extended-radios")
                .join("components");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Pure locator used by [`MediaTools::resolve`] and unit tests.
///
/// `explicit` and `env_value` are strict overrides: when set to a missing
/// file they return a clear error instead of silently falling through.
pub fn locate_tool(
    tool: &str,
    explicit: Option<&Path>,
    env_value: Option<&str>,
    components_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Result<PathBuf> {
    if let Some(path) = explicit {
        if !path.as_os_str().is_empty() {
            if is_executable_file(path) {
                return Ok(path.to_path_buf());
            }
            bail!("configured {tool} path not found: {}", path.display());
        }
    }
    if let Some(raw) = env_value {
        let raw = raw.trim();
        if !raw.is_empty() {
            let path = PathBuf::from(raw);
            if is_executable_file(&path) {
                return Ok(path);
            }
            bail!(
                "{tool} override points to a missing file: {}",
                path.display()
            );
        }
    }
    if let Some(dir) = components_dir {
        if let Some(path) = find_managed_tool(dir, tool) {
            return Ok(path);
        }
    }
    if let Some(paths) = path_var {
        for dir in env::split_paths(paths) {
            if let Some(path) = find_in_directory(&dir, tool) {
                return Ok(path);
            }
        }
    }
    let env_name = if tool == "ffmpeg" {
        "FFMPEG_PATH"
    } else {
        "FFPROBE_PATH"
    };
    bail!(
        "{tool} not found; set {env_name}, install it in the managed components folder, or add it to PATH"
    )
}

impl MediaTools {
    /// Resolve both executables, honoring explicit options, environment
    /// overrides (including a config-provided path), managed downloads, and
    /// finally `PATH`.
    pub fn resolve(options: &MediaOptions) -> Result<Self> {
        let components = options
            .components_dir
            .clone()
            .or_else(default_components_dir);
        let ffmpeg = locate_tool(
            "ffmpeg",
            options.ffmpeg.as_deref(),
            env::var("FFMPEG_PATH").ok().as_deref(),
            components.as_deref(),
            env::var_os("PATH").as_deref(),
        )?;
        let ffprobe = locate_tool(
            "ffprobe",
            options.ffprobe.as_deref(),
            env::var("FFPROBE_PATH").ok().as_deref(),
            components.as_deref(),
            env::var_os("PATH").as_deref(),
        )?;
        Ok(Self { ffmpeg, ffprobe })
    }

    /// Check that both executables can start and report a version string.
    pub fn probe_versions(&self) -> Result<(String, String)> {
        let ffmpeg = self.run_ffmpeg(["-version"], None, None)?;
        ffmpeg.require_success("ffmpeg version probe")?;
        let ffprobe = self.run_ffprobe(["-version"], None, None)?;
        ffprobe.require_success("ffprobe version probe")?;
        let first_line = |text: &str| text.lines().next().unwrap_or("").trim().to_string();
        Ok((
            first_line(&String::from_utf8_lossy(&ffmpeg.stdout)),
            first_line(&String::from_utf8_lossy(&ffprobe.stdout)),
        ))
    }

    /// Run ffprobe with an argument array (never a shell).
    pub fn run_ffprobe<I, S>(
        &self,
        args: I,
        cancel: Option<&CancelToken>,
        progress: Option<&mut dyn FnMut(FfmpegProgress)>,
    ) -> Result<CommandOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        run_process(&self.ffprobe, &args, cancel, progress)
    }

    /// Run ffmpeg with an argument array (never a shell).
    ///
    /// When `progress` is supplied, `-progress pipe:1` is prepended unless the
    /// caller already provided `-progress`; progress lines are parsed into
    /// [`FfmpegProgress`] and delivered to the callback. Without a callback,
    /// stdout is captured verbatim (needed for PCM decoding).
    pub fn run_ffmpeg<I, S>(
        &self,
        args: I,
        cancel: Option<&CancelToken>,
        progress: Option<&mut dyn FnMut(FfmpegProgress)>,
    ) -> Result<CommandOutput>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        let parse_progress = progress.is_some();
        if parse_progress && !args.iter().any(|arg| arg == OsStr::new("-progress")) {
            let mut prefixed = Vec::with_capacity(args.len() + 2);
            prefixed.push(OsString::from("-progress"));
            prefixed.push(OsString::from("pipe:1"));
            prefixed.extend(args);
            args = prefixed;
        }
        run_process(&self.ffmpeg, &args, cancel, progress)
    }

    /// Probe container duration in seconds.
    pub fn probe_duration(&self, path: &Path) -> Result<f64> {
        probe_duration(self, path)
    }

    /// Probe container format tags with lowercased keys.
    pub fn probe_tags(&self, path: &Path) -> Result<BTreeMap<String, String>> {
        probe_tags(self, path)
    }

    /// Best-effort tag probe (empty map on failure), matching the Python
    /// helper used by the prepare pipeline.
    pub fn probe_tags_lossy(&self, path: &Path) -> BTreeMap<String, String> {
        self.probe_tags(path).unwrap_or_default()
    }

    /// Decode any ffmpeg-supported file to mono little-endian f32 samples.
    pub fn decode_mono_f32(
        &self,
        path: &Path,
        sample_rate: u32,
        cancel: Option<&CancelToken>,
    ) -> Result<Vec<f32>> {
        let args = vec![
            OsString::from("-v"),
            OsString::from("error"),
            OsString::from("-i"),
            path.as_os_str().to_os_string(),
            OsString::from("-map"),
            OsString::from("0:a:0"),
            OsString::from("-ac"),
            OsString::from("1"),
            OsString::from("-ar"),
            OsString::from(sample_rate.to_string()),
            OsString::from("-f"),
            OsString::from("f32le"),
            OsString::from("-"),
        ];
        let output = self.run_ffmpeg(args, cancel, None)?;
        if !output.success() {
            let detail = output.stderr.trim();
            if detail.is_empty() {
                bail!(
                    "ffmpeg could not decode {}: exit status {}",
                    path.display(),
                    output.status
                );
            }
            bail!("ffmpeg could not decode {}: {detail}", path.display());
        }
        let samples: Vec<f32> = output
            .stdout
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        if samples.is_empty() {
            bail!("ffmpeg decoded no audio from {}", path.display());
        }
        Ok(samples)
    }
}

/// Prevent a spawned console tool from opening a console window on Windows.
/// This is a no-op on other platforms.
pub fn hide_console_window(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

fn run_process(
    program: &Path,
    args: &[OsString],
    cancel: Option<&CancelToken>,
    progress: Option<&mut dyn FnMut(FfmpegProgress)>,
) -> Result<CommandOutput> {
    if let Some(token) = cancel {
        if token.is_cancelled() {
            return Err(cancelled_error());
        }
    }

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start {}", program.display()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("cannot capture stdout from {}", program.display()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("cannot capture stderr from {}", program.display()))?;

    let parse_progress = progress.is_some();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let stdout_handle = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        if parse_progress {
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(line.clone()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        } else {
            let mut data = Vec::new();
            let _ = reader.read_to_end(&mut data);
            let _ = tx.send(data);
        }
    });
    let stderr_handle = thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut data = Vec::new();
        let _ = reader.read_to_end(&mut data);
        data
    });

    let mut progress = progress;
    let mut progress_state = FfmpegProgress::default();
    let mut stdout_acc: Vec<u8> = Vec::new();
    let mut raw_stdout: Option<Vec<u8>> = None;

    let handle_chunk = |chunk: Vec<u8>,
                        progress: &mut Option<&mut dyn FnMut(FfmpegProgress)>,
                        state: &mut FfmpegProgress,
                        acc: &mut Vec<u8>|
     -> Result<()> {
        if parse_progress {
            acc.extend_from_slice(&chunk);
            let text = String::from_utf8_lossy(&chunk);
            parse_progress_line(text.trim_end_matches(['\r', '\n']), state);
            if let Some(callback) = progress.as_mut() {
                (**callback)(state.clone());
            }
        } else {
            *acc = chunk;
        }
        Ok(())
    };

    let status = loop {
        while let Ok(chunk) = rx.try_recv() {
            if parse_progress {
                handle_chunk(chunk, &mut progress, &mut progress_state, &mut stdout_acc)?;
            } else {
                raw_stdout = Some(chunk);
            }
        }
        if let Some(token) = cancel {
            if token.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(cancelled_error());
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err).context("waiting for media process");
            }
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => {
                if parse_progress {
                    handle_chunk(chunk, &mut progress, &mut progress_state, &mut stdout_acc)?;
                } else {
                    raw_stdout = Some(chunk);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let _ = stdout_handle.join();
    while let Ok(chunk) = rx.try_recv() {
        if parse_progress {
            handle_chunk(chunk, &mut progress, &mut progress_state, &mut stdout_acc)?;
        } else {
            raw_stdout = Some(chunk);
        }
    }
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
    let stdout = if parse_progress {
        stdout_acc
    } else {
        raw_stdout.unwrap_or_default()
    };
    Ok(CommandOutput {
        status,
        stdout,
        stderr,
    })
}

/// Probe container duration in seconds using ffprobe.
pub fn probe_duration(tools: &MediaTools, path: &Path) -> Result<f64> {
    let args = vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-show_entries"),
        OsString::from("format=duration"),
        OsString::from("-of"),
        OsString::from("default=nw=1:nk=1"),
        path.as_os_str().to_os_string(),
    ];
    let output = tools.run_ffprobe(args, None, None)?;
    if !output.success() {
        let detail = output.stderr.trim();
        if detail.is_empty() {
            bail!(
                "cannot read duration of {}: exit status {}",
                path.display(),
                output.status
            );
        }
        bail!("cannot read duration of {}: {detail}", path.display());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let raw = text.trim();
    raw.parse::<f64>()
        .with_context(|| format!("bad duration {raw:?} for {}", path.display()))
}

/// Probe format tags with lowercased keys using ffprobe.
pub fn probe_tags(tools: &MediaTools, path: &Path) -> Result<BTreeMap<String, String>> {
    let args = vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-show_entries"),
        OsString::from("format_tags"),
        OsString::from("-of"),
        OsString::from("json"),
        path.as_os_str().to_os_string(),
    ];
    let output = tools.run_ffprobe(args, None, None)?;
    if !output.success() {
        let detail = output.stderr.trim();
        bail!("cannot read tags of {}: {detail}", path.display());
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("bad tag JSON for {}", path.display()))?;
    let mut tags = BTreeMap::new();
    let Some(tag_map) = value
        .get("format")
        .and_then(|format| format.get("tags"))
        .and_then(|tags| tags.as_object())
    else {
        return Ok(tags);
    };
    for (key, value) in tag_map {
        let text = match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        tags.insert(key.to_lowercase(), text);
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn progress_lines_update_state() {
        let mut state = FfmpegProgress::default();
        assert!(parse_progress_line("out_time_us=1536000\n", &mut state));
        assert_eq!(state.out_time_us, Some(1_536_000));
        assert_eq!(state.out_time_s(), Some(1.536));
        assert!(parse_progress_line("frame=42", &mut state));
        assert_eq!(state.frame, Some(42));
        assert!(parse_progress_line("progress=end", &mut state));
        assert!(state.done);
        assert!(!parse_progress_line("not a key value", &mut state));
        assert_eq!(state.raw.get("progress").map(String::as_str), Some("end"));
    }

    #[test]
    fn locate_tool_prefers_explicit_env_managed_then_path() {
        let dir = temp_dir();
        let managed_components = dir.path().join("components");
        let managed = managed_components.join("ffmpeg").join("8.0").join("bin");
        fs::create_dir_all(&managed).unwrap();
        let managed_tool = managed.join(tool_file_names("ffmpeg")[0].clone());
        fs::write(&managed_tool, b"managed").unwrap();

        let path_dir = dir.path().join("path-bin");
        fs::create_dir_all(&path_dir).unwrap();
        let path_tool = path_dir.join(tool_file_names("ffmpeg")[0].clone());
        fs::write(&path_tool, b"path").unwrap();
        let path_var = env::join_paths([&path_dir]).unwrap();

        // Managed wins over PATH.
        let found = locate_tool(
            "ffmpeg",
            None,
            None,
            Some(&managed_components),
            Some(&path_var),
        )
        .unwrap();
        assert_eq!(found, managed_tool);

        // Explicit wins over managed.
        let explicit = dir.path().join("custom-ffmpeg");
        fs::write(&explicit, b"explicit").unwrap();
        let found = locate_tool(
            "ffmpeg",
            Some(&explicit),
            None,
            Some(&managed_components),
            Some(&path_var),
        )
        .unwrap();
        assert_eq!(found, explicit);

        // Env override wins over managed.
        let env_tool = dir.path().join("env-ffmpeg");
        fs::write(&env_tool, b"env").unwrap();
        let found = locate_tool(
            "ffmpeg",
            None,
            Some(env_tool.to_string_lossy().as_ref()),
            Some(&managed_components),
            Some(&path_var),
        )
        .unwrap();
        assert_eq!(found, env_tool);

        // PATH fallback when no managed component exists.
        let empty_components = dir.path().join("empty-components");
        fs::create_dir_all(&empty_components).unwrap();
        let found = locate_tool(
            "ffmpeg",
            None,
            None,
            Some(&empty_components),
            Some(&path_var),
        )
        .unwrap();
        assert_eq!(found, path_tool);
    }

    #[test]
    fn locate_tool_reports_missing_and_invalid_overrides() {
        let dir = temp_dir();
        let missing = dir.path().join("missing");
        let err = locate_tool("ffprobe", None, None, None, None).unwrap_err();
        assert!(err.to_string().contains("ffprobe not found"));
        let err = locate_tool("ffmpeg", Some(&missing), None, None, None).unwrap_err();
        assert!(err.to_string().contains("configured ffmpeg path not found"));
        let err = locate_tool(
            "ffmpeg",
            None,
            Some(missing.to_string_lossy().as_ref()),
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("missing file"));
    }

    #[test]
    fn managed_search_handles_nested_version_dirs() {
        let dir = temp_dir();
        let components = dir.path().join("components");
        let old = components.join("ffmpeg").join("6.0").join("bin");
        let new = components.join("ffmpeg").join("8.0.1").join("bin");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        let name = tool_file_names("ffprobe")[0].clone();
        fs::write(old.join(&name), b"old").unwrap();
        let newest = new.join(&name);
        fs::write(&newest, b"new").unwrap();
        assert_eq!(find_managed_tool(&components, "ffprobe"), Some(newest));
    }

    #[test]
    fn cancel_token_is_shared_with_children() {
        let token = CancelToken::new();
        let child = token.child();
        assert!(!child.is_cancelled());
        child.cancel();
        assert!(token.is_cancelled());
        assert!(is_cancelled_error(&cancelled_error()));
    }
}
