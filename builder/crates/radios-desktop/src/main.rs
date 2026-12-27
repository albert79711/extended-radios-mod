#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod model;

#[cfg(windows)]
mod app;

fn main() {
    #[cfg(windows)]
    {
        app::run();
    }
    #[cfg(not(windows))]
    {
        eprintln!(
            "radios-builder is the Windows desktop shell for the Extended Radios builder; use radios-cli on this platform."
        );
    }
}
