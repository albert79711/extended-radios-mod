use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Write a small deterministic 16-bit mono PCM WAV with a periodic kick/click
/// pattern so analysis has clear onsets and tempo.
pub fn write_click_wav(path: &Path, seconds: f64, bpm: f64) -> std::io::Result<()> {
    let sample_rate = 44_100u32;
    let samples = (seconds * sample_rate as f64).round() as usize;
    let data_bytes = (samples * 2) as u32;
    let mut file = File::create(path)?;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data_bytes).to_le_bytes())?;
    file.write_all(b"WAVE")?;
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&(sample_rate * 2).to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_bytes.to_le_bytes())?;

    let beat_period = 60.0 / bpm;
    let mut noise_state = 0x1234_5678u32;
    let mut bytes = Vec::with_capacity(samples * 2);
    for index in 0..samples {
        let t = index as f64 / sample_rate as f64;
        let beat_phase = (t / beat_period).fract();
        let envelope = (-beat_phase * 18.0).exp();
        let kick = (2.0 * std::f64::consts::PI * 62.0 * t).sin() * envelope * 0.55;
        let click = if beat_phase < 0.035 {
            (1.0 - beat_phase / 0.035) * (2.0 * std::f64::consts::PI * 1_700.0 * t).sin() * 0.28
        } else {
            0.0
        };
        let pad = (2.0 * std::f64::consts::PI * 220.0 * t).sin()
            * (0.5 + 0.5 * (2.0 * std::f64::consts::PI * 0.25 * t).sin())
            * 0.04
            + (2.0 * std::f64::consts::PI * 330.0 * t).sin() * 0.025;
        noise_state = noise_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let noise = ((noise_state >> 8) as f64 / 16_777_216.0 - 0.5) * 0.012;
        let sample = (kick + click + pad + noise).clamp(-1.0, 1.0) * 0.85;
        let pcm = (sample * 32767.0).round() as i16;
        bytes.extend_from_slice(&pcm.to_le_bytes());
    }
    file.write_all(&bytes)?;
    Ok(())
}
