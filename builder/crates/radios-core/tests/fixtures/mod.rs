#![allow(dead_code)]

use std::fs;
use std::path::Path;

use radios_core::native::resource::joaat;

pub const GROUP_KEY: u32 = 0x2BE4_2A81;
pub const PROVIDER_KEY: u32 = 0x1111_1111;
pub const STATION_KEY: u32 = 0x8929_0E4E;
pub const SECOND_STATION_KEY: u32 = 0xF208_2835;
pub const TEMPLATE_ROW: usize = (0x0020_284B & 0x7FFFF) as usize;

fn write_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Build a tiny valid family-86 stock resource with one donor chain.
pub fn make_family86_baseline() -> Vec<u8> {
    let donor_bank_key = joaat("cooties");
    let donor_slot_key = 0x2222_2222;
    let donor_tag_key = 0x3333_3333;
    let template_wrapper_key = 0x4444_4444;

    let group_off = 0usize;
    let group_len = 32usize;
    let bank_off = group_off + group_len;
    let bank_len = 108usize;
    let slot_off = bank_off + bank_len;
    let slot_len = 20usize;
    let tag_off = slot_off + slot_len;
    let tag_len = 80usize;
    let template_off = tag_off + tag_len;
    let template_len = 80usize;
    let station_off = template_off + template_len;
    let station_len = 64usize;
    let second_station_off = station_off + station_len;
    let data_size = second_station_off + station_len;

    let mut region = vec![0u8; data_size];
    // Kind 0x1C group record.
    region[group_off] = 28;
    write_u32(&mut region, group_off + 8, GROUP_KEY);

    // Donor kind-12 bank record named "COOTIES".
    region[bank_off] = 12;
    write_u32(&mut region, bank_off + 8, donor_bank_key);
    region[bank_off + 12..bank_off + 20].copy_from_slice(b"COOTIES\0");
    write_u32(&mut region, bank_off + 0x60, 1); // one kind-7 tag
    // The tag reference word points at row 3.
    write_u32(&mut region, bank_off + 0x64, 3);

    // Donor kind-15 slot: provider row 2, bank row 1.
    region[slot_off] = 15;
    write_u32(&mut region, slot_off + 8, donor_slot_key);
    write_u32(&mut region, slot_off + 12, 2);
    write_u32(&mut region, slot_off + 16, 1);

    // Donor kind-7 identity tag.
    region[tag_off] = 7;
    write_u32(&mut region, tag_off + 8, donor_tag_key);
    region[tag_off + 5..tag_off + 11].copy_from_slice(b"DONOR\0");
    write_u32(&mut region, tag_off + 0x48, 0);

    // Single-slot wrapper template: group row 0, slot reference row 4.
    region[template_off] = 17;
    write_u32(&mut region, template_off + 8, 0);
    write_u32(&mut region, template_off + 72, 1);
    write_u32(&mut region, template_off + 76, 4);

    // Kind-16 stations with zero existing entries.
    region[station_off] = 16;
    write_u32(&mut region, station_off + 60, 0);
    region[second_station_off] = 16;
    write_u32(&mut region, second_station_off + 60, 0);

    let pairs = vec![
        (GROUP_KEY, group_off),
        (donor_bank_key, bank_off),
        (donor_slot_key, slot_off),
        (donor_tag_key, tag_off),
        (template_wrapper_key, template_off),
        (STATION_KEY, station_off),
        (SECOND_STATION_KEY, second_station_off),
    ];

    let mut rows = vec![(0u32, 0u32); TEMPLATE_ROW + 1];
    rows[0] = (GROUP_KEY, 4);
    rows[1] = (donor_bank_key, 4);
    rows[2] = (PROVIDER_KEY, 2);
    rows[3] = (donor_tag_key, 4);
    rows[4] = (donor_slot_key, 4);
    rows[TEMPLATE_ROW] = (template_wrapper_key, 4);

    let locations = vec![
        8 + bank_off + 0x64,
        8 + slot_off + 12,
        8 + slot_off + 16,
        8 + template_off + 76,
    ];

    let mut out = Vec::new();
    push_u32(&mut out, 86);
    push_u32(&mut out, data_size as u32);
    out.extend_from_slice(&region);
    out.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
    push_u32(&mut out, pairs.len() as u32);
    for (key, offset) in pairs {
        push_u32(&mut out, key);
        push_u32(&mut out, offset as u32);
    }
    push_u32(&mut out, 0); // table 0
    push_u32(&mut out, 0); // table 1
    push_u32(&mut out, 0); // table 2
    push_u32(&mut out, rows.len() as u32);
    for (key, flags) in rows {
        push_u32(&mut out, key);
        push_u32(&mut out, flags);
    }
    push_u32(&mut out, locations.len() as u32);
    for location in locations {
        push_u32(&mut out, location as u32);
    }
    out
}

/// Build a minimal valid family-166 resource with one donor pair.
pub fn make_family166_baseline() -> Vec<u8> {
    let provider_key = 0xA9EF_8616u32;
    let wave_key = 0xB8E3_A66Du32;
    let mut provider = vec![0u8; 25];
    provider[..5].copy_from_slice(&[0x08, 0x0b, 0x00, 0x01, 0x02]);
    provider[15..19].copy_from_slice(&215_000u32.to_le_bytes());
    let mut wave = vec![0u8; 21];
    wave[..2].copy_from_slice(&[0x0c, 0x00]);
    wave[2..6].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    wave[6..10].copy_from_slice(&radios_core::awc::joaat("donor").to_le_bytes());
    provider[21..25].copy_from_slice(&0u32.to_le_bytes());
    let mut region = provider.clone();
    region.extend_from_slice(&wave);
    let mut pairs = vec![(provider_key, 0usize), (wave_key, provider.len())];
    pairs.sort_by_key(|item| (item.0 & 0xFF, item.0));
    let rows = vec![(wave_key, 2u32)];
    let mut locations = vec![
        8 + 21usize,
        8 + provider.len() + 13,
        8 + provider.len() + 17,
    ];
    locations.sort_unstable();

    let mut out = Vec::new();
    push_u32(&mut out, 166);
    push_u32(&mut out, region.len() as u32);
    out.extend_from_slice(&region);
    push_u32(&mut out, 0); // section size
    push_u32(&mut out, 0); // opaque size
    push_u32(&mut out, pairs.len() as u32);
    for (key, offset) in pairs {
        push_u32(&mut out, key);
        push_u32(&mut out, offset as u32);
    }
    for _ in 0..3 {
        push_u32(&mut out, 0);
    }
    push_u32(&mut out, rows.len() as u32);
    for (key, flags) in rows {
        push_u32(&mut out, key);
        push_u32(&mut out, flags);
    }
    push_u32(&mut out, locations.len() as u32);
    for location in locations {
        push_u32(&mut out, location as u32);
    }
    out
}

/// Write a small synthetic 48 kHz stereo s16le WAV file.
pub fn write_test_wav(path: &Path, seconds: f64) {
    let sample_rate = 48_000u32;
    let frames = (seconds * sample_rate as f64).round() as u32;
    let channels = 2u16;
    let bits = 16u16;
    let data_len = frames * channels as u32 * (bits / 8) as u32;
    let mut data = Vec::with_capacity(data_len as usize);
    for i in 0..frames {
        let t = i as f64 / sample_rate as f64;
        let value = ((t * 2.0 * std::f64::consts::PI * 220.0).sin() * 6000.0) as i16;
        for _ in 0..channels {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&data);
    fs::write(path, out).expect("write synthetic wav");
}

pub fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}
