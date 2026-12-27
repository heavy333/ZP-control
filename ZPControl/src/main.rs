#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod api;
#[cfg(windows)]
mod audio;
mod capture;
mod core;
#[cfg(any(windows, test))]
mod diagnostics;
mod jobs;
mod media;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    if let Err(e) = windows::start() {
        if std::env::args_os()
            .nth(1)
            .is_none_or(|a| a != "--self-check")
        {
            windows::alert(&format!("{e:#}"));
        }
        std::process::exit(1);
    }
}
#[cfg(all(not(windows), debug_assertions))]
mod qa;
#[cfg(all(not(windows), debug_assertions))]
fn main() -> anyhow::Result<()> {
    qa::start()
}
#[cfg(all(not(windows), not(debug_assertions)))]
fn main() {
    eprintln!("Windows required. Use cargo test to verify the portable core.");
}
