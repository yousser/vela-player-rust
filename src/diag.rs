//! Error log and failure dialogs. Release builds have no console window, so
//! problems go to vela-player.log (next to the program, or in
//! %LOCALAPPDATA%\VelaPlayer when that folder is read-only) and, for failures
//! the member must see, to a message box.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::winapi;

static LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
/// Set by the headless checks: a message box would wait for a click on the CI runner.
static QUIET: AtomicBool = AtomicBool::new(false);

pub fn set_quiet(on: bool) {
    QUIET.store(on, Ordering::SeqCst);
}

/// Picks the log file: next to the program first, then %LOCALAPPDATA%\VelaPlayer.
pub fn init() {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        dirs.push(dir);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("VelaPlayer"));
    }
    let path = dirs.into_iter().find_map(|dir| {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("vela-player.log");
        std::fs::OpenOptions::new().create(true).append(true).open(&path).ok().map(|_| path)
    });
    let _ = LOG_PATH.set(path);
    log(&format!("Vela Player {} starting", env!("CARGO_PKG_VERSION")));
}

/// Appends one line to the log. Logging never fails the program.
pub fn log(line: &str) {
    let Some(Some(path)) = LOG_PATH.get() else {
        return;
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {line}");
    }
}

fn log_location() -> String {
    match LOG_PATH.get() {
        Some(Some(p)) => p.display().to_string(),
        _ => "the program folder".to_string(),
    }
}

fn show(text: &str) {
    if QUIET.load(Ordering::SeqCst) {
        eprintln!("{text}");
    } else {
        winapi::message_box("Vela Player", text);
    }
}

/// Logs a failure that stops the program and tells the member where the details are.
pub fn fatal(text: &str) {
    log(&format!("FATAL: {text}"));
    show(&format!("{text}\n\nDetails are in {}.", log_location()));
}

/// Logs any panic and shows a message box, instead of the program vanishing.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        let payload = info.payload();
        let message = if let Some(s) = payload.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        log(&format!("PANIC{place}: {message}"));
        show(&format!("Vela Player stopped unexpectedly.\n\nDetails are in {}.", log_location()));
    }));
}
