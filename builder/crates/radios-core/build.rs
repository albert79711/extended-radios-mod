use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let repo_root = manifest_dir
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap_or_else(|_| manifest_dir.join("..").join("..").join(".."));
    let catalog = repo_root.join("catalog");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));

    let catalog_files = [
        ("RADIO_STATIONS_JSON", "radio_stations.json"),
        ("STATION_FOLDERS_JSON", "station_folders.json"),
        ("NATIVE_SLOTS_JSON", "native_slots.json"),
    ];

    let mut generated = String::new();
    for (constant, filename) in catalog_files {
        let path = catalog.join(filename);
        if !path.is_file() {
            panic!("missing catalog file: {}", path.display());
        }
        println!("cargo:rerun-if-changed={}", path.display());
        generated.push_str(&format!(
            "pub const {constant}: &str = include_str!({:?});\n",
            path.to_string_lossy()
        ));
    }

    let plugin_src = repo_root.join("dist").join("extended-radios.asi");
    let ini_src = repo_root.join("plugin").join("extended-radios.ini");
    println!("cargo:rerun-if-changed={}", plugin_src.display());
    println!("cargo:rerun-if-changed={}", ini_src.display());

    let plugin_dst = out_dir.join("extended-radios.asi");
    let ini_dst = out_dir.join("extended-radios.ini");
    let plugin_exists = plugin_src.is_file();
    let ini_exists = ini_src.is_file();

    if plugin_exists {
        fs::copy(&plugin_src, &plugin_dst)
            .unwrap_or_else(|e| panic!("failed to copy plugin asset: {e}"));
    } else {
        fs::write(&plugin_dst, b"").expect("write empty plugin fallback");
    }
    if ini_exists {
        fs::copy(&ini_src, &ini_dst).expect("copy ini asset");
    } else {
        fs::write(&ini_dst, b"").expect("write empty ini fallback");
    }

    generated.push_str(&format!(
        "pub const HAS_EMBEDDED_PLUGIN: bool = {plugin_exists};\n"
    ));
    generated.push_str(&format!(
        "pub const HAS_EMBEDDED_INI: bool = {ini_exists};\n"
    ));
    generated.push_str(
        "pub const EMBEDDED_PLUGIN: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/extended-radios.asi\"));\n",
    );
    generated.push_str(
        "pub const EMBEDDED_INI: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/extended-radios.ini\"));\n",
    );

    fs::write(out_dir.join("embedded_assets.rs"), generated).expect("write embedded assets module");
    println!("cargo:rerun-if-changed=build.rs");
}
