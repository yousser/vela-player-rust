//! Vela Player (Rust): a fan rewrite of the Vela Player media player.
//! Design by Juxtopposed. Playback uses libVLC, the interface uses Slint.
// Release builds are Windows GUI programs: double-clicking vela-player.exe
// opens no console window. Debug builds keep the console for developers.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod diag;
mod library;
mod media_info;
mod vlc;
mod winapi;

slint::include_modules!();

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const SPEEDS: [f32; 5] = [0.5, 1.0, 1.25, 1.5, 2.0];

/// Set by the headless checks. The checks play with dummy audio, because the CI runner has no sound card.
static CHECK: AtomicBool = AtomicBool::new(false);

/// The folder the self-test's "Add folder" uses instead of the native folder dialog.
static TEST_FOLDER: OnceLock<PathBuf> = OnceLock::new();

thread_local! {
    /// UI thread only: the app for results that arrive from the scan thread.
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
    /// Counts library scans. A result from an older scan is dropped.
    static SCAN_GEN: Cell<u64> = const { Cell::new(0) };
    /// Durations already read, so a new scan does not read the same file again.
    static DURATIONS: RefCell<HashMap<PathBuf, i64>> = RefCell::new(HashMap::new());
    /// The files of the last library scan with their lengths, so a probe batch can refresh the rows.
    static SHOWN: RefCell<Vec<(PathBuf, Option<i64>)>> = const { RefCell::new(Vec::new()) };
}

/// Longest wait for libVLC to report one file's length before that file is left without one.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Lengths are sent to the UI in batches of this size while the probe runs.
const PROBE_BATCH: usize = 20;
/// At most this many files per scan are probed with libVLC.
const MAX_PROBES: usize = 500;

/// Headless checks used by CI. `--selftest` starts libVLC and prints its version.
/// `--selftest <file>` also plays the file for about two seconds with dummy outputs.
fn selftest(file: Option<&str>) -> i32 {
    let args = ["--intf=dummy", "--no-video-title-show", "--vout=dummy", "--aout=dummy", "--no-osd"];
    let inst = match vlc::Instance::new(&args) {
        Ok(i) => i,
        Err(e) => {
            diag::log(&format!("selftest: {e}"));
            eprintln!("selftest: {e}");
            return 2;
        }
    };
    say(format_args!("libVLC {}", vlc::Instance::version()));
    let Some(file) = file else {
        return 0;
    };
    let player = match vlc::Player::new(&inst, 50) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("selftest: {e}");
            return 3;
        }
    };
    if let Err(e) = player.open(&inst, Path::new(file)) {
        eprintln!("selftest: {e}");
        return 4;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(100));
        if player.state() == vlc::STATE_ERROR {
            eprintln!("selftest: playback error");
            return 5;
        }
    }
    say(format_args!("played about {} ms, state {}", player.time_ms(), player.state()));
    0
}

/// `--selftest-window [file]`: runs the real window (software renderer) for about two
/// seconds. The file goes through the same path as the Open button and double-click,
/// and video frames must reach the window. Exit 0 means it worked.
/// A UI gap longer than this (ms) fails the window check. Window moves are excluded.
const STALL_LIMIT_MS: u64 = 1000;
/// `--selftest-cold`: the largest UI gap allowed on a cold start (CI gate).
const COLD_LIMIT_MS: u64 = 250;

fn selftest_window(file: Option<&str>, limit_ms: u64, wait: Duration) -> i32 {
    CHECK.store(true, Ordering::SeqCst);
    diag::start_watchdog();
    let ui = match MainWindow::new() {
        Ok(u) => u,
        Err(e) => {
            eprintln!("selftest: window could not be created: {e}");
            return 2;
        }
    };
    let files: Vec<PathBuf> = file.map(|f| vec![PathBuf::from(f)]).unwrap_or_default();
    ui.global::<Pal>().set_light(false);
    ui.set_overlay(0);
    ui.set_status(SharedString::default());
    ui.set_volume(50.0);
    let rows = rows_for(&files);
    set_items(&ui, &rows);
    set_library_meta(&ui, &["Videos"], rows.len());
    let app = new_app(config::load(), files);
    start_prewarm(&app);
    wire(&ui, &app);
    let _tick = start_timer(&ui, &app);
    if !app.borrow().queue.is_empty() {
        play_index(&ui, &app, 0);
    }
    let code = Rc::new(Cell::new(0));
    let finish = Timer::default();
    // Stress: 200 native window moves and resizes while the video plays. Each move is a
    // synchronous Windows call on this thread, so the heartbeat must keep ticking through them.
    let stress = Timer::default();
    let moves_done = Rc::new(Cell::new(0u32));
    {
        let (weak, n) = (ui.as_weak(), moves_done.clone());
        stress.start(TimerMode::Repeated, Duration::from_millis(5), move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(hwnd) = hwnd_of(&ui) else { return };
            let k = n.get();
            if k >= 200 {
                return;
            }
            if k == 0 {
                diag::reset_gap();
                diag::log("stress: starting 200 window moves");
            }
            n.set(k + 1);
            let (x, y) = if k % 2 == 0 { (120, 90) } else { (220, 140) };
            let (w, h) = if k % 4 < 2 { (1200, 700) } else { (1100, 640) };
            if !winapi::move_window(hwnd, x, y, w, h) {
                diag::log("stress: a window move failed");
            }
            if k == 199 {
                diag::log("stress: 200 window moves and resizes done");
            }
        });
    }
    {
        let (a, u, c, n) = (app.clone(), ui.as_weak(), code.clone(), moves_done.clone());
        finish.start(TimerMode::SingleShot, wait, move || {
            let status = u.upgrade().map(|ui| ui.get_status().to_string()).unwrap_or_default();
            let (mut result, mut text) = window_report(&a.borrow(), &status);
            let gap = diag::max_gap_ms();
            diag::summary("selftest window");
            text.push_str(&format!(" | window moves {} | max UI gap {} ms", n.get(), gap));
            if gap > limit_ms && result == 0 {
                result = 7;
                text.push_str(" | UI gap too long");
            }
            say(format_args!("{text}"));
            c.set(result);
            let _ = slint::quit_event_loop();
        });
    }
    if let Err(e) = ui.show().and_then(|_| slint::run_event_loop()) {
        eprintln!("selftest: window failed: {e}");
        return 2;
    }
    drop(finish);
    drop(stress);
    code.get()
}

/// Window pixels (100% scale) of the controls the UI self-test clicks, for the 1126 x 720 window.
/// Taken from ui/app.slint: title bar boxes 44px wide at y 0..34, icon rail buttons 32px at x 9
/// (rail starts at y 34), bottom bar 50px high (y 670..720), library cards 202x114 at (330, 108).
mod at {
    pub const CARD0: (f32, f32) = (175.0, 165.0);
    pub const EMPTY_OPEN: (f32, f32) = (448.0, 468.0);
    pub const EMPTY_ADD: (f32, f32) = (567.0, 468.0);
    pub const EMPTY_NETWORK: (f32, f32) = (707.0, 468.0);
    pub const RAIL_HOME: (f32, f32) = (25.0, 61.0);
    pub const RAIL_MUSIC: (f32, f32) = (25.0, 145.0);
    pub const RAIL_NETWORK: (f32, f32) = (25.0, 187.0);
    pub const RAIL_TV: (f32, f32) = (25.0, 229.0);
    pub const RAIL_PLAYLISTS: (f32, f32) = (25.0, 271.0);
    pub const RAIL_RECENT: (f32, f32) = (25.0, 313.0);
    pub const PLAY: (f32, f32) = (69.0, 696.0);
    pub const SEEK: (f32, f32) = (465.0, 696.0);
    pub const VOLUME: (f32, f32) = (858.0, 696.0);
    pub const MUTE: (f32, f32) = (818.0, 696.0);
    pub const QUICK: (f32, f32) = (1066.0, 696.0);
    pub const LIST: (f32, f32) = (1102.0, 696.0);
    pub const EQ: (f32, f32) = (957.0, 696.0);
    pub const SUBTITLES: (f32, f32) = (993.0, 696.0);
    pub const SETTINGS: (f32, f32) = (1029.0, 696.0);
    pub const TITLE_MIN: (f32, f32) = (972.0, 17.0);
    pub const TITLE_MAX: (f32, f32) = (1016.0, 17.0);
    pub const TITLE_FULL: (f32, f32) = (1060.0, 17.0);
    pub const TITLE_CLOSE: (f32, f32) = (1104.0, 17.0);
    pub const SET_GENERAL: (f32, f32) = (175.0, 148.0);
    pub const SET_CLOSE: (f32, f32) = (985.0, 77.0);
    pub const SET_LIGHT: (f32, f32) = (487.0, 167.0);
    pub const SET_DARK: (f32, f32) = (377.0, 167.0);
}

/// Rail and bottom bar glyph box in logical px (the 24 px icon scaled so its glyph is about 14 px).
const RAIL_GLYPH_PX: f32 = 18.7;

/// The file list the open-files button gets in the UI self-test (the native dialog would block CI).
static TEST_PICK: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

/// One UI self-test case. `act` clicks the control with a pointer press, or calls its callback
/// directly, and returns a number. After `wait_ms`, `check` reads the state and compares it.
/// `quits` marks the close button: the case is recorded right after it runs.
struct UiCase {
    name: &'static str,
    act: fn(&MainWindow, &Rc<RefCell<App>>) -> i64,
    check: fn(&MainWindow, &Rc<RefCell<App>>, i64) -> Result<String, String>,
    wait_ms: u64,
    quits: bool,
}

/// Sends a pointer move, press and release at a window position, as a mouse click does.
fn click(ui: &MainWindow, pos: (f32, f32)) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(pos.0, pos.1);
    let w = ui.window();
    w.dispatch_event(WindowEvent::PointerMoved { position });
    w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

fn playing_now(app: &Rc<RefCell<App>>) -> bool {
    app.borrow().player.as_ref().is_some_and(|p| p.is_playing())
}

fn frames_now(app: &Rc<RefCell<App>>) -> u64 {
    app.borrow().player.as_ref().map_or(0, |p| p.frame_count())
}

fn window_is_maximized(ui: &MainWindow) -> bool {
    ui.window().with_winit_window(|w| w.is_maximized()).unwrap_or(false)
}

fn window_is_minimized(ui: &MainWindow) -> bool {
    ui.window().with_winit_window(|w| w.is_minimized()).flatten().unwrap_or(false)
}

/// Passes when a boolean changed compared with `before` (0 or 1).
fn changed(before: i64, now: bool, what: &str) -> Result<String, String> {
    if (before != 0) != now {
        Ok(format!("{what} changed"))
    } else {
        Err(format!("{what} did not change"))
    }
}

/// The cases, in the order they run. Later cases depend on the state the earlier ones leave.
fn ui_cases() -> Vec<UiCase> {
    vec![
        UiCase {
            name: "Library card opens the clip",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::CARD0);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_view() == 1 && ui.get_current() == 0 {
                    Ok("player view, item 0".into())
                } else {
                    Err(format!("view {}, current {}", ui.get_view(), ui.get_current()))
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Video frames reach the window",
            act: |_: &MainWindow, _: &Rc<RefCell<App>>| 0,
            check: |_: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let n = frames_now(a);
                if n > 0 {
                    Ok(format!("{n} frames"))
                } else {
                    Err("no video frames arrived".into())
                }
            },
            wait_ms: 1200,
            quits: false,
        },
        UiCase {
            name: "Play / pause button",
            act: |ui: &MainWindow, a: &Rc<RefCell<App>>| {
                let before = playing_now(a) as i64;
                click(ui, at::PLAY);
                before
            },
            check: |_: &MainWindow, a: &Rc<RefCell<App>>, b: i64| changed(b, playing_now(a), "playing state"),
            wait_ms: 400,
            quits: false,
        },
        UiCase {
            name: "Play / pause button, second press",
            act: |ui: &MainWindow, a: &Rc<RefCell<App>>| {
                let before = playing_now(a) as i64;
                click(ui, at::PLAY);
                before
            },
            check: |_: &MainWindow, a: &Rc<RefCell<App>>, b: i64| changed(b, playing_now(a), "playing state"),
            wait_ms: 400,
            quits: false,
        },
        UiCase {
            name: "Seek bar jumps to the middle",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SEEK);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let p = ui.get_progress();
                if (0.2..=0.8).contains(&p) {
                    Ok(format!("progress {:.0}%", p * 100.0))
                } else {
                    Err(format!("progress {:.0}% after the click", p * 100.0))
                }
            },
            wait_ms: 500,
            quits: false,
        },
        UiCase {
            name: "Mute button",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_muted() as i64;
                click(ui, at::MUTE);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_muted(), "mute"),
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Mute button, second press",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_muted() as i64;
                click(ui, at::MUTE);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_muted(), "mute"),
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Volume bar sets the volume",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::VOLUME);
                0
            },
            check: |ui: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let v = ui.get_volume();
                let stored = a.borrow().cfg.volume;
                if (15.0..=27.0).contains(&v) && stored == v.round() as i32 {
                    Ok(format!("volume {v:.0}"))
                } else {
                    Err(format!("volume {v:.0}, stored {stored}"))
                }
            },
            wait_ms: 100,
            quits: false,
        },
        UiCase {
            name: "Quick settings button opens the side panel",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_quick_open() as i64;
                click(ui, at::QUICK);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_quick_open(), "quick panel"),
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Quick settings button closes the side panel",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_quick_open() as i64;
                click(ui, at::QUICK);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_quick_open(), "quick panel"),
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Speed selector (called directly)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_speed_text().to_string();
                ui.invoke_cycle_speed();
                before.len() as i64
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let s = ui.get_speed_text().to_string();
                if s.ends_with('x') {
                    Ok(format!("speed now {s}"))
                } else {
                    Err(format!("speed text is '{s}'"))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Next track (called directly)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_current() as i64;
                ui.invoke_next_track();
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| {
                if ui.get_current() as i64 == b + 1 {
                    Ok("item 1 playing".into())
                } else {
                    Err(format!("current {}, expected {}", ui.get_current(), b + 1))
                }
            },
            wait_ms: 300,
            quits: false,
        },
        UiCase {
            name: "Previous track (called directly)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_current() as i64;
                ui.invoke_prev_track();
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| {
                if ui.get_current() as i64 == b - 1 {
                    Ok("item 0 playing".into())
                } else {
                    Err(format!("current {}, expected {}", ui.get_current(), b - 1))
                }
            },
            wait_ms: 300,
            quits: false,
        },
        UiCase {
            name: "Open files button (file list, test file)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::LIST);
                0
            },
            check: |ui: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let n = a.borrow().queue.len();
                if n == 1 && ui.get_view() == 1 {
                    Ok("the test file replaces the queue".into())
                } else {
                    Err(format!("queue {n}, view {}", ui.get_view()))
                }
            },
            wait_ms: 300,
            quits: false,
        },
        UiCase {
            name: "Subtitles button opens settings on Subtitles",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SUBTITLES);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 2 && ui.get_settings_page() == 3 {
                    Ok("settings, Subtitles page".into())
                } else {
                    Err(format!("overlay {}, page {}", ui.get_overlay(), ui.get_settings_page()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: General tab",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_GENERAL);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_settings_page() == 0 {
                    Ok("General page".into())
                } else {
                    Err(format!("page {}", ui.get_settings_page()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: Light theme",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_LIGHT);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.global::<Pal>().get_light() {
                    Ok("light colours".into())
                } else {
                    Err("light colours not set".into())
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: Dark theme",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_DARK);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if !ui.global::<Pal>().get_light() {
                    Ok("dark colours".into())
                } else {
                    Err("dark colours not set".into())
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: Close button",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_CLOSE);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 0 {
                    Ok("settings closed".into())
                } else {
                    Err(format!("overlay {}", ui.get_overlay()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Equalizer button opens settings on Equalizer",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::EQ);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 2 && ui.get_settings_page() == 4 {
                    Ok("settings, Equalizer page".into())
                } else {
                    Err(format!("overlay {}, page {}", ui.get_overlay(), ui.get_settings_page()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: Close button (from Equalizer)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_CLOSE);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 0 {
                    Ok("settings closed".into())
                } else {
                    Err(format!("overlay {}", ui.get_overlay()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Onboarding finish, light (called directly)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_finish_onboarding(true);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.global::<Pal>().get_light() && ui.get_overlay() == 0 {
                    Ok("light, overlay closed".into())
                } else {
                    Err("light not applied".into())
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Onboarding finish, dark (called directly)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_finish_onboarding(false);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if !ui.global::<Pal>().get_light() {
                    Ok("dark".into())
                } else {
                    Err("dark not applied".into())
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Icon rail: music, network, TV, playlists, recent",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::RAIL_MUSIC);
                click(ui, at::RAIL_NETWORK);
                click(ui, at::RAIL_TV);
                click(ui, at::RAIL_PLAYLISTS);
                click(ui, at::RAIL_RECENT);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let s = ui.get_status().to_string();
                if !s.is_empty() {
                    Ok(format!("shows '{s}'"))
                } else {
                    Err("clicks gave no response".into())
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Icon rail: library button",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::RAIL_HOME);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_view() == 0 && ui.get_status().to_string().is_empty() {
                    Ok("library view".into())
                } else {
                    Err(format!("view {}", ui.get_view()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Title bar: maximise",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = window_is_maximized(ui) as i64;
                click(ui, at::TITLE_MAX);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, window_is_maximized(ui), "maximised"),
            wait_ms: 500,
            quits: false,
        },
        UiCase {
            name: "Title bar: restore from maximised",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = window_is_maximized(ui) as i64;
                click(ui, at::TITLE_MAX);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, window_is_maximized(ui), "maximised"),
            wait_ms: 500,
            quits: false,
        },
        UiCase {
            name: "Title bar: full screen",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_fullscreen() as i64;
                click(ui, at::TITLE_FULL);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_fullscreen(), "full screen"),
            wait_ms: 200,
            quits: false,
        },
        UiCase {
            name: "Title bar: leave full screen",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let before = ui.get_fullscreen() as i64;
                click(ui, at::TITLE_FULL);
                before
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, b: i64| changed(b, ui.get_fullscreen(), "full screen"),
            wait_ms: 200,
            quits: false,
        },
        UiCase {
            name: "Title bar: minimise",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::TITLE_MIN);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if window_is_minimized(ui) {
                    Ok("window minimised".into())
                } else {
                    Err("window did not minimise".into())
                }
            },
            wait_ms: 500,
            quits: false,
        },
        UiCase {
            name: "Title bar: restore from minimised",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                let _ = ui.window().with_winit_window(|w| w.set_minimized(false));
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if !window_is_minimized(ui) {
                    Ok("window restored".into())
                } else {
                    Err("window still minimised".into())
                }
            },
            wait_ms: 500,
            quits: false,
        },
        UiCase {
            name: "Library: Add folder scans the folder",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_add_folder();
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let items = ui.get_items();
                let titles: Vec<String> = (0..items.row_count())
                    .filter_map(|i| items.row_data(i))
                    .map(|r| r.title.to_string())
                    .collect();
                let count = ui.get_count_text().to_string();
                if titles.len() == 2 && titles.iter().any(|t| t.contains("Scan")) && count == "2 files" {
                    Ok(format!("{} files found: {}", titles.len(), titles.join(", ")))
                } else {
                    Err(format!("{} items {:?}, count text '{count}'", titles.len(), titles))
                }
            },
            wait_ms: 1500,
            quits: false,
        },
        UiCase {
            name: "Library: scan reads the length of the mp4 file",
            act: |_: &MainWindow, _: &Rc<RefCell<App>>| 0,
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let items = ui.get_items();
                let durs: Vec<String> = (0..items.row_count())
                    .filter_map(|i| items.row_data(i))
                    .filter(|r| r.title.contains("Scan"))
                    .map(|r| r.dur.to_string())
                    .filter(|d| d.contains(':'))
                    .collect();
                if !durs.is_empty() {
                    Ok(format!("length {}", durs[0]))
                } else {
                    Err("no length read for the mp4 copy".into())
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Library: libVLC reads the length of the mkv file",
            act: |_: &MainWindow, _: &Rc<RefCell<App>>| 0,
            check: |ui: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let items = ui.get_items();
                let dur = (0..items.row_count())
                    .filter_map(|i| items.row_data(i))
                    .find(|r| r.title.contains("Second"))
                    .map(|r| r.dur.to_string())
                    .unwrap_or_default();
                let saved = a.borrow().cfg.durations.values().any(|ms| *ms > 0);
                if dur.contains(':') && saved {
                    Ok(format!("length {dur}, kept in settings"))
                } else {
                    Err(format!("length '{dur}', kept in settings: {saved}"))
                }
            },
            wait_ms: 4000,
            quits: false,
        },
        UiCase {
            name: "Equalizer: sliders set a band and clamp to 12 dB",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_eq_changed(3, 6.0);
                ui.invoke_eq_changed(4, 99.0);
                0
            },
            check: |ui: &MainWindow, app: &Rc<RefCell<App>>, _: i64| {
                let eq = ui.get_eq();
                let label = ui.get_eq_labels().row_data(3).map(|s| s.to_string()).unwrap_or_default();
                let stored = app.borrow().cfg.eq.clone();
                if eq.row_data(3) == Some(6.0) && eq.row_data(4) == Some(12.0) && label == "6.0 dB" && stored[3] == 6.0 && stored[4] == 12.0 {
                    Ok("band 3 at 6.0 dB, band 4 clamped to 12 dB".into())
                } else {
                    Err(format!("eq {:?}, label '{label}', stored {:?}", eq.row_data(3), &stored[3..5]))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Settings: theme and equalizer reload from disk",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_theme_changed(true);
                0
            },
            check: |_: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let in_test = config::config_path().is_some_and(|p| p.to_string_lossy().contains("vela-selftest"));
                let c = config::load();
                if in_test && !c.dark && c.eq[3] == 6.0 && c.library_folders.iter().any(|f| f.contains("library")) {
                    Ok("light theme, band 3 and the library folder were saved".into())
                } else {
                    Err(format!("test folder {in_test}, dark {}, band 3 {}, folders {}", c.dark, c.eq[3], c.library_folders.len()))
                }
            },
            wait_ms: 50,
            quits: false,
        },
        UiCase {
            name: "Resume: start-up rules pick the saved place",
            act: |_: &MainWindow, _: &Rc<RefCell<App>>| 0,
            check: |_: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                let lib = TEST_FOLDER.get().cloned().unwrap_or_default();
                let real = lib.join("Scan Test.mp4");
                let mut cfg = config::Config::default();
                cfg.last_file = Some(real.display().to_string());
                cfg.last_pos_ms = 12_000;
                let mid = resume_target(&cfg, |p| p.is_file()) == Some((real.clone(), 12_000));
                cfg.last_pos_ms = 3_000;
                let early = resume_target(&cfg, |p| p.is_file()).is_none();
                cfg.last_pos_ms = 12_000;
                cfg.last_file = Some(lib.join("gone.mp4").display().to_string());
                let missing = resume_target(&cfg, |p| p.is_file()).is_none();
                cfg.last_file = Some(real.display().to_string());
                cfg.last_pos_ms = 16_000;
                cfg.durations.insert(real.display().to_string(), 20_000);
                let near_end = resume_target(&cfg, |p| p.is_file()).is_none();
                if mid && early && missing && near_end {
                    Ok("saved place kept, early, missing and near-end starts skipped".into())
                } else {
                    Err(format!("middle {mid}, early {early}, missing {missing}, near end {near_end}"))
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Resume: the clip opens paused at the saved place",
            act: |ui: &MainWindow, a: &Rc<RefCell<App>>| {
                let lib = TEST_FOLDER.get().cloned().unwrap_or_default();
                a.borrow_mut().queue = vec![lib.join("Scan Test.mp4")];
                play_at(ui, a, 0, Some(2500));
                0
            },
            check: |_: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let app = a.borrow();
                let Some(p) = app.player.as_ref() else {
                    return Err("no player was created".into());
                };
                let (t, playing, pending) = (p.time_ms(), p.is_playing(), p.pending_resume_ms());
                if !playing && pending.is_none() && (t - 2500).abs() <= 1000 {
                    Ok(format!("paused at {t} ms"))
                } else {
                    Err(format!("playing {playing}, at {t} ms, still moving to {pending:?}"))
                }
            },
            wait_ms: 3000,
            quits: false,
        },
        UiCase {
            name: "Settings: gear button opens settings",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SETTINGS);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 2 {
                    Ok("settings open".into())
                } else {
                    Err(format!("overlay {}", ui.get_overlay()))
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Settings: Close button (from the gear)",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::SET_CLOSE);
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_overlay() == 0 {
                    Ok("settings closed".into())
                } else {
                    Err(format!("overlay {}", ui.get_overlay()))
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Network dialog: text without an address is refused",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_open_network("hello there".into());
                0
            },
            check: |ui: &MainWindow, _: &Rc<RefCell<App>>, _: i64| {
                if ui.get_net_error() == "No valid URL entered" {
                    Ok("message shown".into())
                } else {
                    Err(format!("message was {:?}", ui.get_net_error().to_string()))
                }
            },
            wait_ms: 0,
            quits: false,
        },
        UiCase {
            name: "Network dialog: an address plays as a stream",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                ui.invoke_open_network("http://127.0.0.1:9/stream.m3u8".into());
                0
            },
            check: |ui: &MainWindow, a: &Rc<RefCell<App>>, _: i64| {
                let title = ui.get_now_title().to_string();
                let streaming = a.borrow().streaming;
                if ui.get_view() == 1 && title.contains("127.0.0.1") && streaming && ui.get_current() == -1 {
                    Ok("player view, stream".into())
                } else {
                    Err(format!("view {}, title {title:?}, streaming {streaming}", ui.get_view()))
                }
            },
            wait_ms: 300,
            quits: false,
        },
        UiCase {
            name: "Title bar: close button quits",
            act: |ui: &MainWindow, _: &Rc<RefCell<App>>| {
                click(ui, at::TITLE_CLOSE);
                0
            },
            check: |_: &MainWindow, _: &Rc<RefCell<App>>, _: i64| Ok("quit requested".into()),
            wait_ms: 0,
            quits: true,
        },
    ]
}

/// The UI self-test state: the cases, the next one to run, and the result rows.
struct UiRun {
    cases: Vec<UiCase>,
    idx: usize,
    before: Option<i64>,
    due: Instant,
    rows: Vec<(bool, &'static str, String)>,
}

/// `--selftest-ui <clip>`: runs the real window with the software renderer and clicks every
/// control with pointer events (or calls its callback where no button position is known).
/// Each function gets one PASS or FAIL row. Exit 8 when any row fails, so CI fails.
fn selftest_ui(file: Option<&str>) -> i32 {
    let Some(file) = file else {
        eprintln!("usage: --selftest-ui <clip>");
        return 2;
    };
    CHECK.store(true, Ordering::SeqCst);
    // Settings and the library folder live in a temporary folder, never in the user's profile.
    let work = std::env::temp_dir().join("vela-selftest");
    let _ = std::fs::remove_dir_all(&work);
    let lib = work.join("library");
    let _ = std::fs::create_dir_all(lib.join("sub"));
    config::use_test_folder(&work);
    let _ = TEST_FOLDER.set(lib.clone());
    diag::start_watchdog();
    let ui = match MainWindow::new() {
        Ok(u) => u,
        Err(e) => {
            eprintln!("selftest: window could not be created: {e}");
            return 2;
        }
    };
    let clip = PathBuf::from(file);
    // The scan folder holds two copies of the clip (one nested) and a file that is not media.
    let _ = std::fs::copy(&clip, lib.join("Scan Test.mp4"));
    let _ = std::fs::copy(&clip, lib.join("sub").join("Second.mkv"));
    let _ = std::fs::write(lib.join("notes.txt"), "not media");
    let _ = TEST_PICK.set(vec![clip.clone()]);
    // Two copies of the clip, so next and previous have somewhere to go.
    let files = vec![clip.clone(), clip];
    ui.global::<Pal>().set_light(false);
    ui.set_overlay(0);
    ui.set_status(SharedString::default());
    ui.set_volume(50.0);
    let rows = rows_for(&files);
    set_items(&ui, &rows);
    set_library_meta(&ui, &["Videos"], rows.len());
    let app = new_app(config::load(), files);
    wire(&ui, &app);
    let _tick = start_timer(&ui, &app);
    // The rail glyph size is logged now; the window size is read after the first layout pass.
    say(format_args!("UI self-test: rail glyph box {RAIL_GLYPH_PX:.1} px (design 18.7 px, glyph about 14 px)"));
    let size_log = Timer::default();
    {
        let weak = ui.as_weak();
        size_log.start(TimerMode::SingleShot, Duration::from_millis(300), move || {
            if let Some(ui) = weak.upgrade() {
                let logical = ui.window().size().to_logical(ui.window().scale_factor());
                say(format_args!("UI self-test: default window {:.0} x {:.0} logical px (design 1126 x 720)", logical.width, logical.height));
            }
        });
    }

    let cases = ui_cases();
    let total = cases.len();
    let run = Rc::new(RefCell::new(UiRun { cases, idx: 0, before: None, due: Instant::now(), rows: Vec::new() }));
    let runner = Timer::default();
    {
        let (weak, a, run) = (ui.as_weak(), app.clone(), run.clone());
        runner.start(TimerMode::Repeated, Duration::from_millis(50), move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut r = run.borrow_mut();
            if Instant::now() < r.due {
                return;
            }
            let i = r.idx;
            if i >= r.cases.len() {
                let _ = slint::quit_event_loop();
                return;
            }
            let (name, act, check, wait, quits) = {
                let c = &r.cases[i];
                (c.name, c.act, c.check, c.wait_ms, c.quits)
            };
            let Some(before) = r.before else {
                let before = act(&ui, &a);
                r.before = Some(before);
                r.due = Instant::now() + Duration::from_millis(wait);
                if quits {
                    r.rows.push((true, name, "quit requested".into()));
                    r.idx = r.cases.len();
                }
                return;
            };
            r.before = None;
            let (ok, detail) = match check(&ui, &a, before) {
                Ok(s) => (true, s),
                Err(s) => (false, s),
            };
            r.rows.push((ok, name, detail));
            r.idx = i + 1;
            r.due = Instant::now();
        });
    }
    // Safety net: if a case never finishes, quit after two minutes; the missing rows count as FAIL.
    let limit = Timer::default();
    {
        let weak = ui.as_weak();
        limit.start(TimerMode::SingleShot, Duration::from_secs(120), move || {
            let _ = weak.upgrade();
            let _ = slint::quit_event_loop();
        });
    }
    if let Err(e) = ui.show().and_then(|_| slint::run_event_loop()) {
        eprintln!("selftest: window failed: {e}");
        return 2;
    }
    drop(runner);
    drop(limit);
    diag::summary("selftest ui");
    let r = run.borrow();
    let (mut pass, mut fail) = (0usize, 0usize);
    say(format_args!("UI self-test: one row per function"));
    for (ok, name, detail) in &r.rows {
        if *ok {
            pass += 1;
        } else {
            fail += 1;
        }
        say(format_args!("{} | {} | {}", if *ok { "PASS" } else { "FAIL" }, name, detail));
    }
    let missing = total - r.rows.len();
    if missing > 0 {
        fail += missing;
        say(format_args!("FAIL | not finished | {missing} of {total} cases did not run"));
    }
    say(format_args!("UI self-test: {pass} PASS, {fail} FAIL, {total} functions"));
    if fail > 0 {
        8
    } else {
        0
    }
}

/// Turns the state after the window run into an exit code and one line of text.
fn window_report(st: &App, status: &str) -> (i32, String) {
    if !status.is_empty() {
        return (5, format!("selftest: {status}"));
    }
    let has_file = !st.queue.is_empty();
    let Some(p) = st.player.as_ref() else {
        return if has_file {
            (3, "selftest: player was not created".into())
        } else {
            (0, "window opened".into())
        };
    };
    if p.state() == vlc::STATE_ERROR {
        return (5, "selftest: playback error".into());
    }
    if !has_file {
        return (0, "window opened".into());
    }
    let frames = p.frame_count();
    if frames == 0 {
        return (6, format!("selftest: window played but no video frames arrived, state {}", p.state()));
    }
    (0, format!("window played about {} ms, frames {frames}", p.time_ms()))
}

/// Prints one line for the self-test. A closed or missing pipe must not panic the
/// program (a GUI-subsystem exe can lose its pipe early), so write errors are ignored.
fn say(text: std::fmt::Arguments) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// Mutable app state. Everything runs on the UI thread.
/// `player` is declared before `inst` so it is dropped first.
struct App {
    player: Option<vlc::Player>,
    inst: Option<vlc::Instance>,
    cfg: config::Config,
    queue: Vec<PathBuf>,
    qpos: usize,
    speed: usize,
    /// True while a network stream plays. The library queue is then not the playing source.
    streaming: bool,
    /// libVLC and the player, started on a background thread. Taken once they arrive.
    prewarm: Option<std::sync::mpsc::Receiver<Result<(vlc::Instance, vlc::Player), String>>>,
    /// An open that waits for libVLC to be ready.
    pending: Option<Pending>,
    /// When the last open was requested; cleared at its first frame (timing log).
    opened_at: Option<Instant>,
}

fn new_app(cfg: config::Config, queue: Vec<PathBuf>) -> Rc<RefCell<App>> {
    let speed = cfg.speed.min(SPEEDS.len() - 1);
    // Lengths found in earlier sessions are known from the start.
    DURATIONS.with(|d| d.borrow_mut().extend(cfg.durations.iter().map(|(k, v)| (PathBuf::from(k), *v))));
    Rc::new(RefCell::new(App {
        player: None,
        inst: None,
        cfg,
        queue,
        qpos: 0,
        speed,
        streaming: false,
        prewarm: None,
        pending: None,
        opened_at: None,
    }))
}

/// Shows the equalizer values on the sliders: the number and the label under each slider.
fn show_eq(ui: &MainWindow, values: &[f32]) {
    ui.set_eq(ModelRc::new(VecModel::from(values.to_vec())));
    let labels: Vec<SharedString> = values.iter().map(|v| SharedString::from(format!("{v:.1} dB").as_str())).collect();
    ui.set_eq_labels(ModelRc::new(VecModel::from(labels)));
}

/// "m:ss" for files under an hour, "h:mm:ss" for longer ones.
fn fmt_dur(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

/// Scans the folders on a worker thread. Durations are read there too, and only once per file.
/// The grid is updated later, on the UI thread, when the scan has finished.
fn start_scan(ui: &MainWindow, app: &Rc<RefCell<App>>, folders: Vec<String>, crumbs: Vec<String>) {
    let generation = SCAN_GEN.with(|g| {
        let n = g.get() + 1;
        g.set(n);
        n
    });
    APP.with(|s| *s.borrow_mut() = Some(app.clone()));
    ui.set_count_text(SharedString::from("Scanning folders..."));
    let known: HashMap<PathBuf, i64> = DURATIONS.with(|d| d.borrow().clone());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let paths = library::scan(&folders);
        let found: Vec<(PathBuf, Option<i64>)> = paths
            .into_iter()
            .map(|p| {
                let dur = match known.get(&p) {
                    Some(ms) => Some(*ms),
                    None => media_info::mp4_duration_ms(&p),
                };
                (p, dur)
            })
            .collect();
        let missing: Vec<PathBuf> = found.iter().filter(|(_, d)| d.is_none()).map(|(p, _)| p.clone()).take(MAX_PROBES).collect();
        let probe_weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let app = APP.with(|s| s.borrow().clone());
            if let Some(app) = app {
                apply_scan(&ui, &app, generation, found, &crumbs);
            }
        });
        probe_in_background(probe_weak, generation, missing);
    });
}

/// Asks libVLC for the lengths the header could not give. Runs on the scan thread, after the
/// grid has been shown, so the list fills in as the lengths arrive.
fn probe_in_background(weak: slint::Weak<MainWindow>, generation: u64, missing: Vec<PathBuf>) {
    if missing.is_empty() {
        return;
    }
    let mut batch: Vec<(PathBuf, Option<i64>)> = Vec::new();
    let result = vlc::probe_lengths(&missing, PROBE_TIMEOUT, |path, ms| {
        batch.push((path.to_path_buf(), ms));
        if batch.len() >= PROBE_BATCH {
            send_probed(&weak, generation, std::mem::take(&mut batch));
        }
    });
    if let Err(e) = result {
        diag::log(&format!("lengths were not read with libVLC: {e}"));
    }
    send_probed(&weak, generation, batch);
}

fn send_probed(weak: &slint::Weak<MainWindow>, generation: u64, items: Vec<(PathBuf, Option<i64>)>) {
    if items.is_empty() {
        return;
    }
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            apply_probed(&ui, generation, items);
        }
    });
}

/// UI thread. Shows the lengths that were found and keeps them in the settings file.
fn apply_probed(ui: &MainWindow, generation: u64, items: Vec<(PathBuf, Option<i64>)>) {
    if SCAN_GEN.with(|g| g.get()) != generation {
        return; // a newer scan has started
    }
    let found: Vec<(PathBuf, i64)> = items.into_iter().filter_map(|(p, ms)| ms.map(|ms| (p, ms))).collect();
    if found.is_empty() {
        return;
    }
    DURATIONS.with(|d| {
        let mut d = d.borrow_mut();
        for (p, ms) in &found {
            d.insert(p.clone(), *ms);
        }
    });
    let rows: Vec<Row> = SHOWN.with(|shown| {
        let mut shown = shown.borrow_mut();
        for (p, ms) in &found {
            if let Some(entry) = shown.iter_mut().find(|(q, _)| q == p) {
                entry.1 = Some(*ms);
            }
        }
        shown.iter().map(|(p, dur)| (library::title_of(p), library::folder_of(p), dur.map(fmt_dur).unwrap_or_default())).collect()
    });
    set_items(ui, &rows);
    if let Some(app) = APP.with(|s| s.borrow().clone()) {
        {
            let mut st = app.borrow_mut();
            for (p, ms) in &found {
                st.cfg.durations.insert(p.display().to_string(), *ms);
            }
        }
        save(&app);
    }
}

/// Runs on the UI thread with the scan result.
fn apply_scan(ui: &MainWindow, app: &Rc<RefCell<App>>, generation: u64, found: Vec<(PathBuf, Option<i64>)>, crumbs: &[String]) {
    if SCAN_GEN.with(|g| g.get()) != generation {
        return; // a newer scan has started
    }
    DURATIONS.with(|d| {
        let mut d = d.borrow_mut();
        for (p, dur) in &found {
            if let Some(ms) = dur {
                d.insert(p.clone(), *ms);
            }
        }
    });
    SHOWN.with(|s| *s.borrow_mut() = found.clone());
    let mut paths = Vec::with_capacity(found.len());
    let mut rows: Vec<Row> = Vec::with_capacity(found.len());
    for (p, dur) in found {
        rows.push((library::title_of(&p), library::folder_of(&p), dur.map(fmt_dur).unwrap_or_default()));
        paths.push(p);
    }
    set_items(ui, &rows);
    let crumb_refs: Vec<&str> = crumbs.iter().map(|c| c.as_str()).collect();
    set_library_meta(ui, &crumb_refs, rows.len());
    let mut st = app.borrow_mut();
    // Keep the playing file's queue when a file was opened directly and is not in the library.
    let current = st.queue.get(st.qpos).cloned();
    match current.and_then(|c| paths.iter().position(|p| *p == c)) {
        Some(i) => {
            st.queue = paths;
            st.qpos = i;
        }
        None if st.player.is_none() => st.queue = paths,
        None => {}
    }
}

/// Clock text in hours:minutes:seconds, always two digits per field.
fn fmt_time(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    format!("{h:02}:{m:02}:{sec:02}")
}

/// Card positions relative to the content area. Five columns of 210 px fit the 1076 px grid width.
fn card_pos(i: usize) -> (f32, f32) {
    let col = (i % 5) as f32;
    let row = (i / 5) as f32;
    (24.0 + col * 210.0, 74.0 + row * 162.0)
}

/// Breadcrumb of the library: "Videos", then the last added folder when there is one.
fn library_crumbs(last_folder: Option<&str>) -> Vec<String> {
    let mut crumbs = vec!["Videos".to_string()];
    if let Some(name) = last_folder.and_then(|f| Path::new(f).file_name()) {
        crumbs.push(name.to_string_lossy().into_owned());
    }
    crumbs
}

/// One row for the library grid and side list: (file name, folder, badge text).
type Row = (String, String, String);

/// Sample rows for the player and settings screenshots only. The app never shows them.
fn screenshot_rows() -> Vec<Row> {
    let names = [
        "Nebula_S01E01.mp4",
        "Nebula_S01E02.mp4",
        "Nebula_S01E03.mp4",
        "Nebula_S01E04.mp4",
        "Nebula_S01E05.mp4",
        "Nebula_S01E06.mp4",
        "Aurora.mp4",
        "Fractal_Dreams.mkv",
        "Game_of_Life.mp4",
    ];
    names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let dur = if i < 6 { "0:08".to_string() } else { String::new() };
            (n.to_string(), "Series".to_string(), dur)
        })
        .collect()
}

/// Side list used by the player screenshot: the three current titles.
fn player_rows() -> Vec<Row> {
    screenshot_rows().into_iter().skip(6).collect()
}

fn rows_for(paths: &[PathBuf]) -> Vec<Row> {
    paths
        .iter()
        .map(|p| (library::title_of(p), library::folder_of(p), String::new()))
        .collect()
}

fn set_items(ui: &MainWindow, rows: &[Row]) {
    let items: Vec<LibItem> = rows
        .iter()
        .enumerate()
        .map(|(i, (title, folder, dur))| {
            let (x, y) = card_pos(i);
            LibItem {
                title: SharedString::from(title.as_str()),
                folder: SharedString::from(folder.as_str()),
                thumb: (i % 4) as i32,
                kind: 1,
                dur: SharedString::from(dur.as_str()),
                x,
                y,
            }
        })
        .collect();
    ui.set_items(ModelRc::new(VecModel::from(items)));
}

/// Breadcrumb, count and search-bar text for the library toolbar.
fn set_library_meta(ui: &MainWindow, crumbs: &[&str], count: usize) {
    let parts: Vec<SharedString> = crumbs.iter().map(|c| SharedString::from(*c)).collect();
    ui.set_crumbs(ModelRc::new(VecModel::from(parts)));
    ui.set_crumb(SharedString::from(crumbs.last().copied().unwrap_or("Library")));
    let label = if count == 1 { "1 file".to_string() } else { format!("{count} files") };
    ui.set_count_text(SharedString::from(label.as_str()));
}

/// Makes the given files the queue (library grid and side list) and plays the first one.
/// Used by the Open button and by drag and drop.
fn open_paths(ui: &MainWindow, app: &Rc<RefCell<App>>, picked: Vec<PathBuf>) {
    if picked.is_empty() {
        return;
    }
    let rows = rows_for(&picked);
    set_items(ui, &rows);
    set_library_meta(ui, &["Videos"], rows.len());
    {
        let mut st = app.borrow_mut();
        st.queue = picked;
        st.streaming = false;
    }
    play_index(ui, app, 0);
}

fn play_index(ui: &MainWindow, app: &Rc<RefCell<App>>, idx: usize) {
    play_at(ui, app, idx, None);
}

/// Where libVLC reads from: a file on disk, or a network address from the dialog.
enum Source<'a> {
    File(&'a Path),
    Url(&'a str),
}

/// Plays queue item `idx`. With `resume`, the file opens paused at that position and the
/// window stays on the library, so the start-up resume does not jump into the player.
fn play_at(ui: &MainWindow, app: &Rc<RefCell<App>>, idx: usize, resume: Option<i64>) {
    let path = app.borrow().queue.get(idx).cloned();
    let Some(path) = path else {
        return;
    };
    app.borrow_mut().qpos = idx;
    diag::stage(&format!("opening item {idx}"));
    // A failure is already shown in the status line.
    let _ = play_source(ui, app, Source::File(path.as_path()), resume, Some(idx));
}

/// Plays the first valid address of the Network stream dialog text. Returns the message to show otherwise.
fn open_network(ui: &MainWindow, app: &Rc<RefCell<App>>, text: &str) -> Result<(), String> {
    let Some(url) = text.split_whitespace().find(|u| is_network_url(u)) else {
        return Err("No valid URL entered".into());
    };
    play_source(ui, app, Source::Url(url), None, None)
}

/// The same schemes the original app accepts.
fn is_network_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    ["http://", "https://", "rtsp://", "rtmp://", "mms://"].iter().any(|p| l.starts_with(p))
}

/// An open that waits until libVLC is ready on its background thread.
struct Pending {
    src: PendingSrc,
    resume: Option<i64>,
    idx: Option<usize>,
}

enum PendingSrc {
    File(PathBuf),
    Url(String),
}

/// The arguments for libVLC. Video goes through the frame callback; audio is dummy in self-tests.
fn vlc_args() -> [&'static str; 5] {
    let aout = if CHECK.load(Ordering::SeqCst) { "--aout=dummy" } else { "--aout=any" };
    ["--intf=dummy", "--no-video-title-show", "--no-osd", "--vout=vmem", aout]
}

/// Starts libVLC and the player on a background thread, so the UI thread never waits for them.
/// `ensure_player` takes the result when it is ready.
fn start_prewarm(app: &Rc<RefCell<App>>) {
    let volume = app.borrow().cfg.volume;
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("vlc-prewarm".into()).spawn(move || {
        let started = Instant::now();
        let res = vlc::Instance::new(&vlc_args()).and_then(|inst| vlc::Player::new(&inst, volume).map(|p| (inst, p)));
        diag::log(&format!("libVLC and the player prepared in {} ms", started.elapsed().as_millis()));
        let _ = tx.send(res);
    });
    if spawned.is_ok() {
        app.borrow_mut().prewarm = Some(rx);
    }
}

/// Makes libVLC and the player ready. Returns Ok(false) while the background start is still running.
/// Without a background start (self-tests that skip it), creates them here.
fn ensure_player(a: &mut App) -> Result<bool, String> {
    if a.inst.is_some() && a.player.is_some() {
        return Ok(true);
    }
    let polled = a.prewarm.as_ref().map(|rx| rx.try_recv());
    match polled {
        Some(Ok(Ok((inst, player)))) => {
            a.prewarm = None;
            a.inst = Some(inst);
            a.player = Some(player);
            Ok(true)
        }
        Some(Ok(Err(e))) => {
            a.prewarm = None;
            Err(e)
        }
        Some(Err(std::sync::mpsc::TryRecvError::Empty)) => Ok(false),
        Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
            a.prewarm = None;
            Err("libVLC could not start.".into())
        }
        None => {
            let inst = vlc::Instance::new(&vlc_args())?;
            let player = vlc::Player::new(&inst, a.cfg.volume)?;
            a.inst = Some(inst);
            a.player = Some(player);
            Ok(true)
        }
    }
}

/// Runs an open that was waiting for libVLC, once it is ready. Called from tick.
fn poll_pending(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    let next = {
        let mut a = app.borrow_mut();
        if a.pending.is_none() {
            return;
        }
        match ensure_player(&mut *a) {
            Ok(true) => a.pending.take(),
            Ok(false) => None,
            Err(e) => {
                a.pending = None;
                ui.set_status(SharedString::from(e.as_str()));
                None
            }
        }
    };
    let Some(p) = next else {
        return;
    };
    match p.src {
        PendingSrc::File(path) => {
            let _ = play_source(ui, app, Source::File(path.as_path()), p.resume, p.idx);
        }
        PendingSrc::Url(url) => {
            let _ = play_source(ui, app, Source::Url(&url), None, None);
        }
    }
}

/// Opens a file or a network address in libVLC. On success the player view shows (unless this is
/// a resume). On failure the message goes to the status line and comes back as Err.
fn play_source(ui: &MainWindow, app: &Rc<RefCell<App>>, src: Source, resume: Option<i64>, idx: Option<usize>) -> Result<(), String> {
    let mut a = app.borrow_mut();
    let ready = match ensure_player(&mut *a) {
        Ok(ready) => ready,
        Err(e) => {
            diag::log(&format!("libVLC is not ready: {e}"));
            ui.set_status(SharedString::from(e.as_str()));
            return Err(e);
        }
    };
    if !ready {
        // libVLC is still starting in the background. tick() runs this open once it is ready.
        diag::stage("open waits for libVLC to start");
        let src = match src {
            Source::File(p) => PendingSrc::File(p.to_path_buf()),
            Source::Url(u) => PendingSrc::Url(u.to_string()),
        };
        a.pending = Some(Pending { src, resume, idx });
        return Ok(());
    }
    a.opened_at = Some(Instant::now());
    let rate = SPEEDS[a.speed];
    let Some(inst) = a.inst.take() else {
        return Err("The player is not ready.".into());
    };
    let is_url = matches!(src, Source::Url(_));
    let (title, opened) = match src {
        Source::File(path) => {
            let r = match (a.player.as_mut(), resume) {
                (Some(p), Some(ms)) => p.open_paused_at(&inst, path, ms),
                (Some(p), None) => p.open(&inst, path),
                (None, _) => Err("The player is not ready.".to_string()),
            };
            (library::title_of(path), r)
        }
        Source::Url(url) => {
            let r = match a.player.as_mut() {
                Some(p) => p.open_url(&inst, url),
                None => Err("The player is not ready.".to_string()),
            };
            (url.to_string(), r)
        }
    };
    let eq = a.cfg.eq.clone();
    if let Some(p) = a.player.as_ref() {
        p.set_rate(rate);
        p.set_equalizer(&eq);
    }
    a.inst = Some(inst);
    match opened {
        Ok(()) => {
            a.streaming = is_url;
            ui.set_now_title(SharedString::from(title.as_str()));
            ui.set_current(idx.map_or(-1, |i| i as i32));
            if resume.is_none() {
                ui.set_view(1);
            }
            ui.set_status(SharedString::default());
            Ok(())
        }
        Err(e) => {
            diag::log(&format!("open failed: {e}"));
            ui.set_status(SharedString::from(e.as_str()));
            Err(e)
        }
    }
}

fn push_frame(ui: &MainWindow, buf: SharedPixelBuffer<Rgba8Pixel>) {
    ui.set_video_frame(Image::from_rgba8(buf));
    ui.set_has_video(true);
}

fn tick(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    poll_pending(ui, app);
    let mut ended = false;
    let mut frame_now = false;
    {
        let a = app.borrow();
        let Some(p) = a.player.as_ref() else {
            return;
        };
        let t = p.time_ms();
        let len = p.length_ms();
        ui.set_time_text(SharedString::from(fmt_time(t).as_str()));
        ui.set_len_text(SharedString::from(fmt_time(len).as_str()));
        ui.set_progress(if len > 0 { (t as f32 / len as f32).clamp(0.0, 1.0) } else { 0.0 });
        ui.set_playing(p.is_playing());
        if p.state() == vlc::STATE_ENDED {
            ended = true;
        }
        diag::heartbeat();
        if let Some(buf) = p.take_frame() {
            push_frame(ui, buf);
            frame_now = true;
        }
        if let Some(e) = p.take_error() {
            ui.set_status(SharedString::from(e.as_str()));
        }
    }
    if frame_now {
        if let Some(t0) = app.borrow_mut().opened_at.take() {
            diag::log(&format!("first frame {} ms after the open request", t0.elapsed().as_millis()));
        }
    }
    if ended {
        let next = app.borrow().qpos + 1;
        if !app.borrow().streaming && next < app.borrow().queue.len() {
            play_index(ui, app, next);
        }
    }
}

thread_local! {
    /// Whether the window icon and the drag-and-drop hook are installed.
    static HOOKED: Cell<bool> = const { Cell::new(false) };
    /// Files dropped on the window, waiting for the UI tick to open them.
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// The Win32 window handle of the Slint window, for the icon.
fn hwnd_of(ui: &MainWindow) -> Option<isize> {
    let wh = ui.window().window_handle();
    let handle = wh.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Installs the window icon and the drop hook once the native window exists, then
/// opens whatever was dropped since the last tick.
fn window_hooks(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    if !HOOKED.with(|h| h.get()) {
        if !ui.window().has_winit_window() {
            return;
        }
        if let Some(hwnd) = hwnd_of(ui) {
            winapi::set_window_icon(hwnd);
            winapi::install_frameless(hwnd);
        }
        ui.window().on_winit_window_event(|_, event| {
            if let winit::event::WindowEvent::DroppedFile(p) = event {
                DROPPED.with(|d| d.borrow_mut().push(p.clone()));
            }
            EventResult::Propagate
        });
        HOOKED.with(|h| h.set(true));
    }
    winapi::set_metrics(ui.window().scale_factor(), ui.get_fullscreen());
    if let Some(hwnd) = hwnd_of(ui) {
        winapi::update_window_frame(hwnd);
    }
    let dropped = DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    if dropped.is_empty() {
        return;
    }
    let media: Vec<PathBuf> = dropped.into_iter().filter(|p| library::is_media(p)).collect();
    if media.is_empty() {
        ui.set_status(SharedString::from("This file type cannot be played."));
        return;
    }
    open_paths(ui, app, media);
}

/// Runs the 33 ms UI timer: window hooks first, then the playback state.
fn start_timer(ui: &MainWindow, app: &Rc<RefCell<App>>) -> Timer {
    let weak = ui.as_weak();
    let timer = Timer::default();
    let a = app.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(33), move || {
        if let Some(ui) = weak.upgrade() {
            window_hooks(&ui, &a);
            tick(&ui, &a);
        }
    });
    timer
}

fn save(app: &Rc<RefCell<App>>) {
    let a = app.borrow();
    let mut cfg = a.cfg.clone();
    // The file being played and its position, so the next start can pick them up.
    if let (Some(p), false) = (a.player.as_ref(), a.streaming) {
        if let Some(file) = a.queue.get(a.qpos) {
            cfg.last_file = Some(file.display().to_string());
            // A resume still moving to its saved place keeps that place, not the start.
            cfg.last_pos_ms = p.pending_resume_ms().unwrap_or_else(|| p.time_ms().max(0));
        }
    }
    if let Err(e) = config::save(&cfg) {
        diag::log(&format!("settings were not saved: {e}"));
    }
}

fn wire(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_open_item(move |i| {
        if let Some(ui) = weak.upgrade() {
            play_index(&ui, &a, i as usize);
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_toggle_play(move || {
        if let (Some(ui), Some(p)) = (weak.upgrade(), a.borrow().player.as_ref()) {
            p.toggle_pause();
            ui.set_playing(p.is_playing());
        }
    });

    let a = app.clone();
    ui.on_seek(move |f| {
        if let Some(p) = a.borrow().player.as_ref() {
            p.seek_fraction(f);
        }
    });

    let a = app.clone();
    ui.on_set_volume(move |v| {
        let mut st = a.borrow_mut();
        st.cfg.volume = v.round() as i32;
        let vol = st.cfg.volume;
        if let Some(p) = st.player.as_ref() {
            p.set_volume(vol);
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_toggle_mute(move || {
        if let Some(ui) = weak.upgrade() {
            let muted = !ui.get_muted();
            ui.set_muted(muted);
            if let Some(p) = a.borrow().player.as_ref() {
                p.set_mute(muted);
            }
        }
    });

    // The title bar and the window edges are handled natively (see winapi::install_frameless),
    // so there are no drag or resize callbacks here.
    let weak = ui.as_weak();
    ui.on_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| w.set_maximized(!w.is_maximized()));
        }
    });
    let weak = ui.as_weak();
    ui.on_minimize_window(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| w.set_minimized(true));
        }
    });
    let weak = ui.as_weak();
    ui.on_toggle_fullscreen(move || {
        if let Some(ui) = weak.upgrade() {
            let on = !ui.get_fullscreen();
            ui.set_fullscreen(on);
            ui.window().set_fullscreen(on);
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_next_track(move || {
        if let Some(ui) = weak.upgrade() {
            let next = a.borrow().qpos + 1;
            if next < a.borrow().queue.len() {
                play_index(&ui, &a, next);
            }
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_prev_track(move || {
        if let Some(ui) = weak.upgrade() {
            let cur = a.borrow().qpos;
            if cur > 0 {
                play_index(&ui, &a, cur - 1);
            }
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_cycle_speed(move || {
        if let Some(ui) = weak.upgrade() {
            let rate = {
                let mut st = a.borrow_mut();
                st.speed = (st.speed + 1) % SPEEDS.len();
                st.cfg.speed = st.speed;
                let rate = SPEEDS[st.speed];
                if let Some(p) = st.player.as_ref() {
                    p.set_rate(rate);
                }
                rate
            };
            save(&a);
            ui.set_speed_text(SharedString::from(format!("{rate}x").as_str()));
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_open_files(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        // The self-test replaces the native dialog, which would wait for a user forever on CI.
        let picked = if CHECK.load(Ordering::SeqCst) {
            TEST_PICK.get().cloned().unwrap_or_default()
        } else {
            rfd::FileDialog::new()
                .set_title("Open media")
                .add_filter("Media", library::MEDIA_EXTS)
                .pick_files()
                .unwrap_or_default()
        };
        open_paths(&ui, &a, picked);
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_add_folder(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        // The self-test uses a prepared folder: the native dialog would wait for a user on CI.
        let picked = if CHECK.load(Ordering::SeqCst) {
            TEST_FOLDER.get().cloned()
        } else {
            rfd::FileDialog::new().set_title("Add a folder to the library").pick_folder()
        };
        let Some(folder) = picked else {
            return;
        };
        let text = folder.display().to_string();
        let folders = {
            let mut app = a.borrow_mut();
            if !app.cfg.library_folders.contains(&text) {
                app.cfg.library_folders.push(text);
            }
            app.cfg.library_folders.clone()
        };
        save(&a);
        let crumbs = library_crumbs(folders.last().map(String::as_str));
        start_scan(&ui, &a, folders, crumbs);
    });

    // Network stream dialog: Open plays the address; an error stays in the dialog.
    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_open_network(move |text| {
        if let Some(ui) = weak.upgrade() {
            match open_network(&ui, &a, text.as_str()) {
                Ok(()) => {
                    ui.set_net_error(SharedString::default());
                    ui.set_overlay(0);
                }
                Err(e) => ui.set_net_error(SharedString::from(e.as_str())),
            }
        }
    });

    // Dark and Light in Settings: remember the choice for the next start.
    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_theme_changed(move |light| {
        if weak.upgrade().is_some() {
            a.borrow_mut().cfg.dark = !light;
            save(&a);
        }
    });

    // One equalizer slider moved: keep the value (clamped), show it, apply it and remember it.
    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_eq_changed(move |i, v| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let i = i.max(0) as usize;
        let values = {
            let mut st = a.borrow_mut();
            if i < st.cfg.eq.len() && v.is_finite() {
                st.cfg.eq[i] = v.clamp(-config::EQ_LIMIT, config::EQ_LIMIT);
            }
            st.cfg.eq.clone()
        };
        show_eq(&ui, &values);
        if let Some(p) = a.borrow().player.as_ref() {
            p.set_equalizer(&values);
        }
        save(&a);
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_finish_onboarding(move |light| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Pal>().set_light(light);
            ui.set_overlay(0);
            a.borrow_mut().cfg.dark = !light;
            save(&a);
        }
    });

    let a = app.clone();
    ui.on_close_app(move || {
        save(&a);
        let _ = slint::quit_event_loop();
    });

    // Rail items 2..5 (music, network, playlists, recent) have no screen yet: say so instead of doing nothing.
    let weak = ui.as_weak();
    ui.on_rail(move |idx| {
        if let Some(ui) = weak.upgrade() {
            let text = if (2..=6).contains(&idx) { "This section is not built yet" } else { "" };
            ui.set_status(SharedString::from(text));
        }
    });
}

/// Renders one screen to a PNG for the fidelity comparison.
fn screenshot(out: &str, screen: &str) -> Result<(), Box<dyn std::error::Error>> {
    let ui = MainWindow::new()?;
    // The settings screens sit over the player, as in the original screenshots.
    let over_player = matches!(screen, "player" | "settings" | "equalizer");
    if over_player {
        set_items(&ui, &player_rows());
        set_library_meta(&ui, &["Series"], 3);
        ui.set_view(1);
        ui.set_now_title(SharedString::from("Aurora.mp4"));
        ui.set_current(0);
        ui.set_quick_open(screen == "player");
        ui.set_qtab(1);
        ui.set_progress(0.284);
        ui.set_volume(80.0);
        ui.set_time_text(SharedString::from("00:00:03"));
        ui.set_len_text(SharedString::from("00:00:12"));
    } else {
        // The real start page: no items and the Videos breadcrumb, as on a first start.
        set_items(&ui, &[]);
        set_library_meta(&ui, &["Videos"], 0);
    }
    match screen {
        "library" => {}
        "light" => ui.global::<Pal>().set_light(true),
        "player" => {}
        "onboarding" => ui.set_overlay(1),
        "onboarding-theme" => {
            ui.set_overlay(1);
            ui.set_onboard_step(1);
        }
        "settings" => {
            ui.set_overlay(2);
            ui.set_settings_page(2);
        }
        "equalizer" => {
            ui.set_overlay(2);
            ui.set_settings_page(4);
        }
        "about" => {
            ui.set_overlay(2);
            ui.set_settings_page(5);
        }
        other => return Err(format!("unknown screen {other}").into()),
    }
    let out = out.to_string();
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, Duration::from_millis(500), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        ui.window().set_size(slint::PhysicalSize::new(1126, 720));
        match ui.window().take_snapshot() {
            Ok(buf) => {
                let (w, h) = (buf.width(), buf.height());
                let bytes: Vec<u8> = buf.as_slice().iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect();
                match image::RgbaImage::from_raw(w, h, bytes) {
                    Some(img) => {
                        if let Err(e) = img.save(&out) {
                            eprintln!("could not save screenshot: {e}");
                        }
                    }
                    None => eprintln!("snapshot size mismatch"),
                }
            }
            Err(e) => eprintln!("snapshot failed: {e}"),
        }
        let _ = slint::quit_event_loop();
    });
    ui.show()?;
    slint::run_event_loop()?;
    drop(timer);
    Ok(())
}

/// Windows console access for the command-line checks, which print their results.
/// A GUI-subsystem exe has no console of its own, so it attaches to the parent
/// shell's console. Text still reaches a redirected stdout or stderr (a file or
/// a pipe), which is kept as is.
#[cfg(windows)]
mod console {
    use std::ffi::c_void;
    use std::ptr;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const GENERIC_READ_WRITE: u32 = 0xC000_0000;
    const FILE_SHARE_READ_WRITE: u32 = 0x0000_0003;
    const OPEN_EXISTING: u32 = 3;

    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(std_handle: u32) -> *mut c_void;
        fn SetStdHandle(std_handle: u32, handle: *mut c_void) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut c_void,
            disposition: u32,
            flags: u32,
            template: *mut c_void,
        ) -> *mut c_void;
    }

    fn is_missing(h: *mut c_void) -> bool {
        h.is_null() || h as isize == -1
    }

    /// Attach to the parent's console. If stdout or stderr has no handle of its
    /// own, point it at the console. Does nothing when there is no parent console.
    pub fn attach_to_parent() {
        // SAFETY: plain Win32 calls with valid arguments; the UTF-16 name is NUL-terminated.
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            let conout: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
            for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if is_missing(GetStdHandle(id)) {
                    let h = CreateFileW(
                        conout.as_ptr(),
                        GENERIC_READ_WRITE,
                        FILE_SHARE_READ_WRITE,
                        ptr::null_mut(),
                        OPEN_EXISTING,
                        0,
                        ptr::null_mut(),
                    );
                    if !is_missing(h) {
                        SetStdHandle(id, h);
                    }
                }
            }
        }
    }
}

/// Runs the requested mode and returns the process exit code.
fn run(args: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    match args.get(1).map(String::as_str) {
        Some("--selftest") => Ok(selftest(args.get(2).map(String::as_str))),
        Some("--selftest-window") => Ok(selftest_window(args.get(2).map(String::as_str), STALL_LIMIT_MS, Duration::from_secs(2))),
        Some("--selftest-cold") => Ok(selftest_window(args.get(2).map(String::as_str), COLD_LIMIT_MS, Duration::from_secs(20))),
        Some("--selftest-ui") => Ok(selftest_ui(args.get(2).map(String::as_str))),
        Some("--screenshot") => {
            let out = args.get(2).ok_or("usage: --screenshot <out.png> [screen]")?;
            let screen = args.get(3).map(String::as_str).unwrap_or("library");
            screenshot(out, screen)?;
            Ok(0)
        }
        _ => {
            gui(args)?;
            Ok(0)
        }
    }
}

/// The normal program: the library window, with any files given on the command line queued.
/// Start positions at or below this are not worth resuming; so are ones this close to the end.
const RESUME_MIN_MS: i64 = 5000;
const RESUME_END_MARGIN_MS: i64 = 5000;

/// The file and position to pick up at start-up, if the last session left one. A file that is
/// no longer there is skipped without a message.
fn resume_target(cfg: &config::Config, exists: impl Fn(&Path) -> bool) -> Option<(PathBuf, i64)> {
    let file = PathBuf::from(cfg.last_file.as_ref()?);
    if !exists(&file) {
        return None;
    }
    let pos = cfg.last_pos_ms;
    if pos <= RESUME_MIN_MS {
        return None;
    }
    if let Some(len) = cfg.durations.get(&file.display().to_string()) {
        if *len > 0 && pos >= len - RESUME_END_MARGIN_MS {
            return None;
        }
    }
    Some((file, pos))
}

fn gui(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let files: Vec<PathBuf> = args[1..].iter().filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    let cfg = config::load();
    let crumbs = library_crumbs(cfg.library_folders.last().map(String::as_str));
    // A file given on the command line (Open with, double-click) goes straight to the player,
    // so the first-run onboarding does not cover it.
    let overlay = if files.is_empty() && cfg.dark && cfg.library_folders.is_empty() { 1 } else { 0 };
    let light = !cfg.dark;
    let volume = cfg.volume as f32;

    let ui = MainWindow::new()?;
    ui.global::<Pal>().set_light(light);
    ui.set_overlay(overlay);
    ui.set_status(SharedString::default());
    ui.set_volume(volume);

    let folders = cfg.library_folders.clone();
    let resume = if files.is_empty() { resume_target(&cfg, |p| p.is_file()) } else { None };
    show_eq(&ui, &cfg.eq);
    let app = new_app(cfg, Vec::new());
    wire(&ui, &app);

    // The window is shown first. The library scan and the first file start one tick later,
    // so nothing slow runs before the first frame. The scan itself runs on a worker thread.
    let weak = ui.as_weak();
    let a = app.clone();
    let startup = Timer::default();
    startup.start(TimerMode::SingleShot, Duration::from_millis(150), move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        diag::stage("window shown, loading library");
        start_prewarm(&a);
        start_scan(&ui, &a, folders.clone(), crumbs.clone());
        if !files.is_empty() {
            a.borrow_mut().queue = files.clone();
            play_index(&ui, &a, 0);
        } else if let Some((file, ms)) = resume.clone() {
            a.borrow_mut().queue = vec![file];
            play_at(&ui, &a, 0, Some(ms));
        }
    });

    let _timer = start_timer(&ui, &app);
    diag::start_watchdog();
    ui.run()?;
    diag::stage("window closed");
    // Leaving the player running lets the process exit at once, without stopping VLC on this thread.
    std::mem::forget(app);
    std::mem::forget(startup);
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let checking = matches!(
        args.get(1).map(String::as_str),
        Some("--selftest") | Some("--selftest-window") | Some("--selftest-cold") | Some("--selftest-ui") | Some("--screenshot")
    );
    if checking {
        #[cfg(windows)]
        console::attach_to_parent();
    }
    // Checks never show a dialog, because nobody would click it on the CI runner.
    diag::set_quiet(checking);
    diag::init();
    diag::install_panic_hook();
    let code = match run(&args) {
        Ok(code) => code,
        Err(e) => {
            diag::log(&format!("startup error: {e}"));
            diag::fatal("Vela Player could not start.");
            1
        }
    };
    std::process::exit(code);
}
