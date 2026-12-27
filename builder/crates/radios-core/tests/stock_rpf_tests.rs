mod stock_support;

use std::fs;
use std::path::Path;

use radios_core::stock::rpf::{
    extract_stock_config, find_title_executable_in, read_directory, read_member, resolve_audio_rpf,
};
use stock_support::{
    ArchiveEntry, Layout, Payload, build_plain_archive, build_stock_archive, make_demo_resources,
};

fn write_temp_file(dir: &Path, name: &str, data: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    path
}

#[test]
fn plain_archive_reads_raw_compact_chunked_and_deflate_members() {
    let dir = tempfile::tempdir().unwrap();
    let chunk_one = b"hello ".to_vec();
    let chunk_two = b"compressed ".repeat(10);
    let deflate_data = b"repeat-me-".repeat(200);
    let expected_chunks = [chunk_one.clone(), chunk_two.clone()].concat();
    let entries = vec![
        ArchiveEntry::raw_file(b"hello raw member"),
        ArchiveEntry {
            layout: Layout::File24,
            kind_type: 1,
            payload: Payload::Chunks(vec![(chunk_one, 0), (chunk_two, 3)]),
        },
        ArchiveEntry {
            layout: Layout::Compact,
            kind_type: 1,
            payload: Payload::Raw(b"0123456789abcdef".to_vec()),
        },
        ArchiveEntry {
            layout: Layout::File24,
            kind_type: 1,
            payload: Payload::RawDeflate(deflate_data.clone()),
        },
    ];
    let archive = build_plain_archive(&entries);
    let path = write_temp_file(dir.path(), "plain.rpf", &archive);
    let directory = read_directory(&path, None).unwrap();
    assert!(!directory.encrypted);
    assert_eq!(directory.entries.len(), 4);
    assert_eq!(directory.entries[0].record_layout, "file24");
    assert_eq!(directory.entries[0].kind, "file");
    assert_eq!(directory.entries[0].hash64.as_deref(), Some("1111000000000000"));
    assert_eq!(directory.entries[0].hash32.as_deref(), Some("a0000000"));
    assert_eq!(directory.entries[2].record_layout, "resource20");
    assert_eq!(directory.entries[2].kind, "resource");

    assert_eq!(read_member(&path, 0, None).unwrap(), b"hello raw member");
    assert_eq!(read_member(&path, 1, None).unwrap(), expected_chunks);
    assert_eq!(read_member(&path, 2, None).unwrap(), b"0123456789abcdef");
    assert_eq!(read_member(&path, 3, None).unwrap(), deflate_data);
}

#[test]
fn extract_stock_config_decodes_nested_family_members() {
    let dir = tempfile::tempdir().unwrap();
    let demo = make_demo_resources();
    let (outer, _) = build_stock_archive(&demo.family86, &demo.family166);
    let archive = write_temp_file(dir.path(), "audio.rpf", &outer);
    let out_dir = dir.path().join("decoded");
    let unused_exe = dir.path().join("not-needed-for-plain.exe");
    let config = extract_stock_config(&archive, &unused_exe, &out_dir).unwrap();
    assert_eq!(config.family86_path, out_dir.join("family86.bin"));
    assert_eq!(config.family166_path, out_dir.join("family166.bin"));
    assert_eq!(fs::read(&config.family86_path).unwrap(), demo.family86);
    assert_eq!(fs::read(&config.family166_path).unwrap(), demo.family166);
    assert_eq!(config.family86_size, demo.family86.len() as u64);
    assert_eq!(config.family166_size, demo.family166.len() as u64);
    assert!(config.nested_offset > 0);
    assert!(config.nested_size > 0);
    assert_eq!(config.family86_sha256.len(), 64);
    assert_eq!(config.family166_sha256.len(), 64);
}

#[test]
fn rejects_bad_magic_short_files_encrypted_without_exe_and_bad_index() {
    let dir = tempfile::tempdir().unwrap();
    let demo = make_demo_resources();
    let (outer, _) = build_stock_archive(&demo.family86, &demo.family166);
    let archive = write_temp_file(dir.path(), "audio.rpf", &outer);

    let mut bad_magic = outer.clone();
    bad_magic[0] = b'X';
    let bad_path = write_temp_file(dir.path(), "bad-magic.rpf", &bad_magic);
    let error = read_directory(&bad_path, None).unwrap_err();
    assert!(format!("{error:#}").contains("rpf9.magic"));

    let short_path = write_temp_file(dir.path(), "short.rpf", b"short");
    let error = read_directory(&short_path, None).unwrap_err();
    assert!(format!("{error:#}").contains("rpf9.span"));

    let mut encrypted = outer.clone();
    encrypted[44..48].copy_from_slice(&(((9u32 << 16) | 4).to_le_bytes()));
    let encrypted_path = write_temp_file(dir.path(), "encrypted.rpf", &encrypted);
    let error = read_directory(&encrypted_path, None).unwrap_err();
    assert!(format!("{error:#}").contains("rpf9.crypto.executable_required"));

    let error = read_member(&archive, 99, None).unwrap_err();
    assert!(format!("{error:#}").contains("rpf9.payload.index_invalid"));
}

#[test]
fn resolves_audio_archive_and_largest_title_executable() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Audio.RPF"), b"data").unwrap();
    assert_eq!(
        resolve_audio_rpf(dir.path()).unwrap(),
        dir.path().join("Audio.RPF")
    );
    fs::write(dir.path().join("small.exe"), b"x").unwrap();
    fs::write(dir.path().join("title.EXE"), b"0123456789").unwrap();
    let found = find_title_executable_in(dir.path()).unwrap();
    assert_eq!(found, dir.path().join("title.EXE"));
}
