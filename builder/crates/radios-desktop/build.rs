fn main() {
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    println!("cargo:rerun-if-changed=icons");

    // The desktop shell is built for Windows targets. On other hosts the crate
    // compiles its pure configuration helpers so workspace checks and tests can
    // run without a system WebView toolkit.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        tauri_build::build();
    }
}
