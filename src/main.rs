//! Vela Player (Rust): a fan rewrite of the Vela Player media player.
//! Design by Juxtopposed. Playback uses libVLC, the interface uses Slint.
// Release builds are Windows GUI programs: double-clicking vela-player.exe
// opens no console window. Debug builds keep the console for developers.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod library;
mod vlc;

slint::include_modules!();

use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SPEEDS: [f32; 5] = [0.5, 1.0, 1.25, 1.5, 2.0];
const MEDIA_EXTS: [&str; 10] = ["mp4", "mkv", "avi", "mov", "webm", "mp3", "flac", "wav", "ogg", "m4a"];

/// Headless checks used by CI. `--selftest` starts libVLC and prints its version.
/// `--selftest <file>` also plays the file for about two seconds with dummy outputs.
fn selftest(file: Option<&str>) -> i32 {
    let args = ["--intf=dummy", "--no-video-title-show", "--vout=dummy", "--aout=dummy", "--no-osd"];
    let inst = match vlc::Instance::new(&args) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("selftest: {e}");
            return 2;
        }
    };
    say(format_args!("libVLC {}", vlc::Instance::version()));
    let Some(file) = file else {
        return 0;
    };
    let mut player = match vlc::Player::new(&inst, 50) {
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
    demo: bool,
}

/// Clock text in hours:minutes:seconds, always two digits per field.
fn fmt_time(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    format!("{h:02}:{m:02}:{sec:02}")
}

/// Card positions relative to the content area (1138 px wide, grid starts at 30,74).
fn card_pos(i: usize) -> (f32, f32) {
    let col = (i % 5) as f32;
    let row = (i / 5) as f32;
    (30.0 + col * 219.0, 74.0 + row * 162.0)
}

/// One row for the library grid and side list: (file name, folder, badge text).
type Row = (String, String, String);

fn demo_rows() -> Vec<Row> {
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
    demo_rows().into_iter().skip(6).collect()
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

fn library_rows(folders: &[String]) -> (Vec<PathBuf>, Vec<Row>) {
    let paths = library::scan(folders);
    let rows = paths
        .iter()
        .map(|p| (library::title_of(p), library::folder_of(p), String::new()))
        .collect();
    (paths, rows)
}

fn play_index(ui: &MainWindow, app: &Rc<RefCell<App>>, idx: usize) {
    let mut a = app.borrow_mut();
    let Some(path) = a.queue.get(idx).cloned() else {
        return;
    };
    a.qpos = idx;
    if a.inst.is_none() {
        match vlc::Instance::new(&["--intf=dummy", "--no-video-title-show", "--no-osd", "--vout=vmem", "--aout=any"]) {
            Ok(i) => a.inst = Some(i),
            Err(e) => {
                ui.set_status(SharedString::from(e.as_str()));
                return;
            }
        }
    }
    let volume = a.cfg.volume;
    let rate = SPEEDS[a.speed];
    let inst = a.inst.take().expect("instance just created");
    if a.player.is_none() {
        match vlc::Player::new(&inst, volume) {
            Ok(p) => a.player = Some(p),
            Err(e) => {
                ui.set_status(SharedString::from(e.as_str()));
                a.inst = Some(inst);
                return;
            }
        }
    }
    let result = a.player.as_mut().map(|p| p.open(&inst, &path));
    if let Some(p) = a.player.as_ref() {
        p.set_rate(rate);
    }
    a.inst = Some(inst);
    match result {
        Some(Ok(())) => {
            ui.set_now_title(SharedString::from(library::title_of(&path).as_str()));
            ui.set_current(idx as i32);
            ui.set_view(1);
            ui.set_status(SharedString::default());
        }
        Some(Err(e)) => ui.set_status(SharedString::from(e.as_str())),
        None => {}
    }
}

fn push_frame(ui: &MainWindow, w: u32, h: u32, rgba: &[u8]) {
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, w, h);
    ui.set_video_frame(Image::from_rgba8(buf));
    ui.set_has_video(true);
}

fn tick(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    let mut ended = false;
    {
        let a = app.borrow_mut();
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
        if let Some((w, h, rgba)) = p.take_frame() {
            push_frame(ui, w, h, &rgba);
        }
    }
    if ended {
        let next = app.borrow().qpos + 1;
        if next < app.borrow().queue.len() {
            play_index(ui, app, next);
        }
    }
}

fn save(app: &Rc<RefCell<App>>) {
    let a = app.borrow();
    if let Err(e) = config::save(&a.cfg) {
        eprintln!("settings were not saved: {e}");
    }
}

fn wire(ui: &MainWindow, app: &Rc<RefCell<App>>) {
    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_open_item(move |i| {
        if let Some(ui) = weak.upgrade() {
            if a.borrow().demo {
                ui.set_status(SharedString::from("Demo items have no file to play"));
                return;
            }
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
        if let Some(p) = st.player.as_ref() {
            p.set_volume(st.cfg.volume);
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
            let mut st = a.borrow_mut();
            st.speed = (st.speed + 1) % SPEEDS.len();
            let rate = SPEEDS[st.speed];
            if let Some(p) = st.player.as_ref() {
                p.set_rate(rate);
            }
            ui.set_speed_text(SharedString::from(format!("{rate}x").as_str()));
        }
    });

    let weak = ui.as_weak();
    let a = app.clone();
    ui.on_open_files(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let picked = rfd::FileDialog::new()
            .set_title("Open media")
            .add_filter("Media", &MEDIA_EXTS[..])
            .pick_files()
            .unwrap_or_default();
        if picked.is_empty() {
            return;
        }
        let rows: Vec<Row> = picked
            .iter()
            .map(|p| (library::title_of(p), library::folder_of(p), String::new()))
            .collect();
        set_items(&ui, &rows);
        set_library_meta(&ui, &["Library"], rows.len());
        {
            let mut st = a.borrow_mut();
            st.queue = picked;
        }
        play_index(&ui, &a, 0);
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

    let weak = ui.as_weak();
    ui.on_rail(move |_idx| {
        if let Some(ui) = weak.upgrade() {
            ui.set_status(SharedString::default());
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
        set_items(&ui, &demo_rows());
        set_library_meta(&ui, &["Library", "Series"], 9);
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
        ui.window().set_size(slint::PhysicalSize::new(1440, 900));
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("--selftest") | Some("--screenshot")) {
        #[cfg(windows)]
        console::attach_to_parent();
    }
    if args.get(1).map(String::as_str) == Some("--selftest") {
        std::process::exit(selftest(args.get(2).map(String::as_str)));
    }
    if args.get(1).map(String::as_str) == Some("--screenshot") {
        let out = args.get(2).ok_or("usage: --screenshot <out.png> [screen]")?;
        let screen = args.get(3).map(String::as_str).unwrap_or("library");
        return screenshot(out, screen);
    }

    let demo = args.iter().any(|a| a == "--demo");
    let files: Vec<PathBuf> = args[1..].iter().filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    let cfg = config::load();

    let ui = MainWindow::new()?;
    ui.global::<Pal>().set_light(!cfg.dark);
    ui.set_overlay(if cfg.dark && cfg.library_folders.is_empty() && !demo { 1 } else { 0 });
    ui.set_status(SharedString::default());
    ui.set_volume(cfg.volume as f32);

    let (queue, rows) = if demo {
        (Vec::new(), demo_rows())
    } else {
        library_rows(&cfg.library_folders)
    };
    set_items(&ui, &rows);
    let crumb_name = cfg.library_folders.last().and_then(|f| Path::new(f).file_name()).map(|n| n.to_string_lossy().into_owned());
    let crumb_label = if demo { "Series".to_string() } else { crumb_name.unwrap_or_else(|| "Library".to_string()) };
    set_library_meta(&ui, &["Library", crumb_label.as_str()], queue.len().max(rows.len()));

    let app = Rc::new(RefCell::new(App {
        player: None,
        inst: None,
        cfg,
        queue,
        qpos: 0,
        speed: 1,
        demo,
    }));
    wire(&ui, &app);

    if !files.is_empty() {
        app.borrow_mut().queue = files;
        play_index(&ui, &app, 0);
    }

    let weak = ui.as_weak();
    let timer = Timer::default();
    let a = app.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(33), move || {
        if let Some(ui) = weak.upgrade() {
            tick(&ui, &a);
        }
    });

    ui.run()?;
    drop(timer);
    Ok(())
}
