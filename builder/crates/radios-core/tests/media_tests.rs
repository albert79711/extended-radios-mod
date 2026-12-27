mod support;

use radios_core::media::{
    CancelToken, FfmpegProgress, MediaOptions, MediaTools, is_cancelled_error,
};

#[test]
fn media_probe_decode_and_progress_on_generated_wav() {
    let tools = match MediaTools::resolve(&MediaOptions::default()) {
        Ok(tools) => tools,
        Err(_) => {
            eprintln!("skipping media smoke: ffmpeg/ffprobe not available");
            return;
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("probe.wav");
    support::write_click_wav(&wav, 1.5, 120.0).unwrap();

    let duration = tools.probe_duration(&wav).unwrap();
    assert!((duration - 1.5).abs() < 0.05, "duration was {duration}");
    let tags = tools.probe_tags(&wav).unwrap();
    assert!(tags.is_empty());

    let samples = tools.decode_mono_f32(&wav, 22_050, None).unwrap();
    let expected = (1.5 * 22_050.0) as usize;
    assert!(
        (samples.len() as isize - expected as isize).abs() <= 2,
        "decoded {} samples, expected ~{expected}",
        samples.len()
    );
    assert!(samples.iter().any(|sample| sample.abs() > 0.01));

    let mut progress_events = 0usize;
    let mut saw_time = false;
    let output = {
        let mut callback = |progress: FfmpegProgress| {
            progress_events += 1;
            if progress.out_time_us.is_some() {
                saw_time = true;
            }
        };
        tools
            .run_ffmpeg(
                [
                    "-hide_banner",
                    "-v",
                    "error",
                    "-i",
                    wav.to_str().unwrap(),
                    "-f",
                    "null",
                    "-",
                ],
                None,
                Some(&mut callback),
            )
            .unwrap()
    };
    assert!(output.success(), "stderr: {}", output.stderr);
    assert!(progress_events > 0);
    assert!(saw_time);

    let token = CancelToken::new();
    token.cancel();
    let err = tools
        .decode_mono_f32(&wav, 22_050, Some(&token))
        .unwrap_err();
    assert!(is_cancelled_error(&err));
}
