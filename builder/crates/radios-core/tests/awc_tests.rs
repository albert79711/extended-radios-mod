mod fixtures;

use radios_core::awc::{
    self, AwcEncodeOptions, MusicAwcOptions, SongMarkerOptions, TAG_BEAT, TAG_INTRO,
    TAG_OUTRO, TAG_TRACKID,
};

fn parse_markers(bytes: &[u8]) -> Vec<(u32, f32, u32, u32)> {
    bytes
        .chunks_exact(16)
        .map(|chunk| {
            (
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                f32::from_bits(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]])),
                u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]),
                u32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]),
            )
        })
        .collect()
}

#[test]
fn joaat_marker_tags() {
    assert_eq!(TAG_TRACKID, 0xA6D9_3246);
    assert_eq!(TAG_BEAT, 0xE89A_E78C);
    assert_eq!(TAG_INTRO, 0xDA8F_5F53);
    assert_eq!(TAG_OUTRO, 0x5D40_B28D);
    assert_eq!(awc::joaat("TRACKID"), TAG_TRACKID);
}

#[test]
fn song_markers_layout() {
    let energy = vec![("LOW".to_string(), 0u32), ("HIGH".to_string(), 24_000u32)];
    let beat_sections = vec![(0u32, 4u32)];
    let dj = vec![12_000u32];
    let markers = awc::song_markers(
        48_000,
        &SongMarkerOptions {
            track_id: Some(9_900_001),
            intro_frames: 100,
            outro_frames: Some(47_000),
            energy: &energy,
            beats: &[],
            beat_sections: &beat_sections,
            dj: &dj,
        },
    )
    .unwrap();
    let records = parse_markers(&markers);
    assert_eq!(records.len(), 7);
    let positions: Vec<u32> = records.iter().map(|record| record.2).collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted);
    let beats: Vec<_> = records
        .iter()
        .filter(|record| record.0 == TAG_BEAT)
        .collect();
    assert_eq!(beats.len(), 1);
    assert_eq!(beats[0].1, 4.0);
    assert_eq!(beats[0].2, 0);
    let track: Vec<_> = records
        .iter()
        .filter(|record| record.0 == TAG_TRACKID)
        .collect();
    assert_eq!(track[0].1, 9_900_001.0);
    assert!(awc::song_markers(
        48_000,
        &SongMarkerOptions {
            energy: &[("LOUD".to_string(), 0)],
            ..Default::default()
        },
    )
    .is_err());
}

#[test]
fn packet_frames_cases() {
    assert_eq!(awc::packet_frames(b""), 0);
    assert_eq!(awc::packet_frames(b"\x00"), 480);
    assert_eq!(awc::packet_frames(b"\xf8"), 960);
    assert_eq!(awc::packet_frames(b"\x03\x05"), 2400);
}

#[test]
fn awc_roundtrip_payload_order_and_info() {
    let packets = vec![
        b"\xf8".iter().chain(&[0u8; 9]).copied().collect::<Vec<_>>(),
        b"\xf8".iter().chain(&[0u8; 11]).copied().collect::<Vec<_>>(),
    ];
    let energy = vec![("LOW".to_string(), 0u32)];
    let sections = vec![(0u32, 4u32)];
    let markers = awc::song_markers(
        1920,
        &SongMarkerOptions {
            track_id: Some(123),
            energy: &energy,
            beat_sections: &sections,
            ..Default::default()
        },
    )
    .unwrap();
    let blob = awc::build_music_awc(
        "testsong",
        &packets,
        2,
        &MusicAwcOptions {
            markers: markers.clone(),
            extra: vec![0x11, 0x22, 0x33],
            ..Default::default()
        },
    )
    .unwrap();
    let stock = awc::read_stock_awc(&blob).unwrap();
    assert_eq!(stock.channels, 2);
    assert_eq!(stock.packets, packets);
    assert_eq!(stock.markers, markers);
    assert_eq!(stock.extra, vec![0x11, 0x22, 0x33]);

    let flags = u32::from_le_bytes(blob[4..8].try_into().unwrap());
    let streams = u32::from_le_bytes(blob[8..12].try_into().unwrap()) as usize;
    let mut pos = 16 + if flags & 0x40_0000 != 0 { 4 } else { 0 };
    if flags & 0x1_0000 != 0 {
        pos += 2 * streams;
    }
    if flags & 0x20_0000 != 0 {
        pos += 4 * (streams + 1);
    }
    let info_at = pos;
    pos += 4 * streams;
    let tag_count: usize = (0..streams)
        .map(|i| {
            u32::from_le_bytes(blob[info_at + 4 * i..info_at + 4 * i + 4].try_into().unwrap())
                as usize
                >> 29
        })
        .sum();
    let mut tags = std::collections::BTreeMap::new();
    for i in 0..tag_count {
        let word = u64::from_le_bytes(blob[pos + 8 * i..pos + 8 * i + 8].try_into().unwrap());
        let rel = (word & 0x0FFF_FFFF) as usize;
        let size = ((word >> 28) & 0x0FFF_FFFF) as usize;
        tags.insert((word >> 56) as u8, (rel, size));
    }
    assert!(tags[&awc::TAG_BLOCKS].0 < tags[&awc::TAG_DESCRIPTOR].0);
    assert!(tags[&awc::TAG_DESCRIPTOR].0 < tags[&awc::TAG_MARKERS].0);
    assert!(tags[&awc::TAG_MARKERS].0 < tags[&awc::TAG_DATA].0);
    assert!(tags[&awc::TAG_DATA].0 + tags[&awc::TAG_DATA].1 <= blob.len());

    let info = awc::parse_awc_info(&blob).unwrap();
    assert_eq!(info.bytes, blob.len());
    assert_eq!(info.channels, 1);
    assert_eq!(info.channel_id, awc::joaat("testsong") & 0x1FFF_FFFF);
    assert_eq!(info.rate, 48_000);
    assert_eq!(info.codec, 0x0B);
    assert_eq!(info.mode, 2);
    assert_eq!(info.samples, 3840);
    assert_eq!(info.markers.get("TRACKID"), Some(&1));
    assert_eq!(info.markers.get("BEAT"), Some(&1));
    assert_eq!(info.markers.get("LOW"), Some(&1));
    assert_eq!(info.markers.get("INTRO"), Some(&1));
    assert_eq!(info.markers.get("OUTRO"), Some(&1));
    assert_eq!(info.marker_bytes, markers);
    assert_eq!(info.data_bytes, tags[&awc::TAG_DATA].1);
}

#[test]
fn encode_awc_from_audio_ffmpeg_roundtrip() {
    if !fixtures::ffmpeg_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("tone.wav");
    fixtures::write_test_wav(&wav, 0.4);
    let options = AwcEncodeOptions {
        name: "testsong".to_string(),
        seconds: Some(0.4),
        bitrate: 120_000,
        vbr: false,
        extra: vec![0, 0, 0],
        descriptor_unknown: 0x11,
        track_id: Some(9_900_001),
        bpm: Some(120.0),
        beats_s: vec![],
        beat_sections: Some(vec![(0.0, 4)]),
        energy: vec![
            ("LOW".to_string(), 0.0),
            ("MEDIUM".to_string(), 0.1),
            ("HIGH".to_string(), 0.2),
        ],
        intro_s: Some(0.05),
        outro_s: Some(0.35),
        dj_s: vec![0.1],
        beat_offset_s: 0.0,
    };
    let (blob, duration) =
        awc::encode_awc_from_audio_with_duration(&wav, &options).unwrap();
    assert!((duration - 0.4).abs() < 1e-6);
    let info = awc::parse_awc_info(&blob).unwrap();
    assert_eq!(info.channels, 1);
    assert_eq!(info.mode, 2);
    assert_eq!(info.channel_id, awc::joaat("testsong") & 0x1FFF_FFFF);
    assert_eq!(info.samples, 38_400);
    assert_eq!(info.markers.get("TRACKID"), Some(&1));
    assert_eq!(info.markers.get("BEAT"), Some(&1));
    assert_eq!(info.markers.get("LOW"), Some(&1));
    let stock = awc::read_stock_awc(&blob).unwrap();
    assert_eq!(stock.channels, 2);
    assert_eq!(stock.packets.len(), 20);

    let direct = awc::encode_awc_from_audio(&wav, &options).unwrap();
    let info_direct = awc::parse_awc_info(&direct).unwrap();
    assert_eq!(info_direct.samples, info.samples);
    assert_eq!(info_direct.marker_bytes, info.marker_bytes);
}
