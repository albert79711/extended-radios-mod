use std::fs;
use std::path::PathBuf;

use radios_core::config::{
    BuilderConfig, DATA_DIR_ENV, DataPaths, import_legacy_config, resolve_data_root,
};

#[test]
fn data_paths_config_save_load_and_legacy_import() {
    let dir = tempfile::tempdir().unwrap();
    let paths = DataPaths::new(dir.path().join("data"));
    paths.ensure().unwrap();
    for path in [
        &paths.cache_dir,
        &paths.components_dir,
        &paths.logs_dir,
        &paths.work_dir,
        &paths.bundles_dir,
    ] {
        assert!(path.is_dir(), "missing {}", path.display());
    }

    let cfg_path = paths.config_file.clone();
    let mut config = BuilderConfig::default();
    config.source_dir = Some("music".to_string());
    config.stock_dir = Some("stock".to_string());
    config.jobs = Some(2);
    config.keep_build = Some(true);
    config.save(&cfg_path).unwrap();
    let loaded = BuilderConfig::load(&cfg_path).unwrap();
    assert_eq!(loaded.source_dir.as_deref(), Some("music"));
    assert_eq!(loaded.jobs, Some(2));
    assert_eq!(loaded.keep_build, Some(true));
    let resolved = BuilderConfig::load_resolved(&cfg_path).unwrap();
    let expected = dir.path().join("data").join("music");
    assert_eq!(PathBuf::from(resolved.source_dir.unwrap()), expected);

    let legacy_dir = dir.path().join("legacy");
    fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_path = legacy_dir.join("builder.config.json");
    fs::write(
        &legacy_path,
        r#"{"game_dir":"game","stock_dir":"stock","jobs":7,"unknown_key":true}"#,
    )
    .unwrap();
    let target = dir.path().join("imported").join("config.json");
    assert!(import_legacy_config(&legacy_path, &target).unwrap());
    let imported = BuilderConfig::load(&target).unwrap();
    assert_eq!(
        imported.game_dir.as_deref(),
        Some(legacy_dir.join("game").to_string_lossy().as_ref())
    );
    assert_eq!(
        imported.stock_dir.as_deref(),
        Some(legacy_dir.join("stock").to_string_lossy().as_ref())
    );
    assert_eq!(imported.jobs, None);
}

#[test]
fn resolve_data_root_honors_env_override() {
    let dir = tempfile::tempdir().unwrap();
    let override_dir = dir.path().join("custom-data");
    unsafe {
        std::env::set_var(DATA_DIR_ENV, &override_dir);
    }
    let resolved = resolve_data_root().unwrap();
    unsafe {
        std::env::remove_var(DATA_DIR_ENV);
    }
    assert_eq!(resolved, override_dir);
}
