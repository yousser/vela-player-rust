//! Error log, failure dialogs and the UI heartbeat. Release builds have no console window, so
//! problems go to vela-player.log (next to the program, or in %LOCALAPPDATA%\VelaPlayer when that
//! folder is read-only) and, for failures the member must see, to a message box.
//!
//! The heartbeat is ticked by the UI timer. The log records the largest gap between two ticks
//! (window moves and resizes are not counted, the UI is paused by Windows then), every move or
//! resize loop, and the last 30 log lines whenever a stall is reported.

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::winapi;

static LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
/// Set by the headless checks: a message box would wait for a click on the CI runner.
static QUIET: AtomicBool = AtomicBool::new(false);
/// The last log lines, written out with a stall report.
static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const RECENT_LINES: usize = 30;

/// Start-up time of the program. All times in the heartbeat are milliseconds from it.
static START: OnceLock<Instant> = OnceLock::new();
/// When the UI last ticked.
static LAST_BEAT_MS: AtomicU64 = AtomicU64::new(0);
/// Set by the first tick. The gap is measured from the second tick on.
static BEAT_SEEN: AtomicBool = AtomicBool::new(false);
/// Largest gap between two UI ticks, outside window moves and resizes.
static MAX_GAP_MS: AtomicU64 = AtomicU64::new(0);
/// When the largest gap ended, in ms after start.
static MAX_GAP_AT_MS: AtomicU64 = AtomicU64::new(0);
/// Gaps longer than this are written to the log as they happen.
const SLOW_GAP_MS: u64 = 500;
/// True while Windows runs a move or resize loop. The UI is paused then, which is not a stall.
static MODAL: AtomicBool = AtomicBool::new(false);
/// How many move or resize loops have run.
static MODAL_LOOPS: AtomicU64 = AtomicU64::new(0);
/// The last start-up or playback step, so a stall report says where it happened.
static STAGE: Mutex<String> = Mutex::new(String::new());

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

/// Writes one line to the log file. Logging never fails the program.
fn write_line(line: &str) {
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

/// Appends one line to the log and remembers it for the stall report.
pub fn log(line: &str) {
    write_line(line);
    if let Ok(mut recent) = RECENT.lock() {
        if recent.len() == RECENT_LINES {
            recent.pop_front();
        }
        recent.push_back(line.to_string());
    }
}

/// Writes the last 30 log lines, under a heading.
fn dump_recent(reason: &str) {
    write_line(&format!("last {RECENT_LINES} log lines ({reason}):"));
    let lines: Vec<String> = RECENT.lock().map(|r| r.iter().cloned().collect::<Vec<String>>()).unwrap_or_default();
    for line in lines {
        write_line(&format!("  {line}"));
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

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Called from the UI timer every tick. Stops being called when the UI thread is stuck.
pub fn heartbeat() {
    let now = now_ms();
    let prev = LAST_BEAT_MS.swap(now, Ordering::SeqCst);
    let seen_before = BEAT_SEEN.swap(true, Ordering::SeqCst);
    if seen_before && !MODAL.load(Ordering::SeqCst) {
        let gap = now.saturating_sub(prev);
        if gap > SLOW_GAP_MS {
            log(&format!("UI gap of {gap} ms, ending {now} ms after start"));
        }
        if gap > MAX_GAP_MS.fetch_max(gap, Ordering::SeqCst) {
            MAX_GAP_AT_MS.store(now, Ordering::SeqCst);
        }
    }
}

/// Starts the gap count again (used when the stress check begins, so window creation is not counted).
pub fn reset_gap() {
    BEAT_SEEN.store(false, Ordering::SeqCst);
    MAX_GAP_MS.store(0, Ordering::SeqCst);
    MAX_GAP_AT_MS.store(0, Ordering::SeqCst);
}

/// Called when a window move or resize loop starts (WM_ENTERSIZEMOVE) and when it ends.
pub fn set_modal(on: bool) {
    MODAL.store(on, Ordering::SeqCst);
    if on {
        MODAL_LOOPS.fetch_add(1, Ordering::SeqCst);
        log("window move or resize started (the UI is paused until it ends)");
    } else {
        // The pause does not count as a stall, so the watchdog and the gap start again from here.
        LAST_BEAT_MS.store(now_ms(), Ordering::SeqCst);
        log("window move or resize ended");
    }
}

pub fn in_modal() -> bool {
    MODAL.load(Ordering::SeqCst)
}

/// Largest UI gap in milliseconds, outside window moves and resizes.
pub fn max_gap_ms() -> u64 {
    MAX_GAP_MS.load(Ordering::SeqCst)
}

/// Writes the largest UI gap, the number of move and resize loops and the last log lines.
pub fn summary(reason: &str) {
    log(&format!(
        "{reason}: max UI gap {} ms (ending {} ms after start) outside window moves and resizes, {} move or resize loops",
        max_gap_ms(),
        MAX_GAP_AT_MS.load(Ordering::SeqCst),
        MODAL_LOOPS.load(Ordering::SeqCst)
    ));
    dump_recent(reason);
}

/// Records a step (window shown, file opened, and so on) and writes it to the log.
pub fn stage(text: &str) {
    if let Ok(mut s) = STAGE.lock() {
        *s = text.to_string();
    }
    log(text);
}

/// Background thread. Logs the last step when the UI thread has not ticked for over 200 ms,
/// and again when it has been stuck for 5 seconds.
pub fn start_watchdog() {
    LAST_BEAT_MS.store(now_ms(), Ordering::SeqCst);
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(|| {
        let (mut short_logged, mut stalled) = (false, false);
        loop {
            std::thread::sleep(Duration::from_millis(100));
            if MODAL.load(Ordering::SeqCst) {
                continue;
            }
            let gap = now_ms().saturating_sub(LAST_BEAT_MS.load(Ordering::SeqCst));
            let stage = || STAGE.lock().map(|s| s.clone()).unwrap_or_default();
            if gap <= 200 {
                short_logged = false;
            } else if !short_logged {
                short_logged = true;
                log(&format!("UI stall over 200 ms ({gap} ms so far), last step: {}", stage()));
            }
            if gap > 5000 && !stalled {
                stalled = true;
                log(&format!("UI stalled for {} s, last step: {}", gap / 1000, stage()));
                dump_recent("before the stall");
            } else if gap <= 1000 && stalled {
                stalled = false;
                log("UI responsive again");
            }
        }
    });
}
