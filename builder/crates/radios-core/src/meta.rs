//! Per-song metadata sidecar parsing and normalization.
//!
//! This is a direct port of the sidecar model used by the offline tools. The
//! sidecar is plain JSON; fields may be flat or nested under `markers`.

use std::fmt;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::json::{float_value, int_value, optional_int, py_repr, py_round, text, truthy};

pub const RATE: u32 = 48_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SongMeta {
    pub name: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: Option<i64>,
    pub bpm: Option<f64>,
    pub beats_s: Vec<f64>,
    pub beat_sections: Vec<(f64, u32)>,
    pub energy: Vec<(String, f64)>,
    pub intro_s: Option<f64>,
    pub outro_s: Option<f64>,
    pub dj_s: Vec<f64>,
    pub source: String,
    pub text_id: Option<i64>,
    pub stream_name_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SongMap {
    entries: Vec<(String, SongMeta)>,
}

impl SongMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(String, SongMeta)> {
        self.entries.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut (String, SongMeta)> {
        self.entries.iter_mut()
    }

    pub fn values(&self) -> impl Iterator<Item = &SongMeta> {
        self.entries.iter().map(|(_, song)| song)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    pub fn insert(&mut self, name: String, song: SongMeta) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(key, _)| *key == name) {
            *existing = song;
        } else {
            self.entries.push((name, song));
        }
    }

    /// Python dict-style lookup (exact key first).
    pub fn get_exact(&self, name: &str) -> Option<&SongMeta> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, song)| song)
    }

    /// Case-insensitive fallback lookup matching `radio_meta.get`.
    pub fn get(&self, name: &str) -> Option<&SongMeta> {
        if let Some(song) = self.get_exact(name) {
            return Some(song);
        }
        let lowered = name.to_lowercase();
        self.entries
            .iter()
            .find(|(key, _)| key.to_lowercase() == lowered)
            .map(|(_, song)| song)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.get_exact(name).is_some()
    }
}

impl IntoIterator for SongMap {
    type Item = (String, SongMeta);
    type IntoIter = std::vec::IntoIter<(String, SongMeta)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl<'a> IntoIterator for &'a SongMap {
    type Item = &'a (String, SongMeta);
    type IntoIter = std::slice::Iter<'a, (String, SongMeta)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

fn format_float_py(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// Uppercase, keep `A-Z0-9 _-.`, collapse separators, and cap the byte length.
pub fn ascii_label(value: &str, limit: usize, fallback: &str, spaces: bool) -> String {
    let mut chars = String::new();
    for ch in value.to_uppercase().chars() {
        if ch.is_ascii() && (ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_' | '-' | '.')) {
            chars.push(ch);
        } else {
            chars.push('_');
        }
    }
    let normalized = chars.replace('_', " ");
    let mut text = normalized
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(if spaces { " " } else { "_" });
    text = text
        .trim_matches(|c| matches!(c, ' ' | '_' | '-' | '.'))
        .to_string();
    if text.is_empty() {
        text = fallback.to_string();
    }
    while text.len() > limit {
        text.pop();
    }
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

fn artists(value: Option<&Value>, default: &str) -> Vec<String> {
    let items: Vec<String> = match value {
        None | Some(Value::Null) => vec![default.to_string()],
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| match value {
                Value::Null => "None".to_string(),
                other => crate::json::py_str(other),
            })
            .collect(),
        Some(other) => {
            let mut text = crate::json::py_str(other);
            for sep in [';', '/', '|'] {
                text = text.replace(sep, ",");
            }
            text.split(',').map(|part| part.to_string()).collect()
        }
    };
    let mut labels: Vec<String> = Vec::new();
    for item in items {
        let label = ascii_label(&item, 60, "UNKNOWN", true);
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    if labels.is_empty() {
        labels.push("UNKNOWN".to_string());
    }
    labels
}

fn is_none_empty_or_zero(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) if s.is_empty() => true,
        Some(Value::Number(n)) => n.as_f64().map(|v| v == 0.0).unwrap_or(false),
        Some(Value::Bool(false)) => true,
        _ => false,
    }
}

fn energy(value: Option<&Value>) -> Result<Vec<(String, f64)>> {
    if !truthy(value) {
        return Ok(Vec::new());
    }
    let Some(values) = value.and_then(Value::as_array) else {
        bail!("energy must be an array");
    };
    let mut events = Vec::new();
    for item in values {
        let (level, at) = match item {
            Value::Object(obj) => {
                let level_raw = if truthy(obj.get("level")) {
                    obj.get("level")
                } else {
                    obj.get("tag")
                };
                let level = text(level_raw, "LOW").to_uppercase();
                let at_raw = if obj.contains_key("at") {
                    obj.get("at")
                } else {
                    obj.get("position")
                };
                let at = if truthy(at_raw) {
                    float_value(at_raw.unwrap())?
                } else {
                    0.0
                };
                (level, at)
            }
            Value::Array(items) => {
                let Some(first) = items.first() else {
                    bail!("energy entry needs a level");
                };
                let level = text(Some(first), "LOW").to_uppercase();
                let at = if items.len() > 1 {
                    float_value(&items[1])?
                } else {
                    0.0
                };
                (level, at)
            }
            _ => bail!("energy entry must be a pair or object"),
        };
        if !matches!(level.as_str(), "LOW" | "MEDIUM" | "HIGH") {
            bail!("unknown energy level {}", py_repr(&Value::String(level)));
        }
        events.push((level, at.max(0.0)));
    }
    Ok(events)
}

fn beats(value: Option<&Value>, bpm: Option<f64>, duration_s: f64) -> Result<Vec<f64>> {
    if truthy(value) {
        let Some(values) = value.and_then(Value::as_array) else {
            bail!("beats must be an array");
        };
        let mut out = Vec::new();
        for item in values {
            let beat = float_value(item)?.max(0.0);
            if beat <= duration_s + 0.001 {
                out.push(beat);
            }
        }
        return Ok(out);
    }
    if let Some(bpm) = bpm {
        if bpm > 0.0 {
            let step = 60.0 / bpm;
            let count = (duration_s / step).floor() as i64 + 1;
            let mut out = Vec::new();
            for i in 0..count.max(0) {
                out.push(i as f64 * step);
            }
            return Ok(out);
        }
    }
    Ok(Vec::new())
}

fn seconds(value: Option<&Value>) -> Result<Option<f64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(v) => Ok(Some(float_value(v)?.max(0.0))),
    }
}

fn times(value: Option<&Value>) -> Result<Vec<f64>> {
    if !truthy(value) {
        return Ok(Vec::new());
    }
    let Some(values) = value.and_then(Value::as_array) else {
        bail!("dj must be an array");
    };
    let mut out = Vec::new();
    for item in values {
        out.push(float_value(item)?.max(0.0));
    }
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup_by(|a, b| *a == *b);
    Ok(out)
}

fn beat_sections(value: Option<&Value>) -> Result<Vec<(f64, u32)>> {
    if !truthy(value) {
        return Ok(Vec::new());
    }
    let Some(values) = value.and_then(Value::as_array) else {
        bail!("beat_sections must be an array");
    };
    let mut sections = Vec::new();
    for item in values {
        let (at, count) = match item {
            Value::Object(obj) => {
                let at_raw = if obj.contains_key("at") {
                    obj.get("at")
                } else {
                    obj.get("position")
                };
                let at = if truthy(at_raw) {
                    float_value(at_raw.unwrap())?
                } else {
                    0.0
                };
                let beats_raw = if obj.contains_key("beats") {
                    obj.get("beats")
                } else {
                    obj.get("count")
                };
                let count = if truthy(beats_raw) {
                    int_value(beats_raw.unwrap())?
                } else {
                    0
                };
                (at, count)
            }
            Value::Array(items) => {
                if items.len() < 2 {
                    bail!("beat section needs at and beats");
                }
                (float_value(&items[0])?, int_value(&items[1])?)
            }
            _ => bail!("beat section must be a pair or object"),
        };
        if count <= 0 {
            bail!(
                "beat section at {} needs at least one beat",
                format_float_py(at)
            );
        }
        sections.push((at.max(0.0), count as u32));
    }
    sections.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(sections)
}

impl SongMeta {
    pub fn from_value(entry: &Value, defaults: &Map<String, Value>) -> Result<SongMeta> {
        let Some(obj) = entry.as_object() else {
            bail!("each `songs` entry must be an object");
        };
        let name_raw = if truthy(obj.get("name")) {
            obj.get("name")
        } else {
            obj.get("leaf")
        };
        let name = text(name_raw, "");
        if name.is_empty() {
            bail!("each song needs a non-empty `name`");
        }
        let title = text(obj.get("title"), &name);
        let artists_value = if obj.contains_key("artists") {
            obj.get("artists")
        } else {
            obj.get("artist")
        };
        let default_artist = text(defaults.get("artist"), "Unknown");
        let artists = artists(artists_value, &default_artist);
        let default_album = text(defaults.get("album"), "");
        let album = text(obj.get("album"), &default_album);

        let mut duration_ms: Option<i64> = match obj.get("duration_ms") {
            None | Some(Value::Null) => None,
            Some(value) => Some(int_value(value)?),
        };
        if duration_ms.is_none() {
            if let Some(duration_s) = obj.get("duration_s") {
                if !duration_s.is_null() {
                    duration_ms = Some(py_round(float_value(duration_s)? * 1000.0) as i64);
                }
            }
        }

        let empty_markers = Map::new();
        let markers: &Map<String, Value> = match obj.get("markers") {
            Some(Value::Object(map)) => map,
            Some(Value::Null) | None => &empty_markers,
            Some(v) if !truthy(Some(v)) => &empty_markers,
            Some(_) => bail!("`markers` must be a JSON object"),
        };

        let bpm_raw = if obj.contains_key("bpm") {
            obj.get("bpm")
        } else {
            markers.get("bpm")
        };
        let bpm = if is_none_empty_or_zero(bpm_raw) {
            None
        } else {
            Some(float_value(bpm_raw.unwrap())?)
        };

        let duration_s = (duration_ms.unwrap_or(0) as f64) / 1000.0;
        let beats_raw = if obj.contains_key("beats") {
            obj.get("beats")
        } else {
            markers.get("beats")
        };
        let beats_s = beats(beats_raw, bpm, duration_s)?;

        let sections_raw = if obj.contains_key("beat_sections") {
            obj.get("beat_sections")
        } else {
            markers.get("beat_sections")
        };
        let beat_sections = beat_sections(sections_raw)?;

        let energy_raw = if obj.contains_key("energy") {
            obj.get("energy")
        } else {
            markers.get("energy")
        };
        let energy = energy(energy_raw)?;

        let intro_s = seconds(if obj.contains_key("intro") {
            obj.get("intro")
        } else {
            markers.get("intro")
        })?;
        let outro_s = seconds(if obj.contains_key("outro") {
            obj.get("outro")
        } else {
            markers.get("outro")
        })?;
        let dj_s = times(if obj.contains_key("dj") {
            obj.get("dj")
        } else {
            markers.get("dj")
        })?;

        let text_id = optional_int(obj.get("text_id"))?;
        let stream_name_id = optional_int(obj.get("stream_name_id"))?;
        Ok(SongMeta {
            name,
            title,
            artists,
            album,
            duration_ms,
            bpm,
            beats_s,
            beat_sections,
            energy,
            intro_s,
            outro_s,
            dj_s,
            source: text(obj.get("source"), ""),
            text_id,
            stream_name_id,
        })
    }

    pub fn bank_name(&self) -> String {
        let source = if self.title.is_empty() {
            &self.name
        } else {
            &self.title
        };
        let fallback = self.name.to_uppercase();
        ascii_label(source, 63, &fallback, false)
    }

    pub fn tag_names(&self) -> Vec<String> {
        if self.artists.is_empty() {
            vec!["UNKNOWN".to_string()]
        } else {
            self.artists.clone()
        }
    }

    fn limit_frames(&self, duration_s: Option<f64>) -> u32 {
        let limit = duration_s.unwrap_or_else(|| (self.duration_ms.unwrap_or(0) as f64) / 1000.0);
        py_round(limit * RATE as f64).max(0.0) as u32
    }

    pub fn beat_frames(&self, duration_s: Option<f64>) -> Vec<u32> {
        let limit = self.limit_frames(duration_s);
        self.beats_s
            .iter()
            .map(|t| (py_round(t * RATE as f64).max(0.0) as u32).min(limit))
            .collect()
    }

    pub fn energy_frames(&self, duration_s: Option<f64>) -> Vec<(String, u32)> {
        let limit = self.limit_frames(duration_s);
        self.energy
            .iter()
            .map(|(level, at)| {
                (
                    level.clone(),
                    (py_round(at * RATE as f64).max(0.0) as u32).min(limit),
                )
            })
            .collect()
    }

    pub fn intro_frame(&self, duration_s: Option<f64>) -> u32 {
        let Some(intro) = self.intro_s else {
            return 24_000;
        };
        let limit = self.limit_frames(duration_s);
        (py_round(intro * RATE as f64).max(0.0) as u32).min(limit)
    }

    pub fn outro_frame(&self, duration_s: Option<f64>) -> Option<u32> {
        let outro = self.outro_s?;
        let limit = self.limit_frames(duration_s);
        Some((py_round(outro * RATE as f64).max(0.0) as u32).min(limit))
    }

    pub fn dj_frames(&self, duration_s: Option<f64>) -> Vec<u32> {
        let limit = self.limit_frames(duration_s);
        self.dj_s
            .iter()
            .map(|at| (py_round(at * RATE as f64).max(0.0) as u32).min(limit))
            .collect()
    }
}

/// Return native-shaped sparse `(start_seconds, beat_count)` sections.
pub fn beat_sections_seconds(song: &SongMeta, duration_s: f64) -> Vec<(f64, u32)> {
    let duration_s = duration_s.max(0.0);
    if !song.beat_sections.is_empty() {
        let mut sections: Vec<(f64, u32)> = song
            .beat_sections
            .iter()
            .map(|(at, beats)| (at.max(0.0).min(duration_s), *beats))
            .collect();
        sections.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(last) = sections.last().copied() {
            if let Some(bpm) = song.bpm {
                if bpm > 0.0 {
                    let step = 60.0 / bpm;
                    let tail = last.0 + last.1 as f64 * step;
                    if last.0 + 1e-6 < tail && tail <= duration_s + 0.001 {
                        sections.push((tail, 1));
                    }
                }
            }
        }
        return sections;
    }
    if !song.beats_s.is_empty() {
        let beats: Vec<f64> = song
            .beats_s
            .iter()
            .copied()
            .filter(|t| *t >= 0.0 && *t <= duration_s + 0.001)
            .collect();
        let mut sections = Vec::new();
        let mut index = 0usize;
        while index < beats.len() {
            let stop = (index + 64).min(beats.len());
            let count = stop - index;
            if count == 0 {
                break;
            }
            sections.push((beats[index], count as u32));
            index = stop;
        }
        if !sections.is_empty() && beats.len() >= 2 {
            let mut intervals: Vec<f64> = (beats.len().saturating_sub(10)..beats.len() - 1)
                .filter_map(|i| {
                    if beats[i + 1] > beats[i] {
                        Some(beats[i + 1] - beats[i])
                    } else {
                        None
                    }
                })
                .collect();
            if !intervals.is_empty() {
                intervals.sort_by(|a, b| a.total_cmp(b));
                let step = intervals[intervals.len() / 2];
                let last = *sections.last().unwrap();
                let tail = last.0 + last.1 as f64 * step;
                if last.0 + 1e-6 < tail && tail <= duration_s + 0.001 {
                    sections.push((tail, 1));
                }
            }
        }
        return sections;
    }
    let bpm = match song.bpm {
        Some(bpm) if bpm > 0.0 => bpm,
        _ => 120.0,
    };
    let step = 60.0 / bpm;
    let total_beats = ((duration_s / step + 1e-9).floor() as i64).max(1) as u32;
    let mut sections = Vec::new();
    let mut beat = 0u32;
    while beat < total_beats {
        let count = (total_beats - beat).min(64);
        sections.push((beat as f64 * step, count));
        beat += count;
    }
    let end = total_beats as f64 * step;
    if let Some(last) = sections.last().copied() {
        let limit = end.min(duration_s + 0.001);
        if last.0 + 1e-6 < limit {
            sections.push((end.min(duration_s), 1));
        }
    }
    sections
}

pub fn load(path: &Path) -> Result<SongMap> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("cannot read metadata {}", path.display()))?;
    let data: Value = serde_json::from_str(&raw)
        .with_context(|| format!("cannot parse metadata {}", path.display()))?;
    let Some(object) = data.as_object() else {
        bail!("metadata sidecar must contain a JSON object");
    };
    let empty_defaults = Map::new();
    let defaults = match object.get("defaults") {
        None | Some(Value::Null) => &empty_defaults,
        Some(Value::Object(map)) => map,
        Some(v) if !truthy(Some(v)) => &empty_defaults,
        Some(_) => bail!("`defaults` must be a JSON object"),
    };
    let songs = match object.get("songs") {
        Some(Value::Array(songs)) if !songs.is_empty() => songs,
        _ => bail!("metadata sidecar needs a non-empty `songs` array"),
    };
    let mut out = SongMap::new();
    for entry in songs {
        if !entry.is_object() {
            bail!("each `songs` entry must be an object");
        }
        let song = SongMeta::from_value(entry, defaults)?;
        if out.contains_key(&song.name) {
            bail!(
                "duplicate song name {}",
                py_repr(&Value::String(song.name.clone()))
            );
        }
        out.insert(song.name.clone(), song);
    }
    Ok(out)
}

pub fn get<'a>(songs: &'a SongMap, name: &str) -> Result<&'a SongMeta> {
    songs.get(name).ok_or_else(|| {
        anyhow!(
            "no metadata entry for {}",
            py_repr(&Value::String(name.to_string()))
        )
    })
}

pub fn template() -> Value {
    serde_json::json!({
        "version": 1,
        "station": "0x89290e4e",
        "defaults": {"artist": "Unknown", "album": ""},
        "songs": [
            {
                "name": "song1",
                "title": "Cooties (Remix)",
                "artist": "Real Dimez, Sexyy Red",
                "album": "",
                "duration_ms": 169220,
                "bpm": 120.0,
                "beat_sections": [{"at": 0.0, "beats": 64}],
                "energy": [["LOW", 0.0], ["MEDIUM", 60.0], ["HIGH", 120.0]],
                "intro": 0.5,
                "outro": 169.0,
                "dj": [12.0, 64.0],
                "source": "track.mp3"
            }
        ]
    })
}

impl fmt::Display for SongMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: bank={} tags={:?} duration={:?} bpm={:?} beats={} energy={:?} intro={:?} outro={:?} dj={}",
            self.name,
            self.bank_name(),
            self.tag_names(),
            self.duration_ms,
            self.bpm,
            self.beats_s.len(),
            self.energy,
            self.intro_s,
            self.outro_s,
            self.dj_s.len()
        )
    }
}
