//! Minimal libVLC 3.x binding. Only the calls Vela Player needs are declared.
//!
//! libvlc.dll is loaded at run time from the program folder (LoadLibraryW), not
//! linked at build time. That way a missing or broken libvlc.dll shows a clear
//! message and a log line instead of an unexplained loader error, and the VLC
//! plugins are found next to the program. Video frames are taken through the
//! vmem callbacks: libVLC writes BGRA pixels into a buffer that we own, and the
//! UI thread copies them out.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicPtr, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{diag, winapi};
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const STATE_ENDED: c_int = 6;
pub const STATE_ERROR: c_int = 7;
const STATE_PLAYING: c_int = 3;
const STATE_PAUSED: c_int = 4;
/// Polls (50 ms each) the control thread spends on a resume before it gives up.
const RESUME_POLLS: i32 = 40;

#[repr(C)]
pub struct TrackDescription {
    next: *mut TrackDescription,
    id: c_int,
    name: *mut c_char,
}

type FormatSetup = unsafe extern "C" fn(*mut *mut c_void, *mut c_char, *mut u32, *mut u32, *mut u32, *mut u32) -> u32;
type FormatCleanup = unsafe extern "C" fn(*mut c_void);
type Lock = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> *mut c_void;
type Unlock = unsafe extern "C" fn(*mut c_void, *mut c_void, *const *mut c_void);
type Display = unsafe extern "C" fn(*mut c_void, *mut c_void);

/// Declares every libVLC function we use. Each one is looked up by name in libvlc.dll.
macro_rules! libvlc_api {
    ($( $name:ident : ($($arg:ty),*) -> $ret:ty ),* $(,)?) => {
        #[allow(non_snake_case)]
        struct Api {
            $( $name: unsafe extern "C" fn($($arg),*) -> $ret, )*
        }

        impl Api {
            fn load(module: *mut c_void) -> Result<Api, String> {
                Ok(Api {
                    $( $name: {
                        let p = winapi::proc_address(module, stringify!($name));
                        if p.is_null() {
                            return Err(format!("libvlc.dll does not export {}", stringify!($name)));
                        }
                        // SAFETY: the export has the C signature declared in this table.
                        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) -> $ret>(p) }
                    }, )*
                })
            }
        }
    };
}

libvlc_api! {
    libvlc_new: (c_int, *const *const c_char) -> *mut c_void,
    libvlc_release: (*mut c_void) -> (),
    libvlc_get_version: () -> *const c_char,
    libvlc_errmsg: () -> *const c_char,
    libvlc_media_new_path: (*mut c_void, *const c_char) -> *mut c_void,
    libvlc_media_new_location: (*mut c_void, *const c_char) -> *mut c_void,
    libvlc_media_release: (*mut c_void) -> (),
    libvlc_media_player_new: (*mut c_void) -> *mut c_void,
    libvlc_media_player_release: (*mut c_void) -> (),
    libvlc_media_player_set_media: (*mut c_void, *mut c_void) -> (),
    libvlc_media_player_play: (*mut c_void) -> c_int,
    libvlc_media_player_set_pause: (*mut c_void, c_int) -> (),
    libvlc_media_player_stop: (*mut c_void) -> (),
    libvlc_media_player_get_time: (*mut c_void) -> i64,
    libvlc_media_player_set_time: (*mut c_void, i64) -> (),
    libvlc_media_player_get_length: (*mut c_void) -> i64,
    libvlc_media_player_is_playing: (*mut c_void) -> c_int,
    libvlc_media_player_get_state: (*mut c_void) -> c_int,
    libvlc_media_player_set_rate: (*mut c_void, f32) -> c_int,
    libvlc_media_player_set_position: (*mut c_void, f32) -> (),
    libvlc_audio_set_volume: (*mut c_void, c_int) -> c_int,
    libvlc_audio_set_mute: (*mut c_void, c_int) -> (),
    libvlc_audio_equalizer_new: () -> *mut c_void,
    libvlc_audio_equalizer_release: (*mut c_void) -> (),
    libvlc_audio_equalizer_set_preamp: (*mut c_void, f32) -> c_int,
    libvlc_audio_equalizer_set_amp_at_index: (*mut c_void, f32, u32) -> c_int,
    libvlc_media_player_set_equalizer: (*mut c_void, *mut c_void) -> c_int,
    libvlc_audio_get_track_description: (*mut c_void) -> *mut TrackDescription,
    libvlc_audio_set_track: (*mut c_void, c_int) -> c_int,
    libvlc_video_get_spu_description: (*mut c_void) -> *mut TrackDescription,
    libvlc_video_set_spu: (*mut c_void, c_int) -> c_int,
    libvlc_track_description_list_release: (*mut TrackDescription) -> (),
    libvlc_video_set_format_callbacks: (*mut c_void, Option<FormatSetup>, Option<FormatCleanup>) -> (),
    libvlc_video_set_callbacks: (*mut c_void, Option<Lock>, Option<Unlock>, Option<Display>, *mut c_void) -> (),
}

static API: OnceLock<Api> = OnceLock::new();

fn api() -> &'static Api {
    API.get().expect("libVLC is loaded before any call")
}

// The duration probe uses two calls that are looked up separately. A libVLC without them
// only leaves durations unknown; playback keeps working.
type MediaParse = unsafe extern "C" fn(*mut c_void);
type MediaDuration = unsafe extern "C" fn(*mut c_void) -> i64;

struct ProbeApi {
    parse: Option<MediaParse>,
    duration: Option<MediaDuration>,
}

static PROBE: OnceLock<ProbeApi> = OnceLock::new();

fn probe_load(module: *mut c_void) -> ProbeApi {
    let parse = winapi::proc_address(module, "libvlc_media_parse");
    let duration = winapi::proc_address(module, "libvlc_media_get_duration");
    // SAFETY: both exports have the C signatures declared above.
    unsafe {
        ProbeApi {
            parse: (!parse.is_null()).then(|| std::mem::transmute::<*mut c_void, MediaParse>(parse)),
            duration: (!duration.is_null()).then(|| std::mem::transmute::<*mut c_void, MediaDuration>(duration)),
        }
    }
}

/// Loads libvlc.dll from the program folder once. Every failure has a message the
/// member can act on; the Windows error code goes to the log only.
pub fn load_libvlc() -> Result<(), String> {
    if API.get().is_some() {
        return Ok(());
    }
    let dir = winapi::exe_dir().ok_or("Vela Player could not find its own folder.")?;
    let dll = dir.join("libvlc.dll");
    if !dll.is_file() {
        diag::log(&format!("libvlc.dll not found at {}", dll.display()));
        return Err(format!(
            "libvlc.dll is missing from {}. Unzip the whole Vela-Player-win64 folder and start vela-player.exe from it.",
            dir.display()
        ));
    }
    if !dir.join("plugins").is_dir() {
        diag::log(&format!("plugins folder not found under {}", dir.display()));
        return Err(format!(
            "The plugins folder is missing from {}. Unzip the whole Vela-Player-win64 folder again.",
            dir.display()
        ));
    }
    winapi::set_dll_directory(&dir);
    let module = winapi::load_library(&dll).map_err(|code| {
        diag::log(&format!("LoadLibraryW failed for {} with Windows error {code}", dll.display()));
        "libvlc.dll could not be loaded. Unzip the whole folder again and start vela-player.exe from it.".to_string()
    })?;
    let api = Api::load(module).map_err(|e| {
        diag::log(&e);
        "libvlc.dll is not the expected VLC 3.0 build. Use the zip from the Releases page.".to_string()
    })?;
    let _ = API.set(api);
    let _ = PROBE.set(probe_load(module));
    diag::log(&format!("libVLC loaded from {}", dll.display()));
    Ok(())
}

/// The plugins folder that ships next to vela-player.exe.
fn plugins_dir() -> Result<std::path::PathBuf, String> {
    let dir = winapi::exe_dir().ok_or("Vela Player could not find its own folder.")?;
    Ok(dir.join("plugins"))
}

/// Decoded frame slot shared between libVLC threads and the UI thread.
#[derive(Default)]
pub struct FrameSlot {
    pub width: u32,
    pub height: u32,
    back: Vec<u8>,
    front: Vec<u8>,
    fresh: bool,
    pub frames: u64,
}

type Shared = Arc<Mutex<FrameSlot>>;

// The format setup callback has no context argument of our own, so it reads
// the active slot from here. Only one player exists at a time.
static ACTIVE_SLOT: AtomicPtr<Mutex<FrameSlot>> = AtomicPtr::new(ptr::null_mut());

/// Largest picture we decode into. Bigger videos (4K) are scaled down by libVLC
/// before they reach us, which keeps each frame copy small and the UI responsive.
const MAX_W: f64 = 1280.0;
const MAX_H: f64 = 720.0;

unsafe extern "C" fn format_setup(_opaque: *mut *mut c_void, chroma: *mut c_char, width: *mut u32, height: *mut u32, pitches: *mut u32, lines: *mut u32) -> u32 {
    let slot_ptr = ACTIVE_SLOT.load(Ordering::SeqCst);
    if slot_ptr.is_null() || chroma.is_null() || width.is_null() || height.is_null() {
        return 0;
    }
    let (w, h) = (*width, *height);
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return 0;
    }
    // Scale down to fit 1280x720, keeping the aspect ratio. libVLC scales the picture to the new size.
    let scale = (MAX_W / w as f64).min(MAX_H / h as f64).min(1.0);
    let w = ((w as f64 * scale).floor() as u32).max(2);
    let h = ((h as f64 * scale).floor() as u32).max(2);
    *width = w;
    *height = h;
    let mut slot = (*slot_ptr).lock().unwrap_or_else(|e| e.into_inner());
    slot.width = w;
    slot.height = h;
    let size = (w as usize) * (h as usize) * 4;
    slot.back = vec![0u8; size];
    slot.front = vec![0u8; size];
    slot.fresh = false;
    for (i, b) in b"RV32".iter().enumerate() {
        *chroma.add(i) = *b as c_char;
    }
    *pitches = w * 4;
    *lines = h;
    1
}

unsafe extern "C" fn format_cleanup(_opaque: *mut c_void) {}

unsafe extern "C" fn vmem_lock(opaque: *mut c_void, planes: *mut *mut c_void) -> *mut c_void {
    let shared = &*(opaque as *const Shared);
    let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
    let p = slot.back.as_mut_ptr() as *mut c_void;
    *planes = p;
    p
}

unsafe extern "C" fn vmem_unlock(_opaque: *mut c_void, _picture: *mut c_void, _planes: *const *mut c_void) {}

unsafe extern "C" fn vmem_display(opaque: *mut c_void, _picture: *mut c_void) {
    let shared = &*(opaque as *const Shared);
    let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
    let s = &mut *slot;
    std::mem::swap(&mut s.back, &mut s.front);
    s.fresh = true;
    s.frames += 1;
}

/// The last libVLC error text, for the log only.
fn last_vlc_error() -> String {
    unsafe {
        let p = (api().libvlc_errmsg)();
        if p.is_null() {
            return "no detail".into();
        }
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// Reads the length of one file on a probe thread. Opening and parsing are synchronous calls.
fn read_length(inst: *mut c_void, path: &Path) -> Option<i64> {
    let probe = PROBE.get()?;
    let (parse, duration) = (probe.parse?, probe.duration?);
    let cpath = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    let media = unsafe { (api().libvlc_media_new_path)(inst, cpath.as_ptr()) };
    if media.is_null() {
        return None;
    }
    let ms = unsafe {
        parse(media);
        let ms = duration(media);
        (api().libvlc_media_release)(media);
        ms
    };
    // libVLC reports -1 when the length is not known.
    (ms > 0).then_some(ms)
}

/// Reads the lengths of files with libVLC. Meant for a worker thread. Each file gets `timeout`;
/// a file that does not answer in time is reported as None. Its call is still running, so the
/// instance it uses is kept alive and a fresh instance takes over for the next file.
pub fn probe_lengths(paths: &[PathBuf], timeout: Duration, mut report: impl FnMut(&Path, Option<i64>)) -> Result<(), String> {
    load_libvlc()?;
    let usable = PROBE.get().is_some_and(|p| p.parse.is_some() && p.duration.is_some());
    if !usable {
        return Err("libVLC has no duration calls in this build.".into());
    }
    let new_instance = || Instance::new(&["--intf=dummy", "--no-video", "--no-audio", "--quiet"]);
    let mut inst = new_instance()?;
    for path in paths {
        let raw = inst.raw as usize;
        let (tx, rx) = mpsc::channel::<Option<i64>>();
        let owned = path.clone();
        let spawned = std::thread::Builder::new().name("vlc-probe".into()).spawn(move || {
            let _ = tx.send(read_length(raw as *mut c_void, &owned));
        });
        if spawned.is_err() {
            report(path.as_path(), None);
            continue;
        }
        match rx.recv_timeout(timeout) {
            Ok(ms) => report(path.as_path(), ms),
            Err(_) => {
                report(path.as_path(), None);
                std::mem::forget(inst);
                inst = new_instance()?;
            }
        }
    }
    Ok(())
}

pub struct Instance {
    raw: *mut c_void,
}

// libVLC instances are thread-safe for the calls we make from the UI thread.
unsafe impl Send for Instance {}

impl Instance {
    pub fn new(args: &[&str]) -> Result<Self, String> {
        load_libvlc()?;
        let plugins = plugins_dir()?;
        let mut all: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        all.push(format!("--plugin-path={}", plugins.display()));
        let cargs: Vec<CString> = all
            .iter()
            .map(|a| CString::new(a.as_str()).map_err(|_| "an option has a NUL character".to_string()))
            .collect::<Result<_, _>>()?;
        let argv: Vec<*const c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
        let started = std::time::Instant::now();
        let raw = unsafe { (api().libvlc_new)(argv.len() as c_int, argv.as_ptr()) };
        diag::log(&format!("libVLC instance created in {} ms", started.elapsed().as_millis()));
        if raw.is_null() {
            diag::log(&format!(
                "libvlc_new failed (plugins at {}, plugin cache present: {}): {}",
                plugins.display(),
                plugins.join("plugins.dat").is_file(),
                last_vlc_error()
            ));
            return Err("libVLC could not start. Its plugins folder may be damaged; see vela-player.log.".into());
        }
        Ok(Instance { raw })
    }

    pub fn version() -> String {
        unsafe {
            let p = (api().libvlc_get_version)();
            if p.is_null() {
                return "unknown".into();
            }
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { (api().libvlc_release)(self.raw) };
    }
}

/// Playback values that the UI thread reads. The control thread refreshes them, so the UI
/// never waits for libVLC.
#[derive(Default)]
struct Cache {
    time: AtomicI64,
    length: AtomicI64,
    state: AtomicI32,
    playing: AtomicBool,
    error: Mutex<Option<String>>,
    /// A position to jump to once the clip is running, paused. -1 when there is none.
    resume_ms: AtomicI64,
    resume_polls: AtomicI32,
}

/// A libVLC call queued for the control thread. It gets the player pointer.
type Job = Box<dyn FnOnce(*mut c_void) + Send>;

/// How often the control thread refreshes the cached playback values.
const POLL: Duration = Duration::from_millis(50);

pub struct Player {
    mp: *mut c_void,
    slot: Shared,
    raw_slot: *mut Shared,
    cache: Arc<Cache>,
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: the raw pointers are used only by the control thread and by this player's own methods.
// The player is built on the background prewarm thread and then handed to the UI thread once.
unsafe impl Send for Player {}

fn set_error(cache: &Cache, text: &str) {
    if let Ok(mut e) = cache.error.lock() {
        *e = Some(text.to_string());
    }
}

/// Runs on the control thread. Every libVLC call that can block (set media, play, pause,
/// seek, stop, release) happens here, never on the UI thread.
fn control_thread(mp: usize, cache: Arc<Cache>, jobs: Receiver<Job>) {
    let mp = mp as *mut c_void;
    loop {
        match jobs.recv_timeout(POLL) {
            Ok(job) => job(mp),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        poll(mp, &cache);
    }
    // The player is dropped: stop it here, where the blocking happens.
    unsafe {
        (api().libvlc_media_player_stop)(mp);
        (api().libvlc_media_player_release)(mp);
    }
}

fn poll(mp: *mut c_void, cache: &Cache) {
    unsafe {
        cache.time.store((api().libvlc_media_player_get_time)(mp), Ordering::Relaxed);
        cache.length.store((api().libvlc_media_player_get_length)(mp), Ordering::Relaxed);
        let state = (api().libvlc_media_player_get_state)(mp);
        cache.state.store(state, Ordering::Relaxed);
        cache.playing.store((api().libvlc_media_player_is_playing)(mp) != 0, Ordering::Relaxed);
        let target = cache.resume_ms.load(Ordering::Relaxed);
        if target >= 0 && (state == STATE_PLAYING || state == STATE_PAUSED) {
            resume_step(mp, cache, target);
        }
    }
}

/// Once the clip runs, pause it and jump to the saved position. A seek can be ignored while
/// the stream is still starting, so the jump is repeated (every 200 ms) until it lands or the
/// attempts run out.
///
/// # Safety
/// `mp` must be a live player; the caller is the control thread.
unsafe fn resume_step(mp: *mut c_void, cache: &Cache, target: i64) {
    let polls = cache.resume_polls.fetch_add(1, Ordering::Relaxed);
    (api().libvlc_media_player_set_pause)(mp, 1);
    let now = (api().libvlc_media_player_get_time)(mp);
    if (polls > 0 && (now - target).abs() <= 1000) || polls >= RESUME_POLLS {
        cache.resume_ms.store(-1, Ordering::Relaxed);
    } else if polls % 4 == 0 {
        (api().libvlc_media_player_set_time)(mp, target);
    }
}

impl Player {
    pub fn new(inst: &Instance, vol: i32) -> Result<Self, String> {
        let mp = unsafe { (api().libvlc_media_player_new)(inst.raw) };
        if mp.is_null() {
            diag::log(&format!("libvlc_media_player_new failed: {}", last_vlc_error()));
            return Err("libVLC could not create a player".into());
        }
        let slot: Shared = Arc::new(Mutex::new(FrameSlot::default()));
        let raw_slot = Box::into_raw(Box::new(slot.clone()));
        ACTIVE_SLOT.store(Arc::as_ptr(&slot) as *mut Mutex<FrameSlot>, Ordering::SeqCst);
        unsafe {
            (api().libvlc_video_set_format_callbacks)(mp, Some(format_setup), Some(format_cleanup));
            (api().libvlc_video_set_callbacks)(mp, Some(vmem_lock), Some(vmem_unlock), Some(vmem_display), raw_slot as *mut c_void);
            (api().libvlc_audio_set_volume)(mp, vol.clamp(0, 200));
        }
        let cache = Arc::new(Cache::default());
        let (tx, rx) = mpsc::channel::<Job>();
        let (thread_cache, addr) = (cache.clone(), mp as usize);
        let thread = std::thread::Builder::new()
            .name("vlc-control".into())
            .spawn(move || control_thread(addr, thread_cache, rx))
            .map_err(|_| "libVLC could not start its control thread.".to_string())?;
        Ok(Player { mp, slot, raw_slot, cache, jobs: Some(tx), thread: Some(thread) })
    }

    /// Queues a libVLC call for the control thread. Returns at once.
    fn send(&self, job: impl FnOnce(*mut c_void) + Send + 'static) {
        if let Some(tx) = self.jobs.as_ref() {
            let job: Job = Box::new(job);
            let _ = tx.send(job);
        }
    }

    /// Starts a file. The media is created here (quick); setting it and starting playback
    /// happen on the control thread. A playback failure is reported through `take_error`.
    pub fn open(&self, inst: &Instance, path: &Path) -> Result<(), String> {
        self.open_inner(inst, path, -1)
    }

    /// Starts a file paused at `ms`. The clip is paused as soon as it runs, then moved there.
    pub fn open_paused_at(&self, inst: &Instance, path: &Path, ms: i64) -> Result<(), String> {
        self.open_inner(inst, path, ms.max(0))
    }

    /// Starts a network stream (http, https, rtsp, rtmp or mms address) from the first line of `url`.
    /// The media is created on the control thread, so this returns at once.
    pub fn open_url(&self, inst: &Instance, url: &str) -> Result<(), String> {
        let curl = CString::new(url.trim()).map_err(|_| "This address cannot be used.".to_string())?;
        self.start_job(inst, -1, "This address could not be opened.", move |raw| unsafe {
            (api().libvlc_media_new_location)(raw, curl.as_ptr())
        })
    }

    fn open_inner(&self, inst: &Instance, path: &Path, resume: i64) -> Result<(), String> {
        let cpath = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "This file name cannot be used.".to_string())?;
        self.start_job(inst, resume, "This file could not be opened.", move |raw| unsafe {
            (api().libvlc_media_new_path)(raw, cpath.as_ptr())
        })
    }

    /// Queues media creation and then playback on the control thread. `make` receives the
    /// instance and returns the new media, or null on failure. Failures show up in `take_error`.
    fn start_job(
        &self,
        inst: &Instance,
        resume: i64,
        fail: &'static str,
        make: impl FnOnce(*mut c_void) -> *mut c_void + Send + 'static,
    ) -> Result<(), String> {
        if let Ok(mut e) = self.cache.error.lock() {
            *e = None;
        }
        // Until the control thread reports the new state, the clip counts as not yet playing.
        self.cache.state.store(0, Ordering::Relaxed);
        self.cache.resume_polls.store(0, Ordering::Relaxed);
        self.cache.resume_ms.store(resume, Ordering::Relaxed);
        let cache = self.cache.clone();
        // The instance outlives the player: the app drops the player first (field order in App),
        // and the player's drop waits for queued jobs to finish.
        let raw = inst.raw as usize;
        self.send(move |mp| {
            let started = std::time::Instant::now();
            let media = make(raw as *mut c_void);
            if media.is_null() {
                diag::log(&format!("media could not be created: {}", last_vlc_error()));
                set_error(&cache, fail);
                return;
            }
            diag::log(&format!("media created in {} ms", started.elapsed().as_millis()));
            unsafe {
                (api().libvlc_media_player_set_media)(mp, media);
                (api().libvlc_media_release)(media);
                if (api().libvlc_media_player_play)(mp) != 0 {
                    diag::log(&format!("libvlc_media_player_play failed: {}", last_vlc_error()));
                    set_error(&cache, "Playback could not start for this file.");
                } else {
                    diag::log(&format!("play started {} ms after media creation began", started.elapsed().as_millis()));
                }
            }
        });
        Ok(())
    }

    /// The playback error reported by the control thread since the last call, if any.
    pub fn take_error(&self) -> Option<String> {
        self.cache.error.lock().ok().and_then(|mut e| e.take())
    }

    pub fn toggle_pause(&self) {
        self.send(|mp| unsafe {
            let playing = (api().libvlc_media_player_is_playing)(mp) != 0;
            (api().libvlc_media_player_set_pause)(mp, playing as c_int);
        });
    }

    pub fn is_playing(&self) -> bool {
        self.cache.playing.load(Ordering::Relaxed)
    }

    pub fn state(&self) -> c_int {
        self.cache.state.load(Ordering::Relaxed)
    }

    pub fn time_ms(&self) -> i64 {
        self.cache.time.load(Ordering::Relaxed)
    }

    pub fn length_ms(&self) -> i64 {
        self.cache.length.load(Ordering::Relaxed)
    }

    /// The saved position a paused resume is still moving to, if it has not landed yet.
    pub fn pending_resume_ms(&self) -> Option<i64> {
        let ms = self.cache.resume_ms.load(Ordering::Relaxed);
        (ms >= 0).then_some(ms)
    }

    pub fn seek_fraction(&self, f: f32) {
        let f = f.clamp(0.0, 1.0);
        self.send(move |mp| unsafe { (api().libvlc_media_player_set_position)(mp, f) });
    }

    pub fn seek_ms(&self, ms: i64) {
        let ms = ms.max(0);
        self.send(move |mp| unsafe { (api().libvlc_media_player_set_time)(mp, ms) });
    }

    pub fn set_volume(&self, vol: i32) {
        let vol = vol.clamp(0, 200);
        self.send(move |mp| unsafe {
            (api().libvlc_audio_set_volume)(mp, vol);
        });
    }

    pub fn set_mute(&self, mute: bool) {
        let mute = mute as c_int;
        self.send(move |mp| unsafe {
            (api().libvlc_audio_set_mute)(mp, mute);
        });
    }

    /// Applies the equalizer: values[0] is the preamp, values[1..] the bands in dB.
    /// libVLC copies the settings, so the temporary equalizer handle is released at once.
    pub fn set_equalizer(&self, values: &[f32]) {
        let values: Vec<f32> = values.to_vec();
        self.send(move |mp| unsafe {
            let eq = (api().libvlc_audio_equalizer_new)();
            if eq.is_null() {
                return;
            }
            if let Some((preamp, bands)) = values.split_first() {
                (api().libvlc_audio_equalizer_set_preamp)(eq, *preamp);
                for (i, db) in bands.iter().enumerate() {
                    (api().libvlc_audio_equalizer_set_amp_at_index)(eq, *db, i as u32);
                }
            }
            (api().libvlc_media_player_set_equalizer)(mp, eq);
            (api().libvlc_audio_equalizer_release)(eq);
        });
    }

    pub fn set_rate(&self, rate: f32) {
        self.send(move |mp| unsafe {
            (api().libvlc_media_player_set_rate)(mp, rate);
        });
    }

    pub fn audio_tracks(&self) -> Vec<(i32, String)> {
        let list = unsafe { (api().libvlc_audio_get_track_description)(self.mp) };
        collect_tracks(list)
    }

    pub fn subtitle_tracks(&self) -> Vec<(i32, String)> {
        let list = unsafe { (api().libvlc_video_get_spu_description)(self.mp) };
        collect_tracks(list)
    }

    pub fn set_audio_track(&self, id: i32) {
        self.send(move |mp| unsafe {
            (api().libvlc_audio_set_track)(mp, id);
        });
    }

    pub fn set_subtitle(&self, id: i32) {
        self.send(move |mp| unsafe {
            (api().libvlc_video_set_spu)(mp, id);
        });
    }

    pub fn frame_count(&self) -> u64 {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).frames
    }

    /// Returns the newest frame as RGBA pixels, if one arrived since the last call.
    /// The lock is held only for a copy of the bytes; the colour swap runs after it is released,
    /// so libVLC's display thread never waits for the conversion. libVLC gives BGRA, so red and
    /// blue are swapped while converting.
    pub fn take_frame(&self) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        let (w, h, bgra) = {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if !slot.fresh {
                return None;
            }
            slot.fresh = false;
            (slot.width, slot.height, slot.front.clone())
        };
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
        for (dst, src) in buf.make_mut_slice().iter_mut().zip(bgra.chunks_exact(4)) {
            *dst = Rgba8Pixel { r: src[2], g: src[1], b: src[0], a: src[3] };
        }
        Some(buf)
    }
}

fn collect_tracks(list: *mut TrackDescription) -> Vec<(i32, String)> {
    let mut out = Vec::new();
    let mut cur = list;
    while !cur.is_null() {
        let t = unsafe { &*cur };
        let name = if t.name.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(t.name).to_string_lossy().into_owned() }
        };
        out.push((t.id, name));
        cur = t.next;
    }
    if !list.is_null() {
        unsafe { (api().libvlc_track_description_list_release)(list) };
    }
    out
}

impl Drop for Player {
    fn drop(&mut self) {
        ACTIVE_SLOT.store(ptr::null_mut(), Ordering::SeqCst);
        // Dropping the sender ends the control thread, which stops and releases the player.
        self.jobs.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // SAFETY: the display callbacks that use this pointer have stopped with the player.
        unsafe { drop(Box::from_raw(self.raw_slot)) };
    }
}
