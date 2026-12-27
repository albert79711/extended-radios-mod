//! Build job events, stage reporting, cancellation reuse and log formatting.

use serde::{Deserialize, Serialize};

use crate::media::{CancelToken, is_cancelled_error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildStage {
    Plan,
    Prepare,
    Analyze,
    Encode,
    NativeMerge,
    Bundle,
    Done,
}

impl BuildStage {
    pub fn as_str(self) -> &'static str {
        match self {
            BuildStage::Plan => "plan",
            BuildStage::Prepare => "prepare",
            BuildStage::Analyze => "analyze",
            BuildStage::Encode => "encode",
            BuildStage::NativeMerge => "native_merge",
            BuildStage::Bundle => "bundle",
            BuildStage::Done => "done",
        }
    }
}

/// Event emitted by long-running build jobs for the CLI or desktop UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum BuildEvent {
    Stage {
        stage: BuildStage,
        message: Option<String>,
    },
    Progress {
        stage: BuildStage,
        current: usize,
        total: usize,
        song: Option<String>,
        percent: Option<f64>,
    },
    Log {
        stage: BuildStage,
        message: String,
    },
    Warning {
        stage: BuildStage,
        message: String,
        song: Option<String>,
    },
    Error {
        stage: BuildStage,
        message: String,
        song: Option<String>,
        fatal: bool,
    },
    Song {
        stage: BuildStage,
        station: Option<String>,
        song: String,
        status: String,
        message: Option<String>,
        index: usize,
        total: usize,
    },
    Finished {
        success: bool,
        cancelled: bool,
        #[serde(rename = "outDir")]
        out_dir: Option<String>,
        stations: usize,
        songs: usize,
        warnings: usize,
    },
}

impl BuildEvent {
    pub fn stage(stage: BuildStage) -> Self {
        BuildEvent::Stage {
            stage,
            message: None,
        }
    }

    pub fn stage_with(stage: BuildStage, message: impl Into<String>) -> Self {
        BuildEvent::Stage {
            stage,
            message: Some(message.into()),
        }
    }

    pub fn log(stage: BuildStage, message: impl Into<String>) -> Self {
        BuildEvent::Log {
            stage,
            message: message.into(),
        }
    }

    pub fn warning(stage: BuildStage, message: impl Into<String>, song: Option<String>) -> Self {
        BuildEvent::Warning {
            stage,
            message: message.into(),
            song,
        }
    }

    pub fn error(
        stage: BuildStage,
        message: impl Into<String>,
        song: Option<String>,
        fatal: bool,
    ) -> Self {
        BuildEvent::Error {
            stage,
            message: message.into(),
            song,
            fatal,
        }
    }

    pub fn progress(
        stage: BuildStage,
        current: usize,
        total: usize,
        song: Option<String>,
    ) -> Self {
        let percent = if total > 0 {
            Some((current as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
        } else {
            None
        };
        BuildEvent::Progress {
            stage,
            current,
            total,
            song,
            percent,
        }
    }

    pub fn song(
        stage: BuildStage,
        station: Option<String>,
        song: impl Into<String>,
        status: impl Into<String>,
        message: Option<String>,
        index: usize,
        total: usize,
    ) -> Self {
        BuildEvent::Song {
            stage,
            station,
            song: song.into(),
            status: status.into(),
            message,
            index,
            total,
        }
    }

    /// Human-readable single line for log files.
    pub fn line(&self) -> String {
        match self {
            BuildEvent::Stage { stage, message } => match message {
                Some(message) => format!("[stage:{}] {message}", stage.as_str()),
                None => format!("[stage:{}]", stage.as_str()),
            },
            BuildEvent::Progress {
                stage,
                current,
                total,
                song,
                percent,
            } => {
                let percent = percent
                    .map(|value| format!(" {value:.1}%"))
                    .unwrap_or_default();
                let song = song
                    .as_ref()
                    .map(|song| format!(" {song}"))
                    .unwrap_or_default();
                format!(
                    "[progress:{}] {current}/{total}{percent}{song}",
                    stage.as_str()
                )
            }
            BuildEvent::Log { stage, message } => {
                format!("[{}] {message}", stage.as_str())
            }
            BuildEvent::Warning {
                stage,
                message,
                song,
            } => match song {
                Some(song) => format!("[warning:{}] {song}: {message}", stage.as_str()),
                None => format!("[warning:{}] {message}", stage.as_str()),
            },
            BuildEvent::Error {
                stage,
                message,
                song,
                fatal,
            } => {
                let level = if *fatal { "error" } else { "song-error" };
                match song {
                    Some(song) => format!("[{level}:{}] {song}: {message}", stage.as_str()),
                    None => format!("[{level}:{}] {message}", stage.as_str()),
                }
            }
            BuildEvent::Song {
                stage,
                station,
                song,
                status,
                message,
                index,
                total,
            } => {
                let station = station
                    .as_ref()
                    .map(|station| format!("{station}/"))
                    .unwrap_or_default();
                let message = message
                    .as_ref()
                    .map(|message| format!(" ({message})"))
                    .unwrap_or_default();
                format!(
                    "[song:{}] [{index}/{total}] {station}{song}: {status}{message}",
                    stage.as_str()
                )
            }
            BuildEvent::Finished {
                success,
                cancelled,
                out_dir,
                stations,
                songs,
                warnings,
            } => format!(
                "[finished] success={success} cancelled={cancelled} stations={stations} songs={songs} warnings={warnings} out={}",
                out_dir.as_deref().unwrap_or("-")
            ),
        }
    }
}

/// Sink receiving [`BuildEvent`]s. Implemented for closures.
pub trait BuildEventSink: Send + Sync {
    fn emit(&self, event: BuildEvent);
}

impl<F> BuildEventSink for F
where
    F: Fn(BuildEvent) + Send + Sync,
{
    fn emit(&self, event: BuildEvent) {
        self(event);
    }
}

pub fn emit_event(sink: Option<&dyn BuildEventSink>, event: BuildEvent) {
    if let Some(sink) = sink {
        sink.emit(event);
    }
}

/// True when an error represents cooperative cancellation.
pub fn is_cancelled(err: &anyhow::Error) -> bool {
    is_cancelled_error(err)
}

/// Cancellation check helper for loops.
pub fn check_cancel(cancel: Option<&CancelToken>) -> anyhow::Result<()> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        Err(crate::media::cancelled_error())
    } else {
        Ok(())
    }
}
