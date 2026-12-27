use std::fs;
use std::path::{Path, PathBuf};

use radios_core::install::{
    InstallOptions, RunnerHints, detect_runners, export_bundle_zip, install_bundle,
    load_install_state, pick_runner, preview_install, rollback_install, uninstall,
    validate_runner,
};
use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn write_bundle(root: &Path, marker: &str, extra: Option<(&str, &[u8])>, ini_extra: &str) {
    let bundle = root.join("plugins/extended-radios");
    fs::create_dir_all(bundle.join("flash_fm")).unwrap();
    let asi = format!("FAKE-ASI-{marker}");
    fs::write(root.join("plugins/extended-radios.asi"), asi.as_bytes()).unwrap();
    fs::write(
        root.join("plugins/extended-radios.ini"),
        format!("[ui]\ncustom_song_prefix = *\n{ini_extra}"),
    )
    .unwrap();
    let family86 = format!("FAMILY86-{marker}").into_bytes();
    let family166 = format!("FAMILY166-{marker}").into_bytes();
    fs::write(bundle.join("family86.bin"), &family86).unwrap();
    fs::write(bundle.join("family166.bin"), &family166).unwrap();
    fs::write(bundle.join("index.bin"), format!("INDEX-{marker}")).unwrap();
    fs::write(bundle.join("flash_fm/song1.awc"), format!("AWC-{marker}")).unwrap();
    if let Some((rel, bytes)) = extra {
        let path = bundle.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let native_manifest = serde_json::json!({
        "version": 2,
        "count": 1,
        "family86": {"file": "family86.bin", "sha256": sha256_hex(&family86)},
        "family166": {"file": "family166.bin", "sha256": sha256_hex(&family166)},
        "songs": [{"name": "song1", "title": marker}]
    });
    fs::write(
        bundle.join("manifest.json"),
        serde_json::to_string_pretty(&native_manifest).unwrap(),
    )
    .unwrap();
    let top_manifest = serde_json::json!({
        "stations": [{"folder": "flash_fm", "name": "Flash FM", "hash": "0x89290e4e"}],
        "songs": [{"name": "song1", "station_folder": "flash_fm", "title": marker}]
    });
    fs::write(
        root.join("manifest.json"),
        serde_json::to_string_pretty(&top_manifest).unwrap(),
    )
    .unwrap();
    fs::write(root.join("README.txt"), "bundle readme").unwrap();
}

fn fake_runner(root: &Path) -> PathBuf {
    fs::create_dir_all(root.join("plugins")).unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    root.to_path_buf()
}

#[test]
fn preview_prefix_backup_install_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let bundle = dir.path().join("bundle");
    write_bundle(
        &bundle,
        "one",
        Some(("flash_fm/old.awc", b"OLD-AWC")),
        "",
    );
    let runner = fake_runner(&dir.path().join("runner"));
    // Existing user settings and plugin files.
    fs::write(
        runner.join("plugins/extended-radios.ini"),
        "[ui]\ncustom_song_prefix = ~\n",
    )
    .unwrap();
    fs::write(runner.join("plugins/extended-radios.asi"), b"OLD-ASI").unwrap();
    fs::create_dir_all(runner.join("plugins/extended-radios")).unwrap();
    fs::write(
        runner.join("plugins/extended-radios/family86.bin"),
        b"OLD-FAMILY86",
    )
    .unwrap();
    fs::write(runner.join("vise.ini"), "enable_plugin_watch = true\n").unwrap();

    let options = InstallOptions::default();
    let plan = preview_install(&bundle, &runner, &data, &options).unwrap();
    assert!(plan.add_count >= 1);
    assert!(plan.replace_count >= 2);
    assert!(plan.remove_count == 0);
    assert!(plan.custom_song_prefix_preserved);
    assert_eq!(plan.custom_song_prefix.as_deref(), Some("~"));
    assert_eq!(plan.vise_ini.status, "enabled_requires_consent");
    assert!(plan.vise_ini.warning.is_some());
    assert!(!plan.existing_install);
    for diff in &plan.files {
        if diff.relative_path == "plugins/extended-radios.asi" {
            assert_eq!(diff.action, "replace");
        }
        if diff.relative_path == "plugins/extended-radios/flash_fm/song1.awc" {
            assert_eq!(diff.action, "add");
        }
    }

    let report = install_bundle(&bundle, &runner, &data, &options).unwrap();
    assert!(report.success);
    assert_eq!(report.replaced, 2);
    assert!(report.added >= 1);
    assert!(report.prefix_preserved);
    assert_eq!(report.prefix.as_deref(), Some("~"));
    assert_eq!(report.vise_ini.status, "enabled_requires_consent");
    assert_eq!(
        fs::read_to_string(runner.join("plugins/extended-radios.ini")).unwrap(),
        "[ui]\ncustom_song_prefix = ~\n"
    );
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios.asi")).unwrap(),
        b"FAKE-ASI-one"
    );
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios/family86.bin")).unwrap(),
        b"FAMILY86-one"
    );
    assert!(runner.join("plugins/extended-radios/flash_fm/song1.awc").is_file());
    // vise.ini is untouched without explicit consent.
    assert_eq!(
        fs::read_to_string(runner.join("vise.ini")).unwrap(),
        "enable_plugin_watch = true\n"
    );
    let backup = PathBuf::from(&report.backup_dir);
    assert!(backup.join("backup.json").is_file());
    assert_eq!(
        fs::read(backup.join("plugins/extended-radios.asi")).unwrap(),
        b"OLD-ASI"
    );
    let state = load_install_state(&data).unwrap().unwrap();
    assert_eq!(state.runner_dir, fs::canonicalize(&runner).unwrap().to_string_lossy());
    assert_eq!(state.installed.len(), 8);
    assert!(state.installed.contains_key("plugins/extended-radios/flash_fm/old.awc"));

    let rollback = rollback_install(&data).unwrap();
    assert!(rollback.success);
    assert!(rollback.removed_state);
    assert!(rollback.restored_files >= 2);
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios.asi")).unwrap(),
        b"OLD-ASI"
    );
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios/family86.bin")).unwrap(),
        b"OLD-FAMILY86"
    );
    assert_eq!(
        fs::read_to_string(runner.join("plugins/extended-radios.ini")).unwrap(),
        "[ui]\ncustom_song_prefix = ~\n"
    );
    assert!(!runner.join("plugins/extended-radios/flash_fm/song1.awc").exists());
    assert!(!runner.join("plugins/extended-radios/flash_fm/old.awc").exists());
    assert!(load_install_state(&data).unwrap().is_none());

    // A clean uninstall after a fresh install removes our files.
    let report2 = install_bundle(&bundle, &runner, &data, &options).unwrap();
    assert!(report2.success);
    // Existing old.awc is still in runner from user; restore old asi for replacement.
    let uninstalled = uninstall(&data).unwrap();
    assert!(uninstalled.success);
    assert_eq!(uninstalled.action, "uninstall");
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios.asi")).unwrap(),
        b"OLD-ASI"
    );
    assert!(load_install_state(&data).unwrap().is_none());
}

#[test]
fn install_prefix_override_vise_consent_remove_stale_and_second_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let bundle1 = dir.path().join("bundle1");
    write_bundle(
        &bundle1,
        "one",
        Some(("flash_fm/old.awc", b"OLD-AWC")),
        "",
    );
    let bundle2 = dir.path().join("bundle2");
    write_bundle(&bundle2, "two", None, "; new bundle ini\n");
    let runner = fake_runner(&dir.path().join("runner"));
    fs::write(
        runner.join("plugins/extended-radios.ini"),
        "[ui]\ncustom_song_prefix = !\n",
    )
    .unwrap();
    fs::write(runner.join("vise.ini"), "[vise]\nenable_plugin_watch = true\n").unwrap();

    let options = InstallOptions {
        allow_running: false,
        fix_vise_ini: true,
        custom_song_prefix: Some(">>".to_string()),
    };
    let report = install_bundle(&bundle1, &runner, &data, &options).unwrap();
    assert!(report.success);
    assert!(!report.prefix_preserved);
    assert_eq!(report.prefix.as_deref(), Some(">>"));
    assert_eq!(report.vise_ini.status, "fixed");
    assert_eq!(
        fs::read_to_string(runner.join("plugins/extended-radios.ini")).unwrap(),
        "[ui]\ncustom_song_prefix = >>\n"
    );
    assert_eq!(
        fs::read_to_string(runner.join("vise.ini")).unwrap(),
        "[vise]\nenable_plugin_watch = false\n"
    );
    let backup1 = PathBuf::from(&report.backup_dir);
    assert_eq!(
        fs::read_to_string(backup1.join("vise.ini")).unwrap(),
        "[vise]\nenable_plugin_watch = true\n"
    );
    assert!(backup1.join("plugins/extended-radios.ini").is_file());
    assert!(runner.join("plugins/extended-radios/flash_fm/old.awc").is_file());

    // Second bundle drops old.awc; existing prefix >> is preserved without override.
    let preview = preview_install(&bundle2, &runner, &data, &InstallOptions::default()).unwrap();
    assert!(preview.existing_install);
    assert!(preview
        .files
        .iter()
        .any(|diff| diff.relative_path == "plugins/extended-radios/flash_fm/old.awc"
            && diff.action == "remove"));
    assert!(preview.custom_song_prefix_preserved);
    assert_eq!(preview.custom_song_prefix.as_deref(), Some(">>"));
    assert_eq!(preview.vise_ini.status, "ok");

    let report2 = install_bundle(&bundle2, &runner, &data, &InstallOptions::default()).unwrap();
    assert!(report2.success);
    assert_eq!(report2.removed, 1);
    assert_eq!(report2.prefix.as_deref(), Some(">>"));
    assert!(report2.prefix_preserved);
    assert!(!runner.join("plugins/extended-radios/flash_fm/old.awc").exists());
    let ini2 = fs::read_to_string(runner.join("plugins/extended-radios.ini")).unwrap();
    assert!(ini2.contains("custom_song_prefix = >>"));
    assert!(ini2.contains("; new bundle ini"));
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios.asi")).unwrap(),
        b"FAKE-ASI-two"
    );
    let backup2 = PathBuf::from(&report2.backup_dir);
    assert!(backup2.join("plugins/extended-radios/flash_fm/old.awc").is_file());
    assert_eq!(
        fs::read(backup2.join("plugins/extended-radios/flash_fm/old.awc")).unwrap(),
        b"OLD-AWC"
    );

    let rollback = rollback_install(&data).unwrap();
    assert!(rollback.restored_files >= 1);
    assert!(runner.join("plugins/extended-radios/flash_fm/old.awc").is_file());
    assert_eq!(
        fs::read(runner.join("plugins/extended-radios.asi")).unwrap(),
        b"FAKE-ASI-one"
    );
    assert!(load_install_state(&data).unwrap().is_none());

    // Explicit empty prefix disables it.
    let bundle3 = dir.path().join("bundle3");
    write_bundle(&bundle3, "three", None, "");
    let disabled = install_bundle(
        &bundle3,
        &runner,
        &data,
        &InstallOptions {
            custom_song_prefix: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(disabled.prefix.as_deref(), Some(""));
    assert!(fs::read_to_string(runner.join("plugins/extended-radios.ini"))
        .unwrap()
        .contains("custom_song_prefix = \n"));
}

#[test]
fn runner_detection_rejects_non_runners_and_ambiguity() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    assert!(validate_runner(&plain).is_err());

    let runner_a = fake_runner(&dir.path().join("runner_a"));
    let runner_b = dir.path().join("runner_b");
    fs::create_dir_all(runner_b.join("mods")).unwrap();
    fs::write(runner_b.join("vise.ini"), "enable_plugin_watch = false\n").unwrap();
    assert!(validate_runner(&runner_a).unwrap().has_plugins_dir);
    let info_b = validate_runner(&runner_b).unwrap();
    assert!(!info_b.has_plugins_dir);
    assert!(info_b.description.contains("will be created"));

    let hints = RunnerHints {
        explicit: vec![runner_a.clone()],
        search_dirs: vec![dir.path().to_path_buf()],
        config_runner_dir: Some(runner_b.clone()),
    };
    let candidates = detect_runners(&hints);
    let paths: Vec<String> = candidates.iter().map(|candidate| candidate.path.clone()).collect();
    assert!(paths.contains(&fs::canonicalize(&runner_a).unwrap().to_string_lossy().into_owned()));
    assert!(paths.contains(&fs::canonicalize(&runner_b).unwrap().to_string_lossy().into_owned()));
    let err = pick_runner(&hints).unwrap_err();
    assert!(format!("{err:#}").contains("multiple runner folders"), "{err:#}");

    let single = RunnerHints {
        explicit: vec![runner_a.clone()],
        ..Default::default()
    };
    let picked = pick_runner(&single).unwrap();
    assert_eq!(picked.path, fs::canonicalize(&runner_a).unwrap().to_string_lossy());
}

#[test]
fn bundle_validation_path_safety_and_zip_export() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let runner = fake_runner(&dir.path().join("runner"));
    let bundle = dir.path().join("bundle");
    write_bundle(&bundle, "safe", None, "");
    fs::create_dir_all(bundle.join("build")).unwrap();
    fs::write(bundle.join("build/secret.txt"), b"debug-only").unwrap();

    // Safe bundle previews and installs; zip export includes the plugin tree
    // and excludes debug build output.
    let plan = preview_install(&bundle, &runner, &data, &InstallOptions::default()).unwrap();
    assert!(plan.add_count >= 5);
    let zip_path = dir.path().join("export").join("bundle.zip");
    let written = export_bundle_zip(&bundle, &zip_path).unwrap();
    assert_eq!(written, zip_path);
    assert!(zip_path.is_file());
    let file = fs::File::open(&zip_path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let names: Vec<String> = (0..archive.len())
        .map(|index| archive.by_index(index).unwrap().name().to_string())
        .collect();
    assert!(names.contains(&"manifest.json".to_string()));
    assert!(names.contains(&"plugins/extended-radios.asi".to_string()));
    assert!(names.contains(&"plugins/extended-radios/flash_fm/song1.awc".to_string()));
    assert!(!names.iter().any(|name| name.starts_with("build/")));
    let mut payload = String::new();
    use std::io::Read;
    archive
        .by_name("plugins/extended-radios.asi")
        .unwrap()
        .read_to_string(&mut payload)
        .unwrap();
    assert_eq!(payload, "FAKE-ASI-safe");

    // Malformed manifest paths are rejected before touching the runner.
    let bad_bundle = dir.path().join("bad_bundle");
    write_bundle(&bad_bundle, "bad", None, "");
    let mut top: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(bad_bundle.join("manifest.json")).unwrap(),
    )
    .unwrap();
    top["songs"][0]["name"] = serde_json::json!("../../escape");
    fs::write(
        bad_bundle.join("manifest.json"),
        serde_json::to_string_pretty(&top).unwrap(),
    )
    .unwrap();
    let err = preview_install(&bad_bundle, &runner, &data, &InstallOptions::default()).unwrap_err();
    assert!(format!("{err:#}").contains("escape") || format!("{err:#}").contains("unsafe"), "{err:#}");

    // Tampering with a bundle file fails manifest hash validation.
    let tampered = dir.path().join("tampered");
    write_bundle(&tampered, "tampered", None, "");
    fs::write(tampered.join("plugins/extended-radios/family86.bin"), b"TAMPERED").unwrap();
    let err = preview_install(&tampered, &runner, &data, &InstallOptions::default()).unwrap_err();
    assert!(format!("{err:#}").contains("SHA-256"), "{err:#}");

    // Rollback refuses a malicious install state path.
    let bad_data = dir.path().join("bad_data");
    fs::create_dir_all(bad_data.join("install")).unwrap();
    let backup_dir = bad_data.join("backups").join("evil");
    fs::create_dir_all(&backup_dir).unwrap();
    fs::write(
        backup_dir.join("backup.json"),
        serde_json::to_string(&serde_json::json!({
            "format": "extended-radios.install-backup/1",
            "createdAt": "2026-01-01T00:00:00Z",
            "runnerDir": runner.to_string_lossy(),
            "bundleDir": bundle.to_string_lossy(),
            "files": []
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        bad_data.join("install/state.json"),
        serde_json::to_string(&serde_json::json!({
            "format": "extended-radios.install-state/1",
            "installedAt": "2026-01-01T00:00:00Z",
            "runnerDir": runner.to_string_lossy(),
            "bundleDir": bundle.to_string_lossy(),
            "bundleManifestSha256": null,
            "backupDir": backup_dir.to_string_lossy(),
            "installed": {"../escape.txt": {"sha256": "0", "size": 0}},
            "removed": [],
            "prefix": null,
            "prefixPreserved": false,
            "viseIniChanged": false,
            "warnings": []
        }))
        .unwrap(),
    )
    .unwrap();
    let err = rollback_install(&bad_data).unwrap_err();
    assert!(format!("{err:#}").contains("escape") || format!("{err:#}").contains("root"), "{err:#}");
    assert!(!runner.join("../escape.txt").exists());
}
