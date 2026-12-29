#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod api;
#[cfg(windows)]
mod audio;
mod capture;
#[cfg(windows)]
mod changes;
mod core;
#[cfg(any(windows, test))]
mod diagnostics;
mod jobs;
mod media;
mod replay;
#[cfg(test)]
mod sequence_tests;
#[cfg(all(windows, feature = "installed"))]
mod updates;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    #[cfg(feature = "installed")]
    if std::env::args_os().nth(1).is_some_and(|s| s == "--verify-update") {
        let args: Vec<_> = std::env::args_os().skip(2).collect();
        if args.len() != 2 || updates::verify(args[0].as_ref(), args[1].as_ref()).is_err() {
            std::process::exit(1);
        }
        return;
    }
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
