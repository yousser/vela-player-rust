//! Minimal libVLC 3.x binding. Only the calls Vela Player needs are declared.
//!
//! libvlc.dll is loaded at run time from the program folder (LoadLibraryW), not
//! linked at build time. That way a missing or broken libvlc.dll shows a clear
//! message and a log line instead of an unexplained loader error, and the VLC
//! plugins are found next to the program. Video frames are taken through the
//! vmem callbacks: libVLC writes BGRA pixels into a buffer that we own, and the
//! UI thread copies them out.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::{diag, winapi};
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const STATE_ENDED: c_int = 6;
pub const STATE_ERROR: c_int = 7;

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
        let raw = unsafe { (api().libvlc_new)(argv.len() as c_int, argv.as_ptr()) };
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

pub struct Player {
    mp: *mut c_void,
    slot: Shared,
    raw_slot: *mut Shared,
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
        Ok(Player { mp, slot, raw_slot })
    }

    pub fn open(&mut self, inst: &Instance, path: &Path) -> Result<(), String> {
        let cpath = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "This file name cannot be used.".to_string())?;
        let media = unsafe { (api().libvlc_media_new_path)(inst.raw, cpath.as_ptr()) };
        if media.is_null() {
            diag::log(&format!("libvlc_media_new_path failed for a file: {}", last_vlc_error()));
            return Err("This file could not be opened.".into());
        }
        unsafe {
            (api().libvlc_media_player_set_media)(self.mp, media);
            (api().libvlc_media_release)(media);
            if (api().libvlc_media_player_play)(self.mp) != 0 {
                diag::log(&format!("libvlc_media_player_play failed: {}", last_vlc_error()));
                return Err("Playback could not start for this file.".into());
            }
        }
        Ok(())
    }

    pub fn toggle_pause(&self) {
        unsafe {
            if (api().libvlc_media_player_is_playing)(self.mp) != 0 {
                (api().libvlc_media_player_set_pause)(self.mp, 1);
            } else {
                (api().libvlc_media_player_set_pause)(self.mp, 0);
            }
        }
    }

    pub fn is_playing(&self) -> bool {
        unsafe { (api().libvlc_media_player_is_playing)(self.mp) != 0 }
    }

    pub fn state(&self) -> c_int {
        unsafe { (api().libvlc_media_player_get_state)(self.mp) }
    }

    pub fn time_ms(&self) -> i64 {
        unsafe { (api().libvlc_media_player_get_time)(self.mp) }
    }

    pub fn length_ms(&self) -> i64 {
        unsafe { (api().libvlc_media_player_get_length)(self.mp) }
    }

    pub fn seek_fraction(&self, f: f32) {
        unsafe { (api().libvlc_media_player_set_position)(self.mp, f.clamp(0.0, 1.0)) };
    }

    pub fn seek_ms(&self, ms: i64) {
        unsafe { (api().libvlc_media_player_set_time)(self.mp, ms.max(0)) };
    }

    pub fn set_volume(&self, vol: i32) {
        unsafe { (api().libvlc_audio_set_volume)(self.mp, vol.clamp(0, 200)) };
    }

    pub fn set_mute(&self, mute: bool) {
        unsafe { (api().libvlc_audio_set_mute)(self.mp, mute as c_int) };
    }

    pub fn set_rate(&self, rate: f32) {
        unsafe { (api().libvlc_media_player_set_rate)(self.mp, rate) };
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
        unsafe { (api().libvlc_audio_set_track)(self.mp, id) };
    }

    pub fn set_subtitle(&self, id: i32) {
        unsafe { (api().libvlc_video_set_spu)(self.mp, id) };
    }

    pub fn frame_count(&self) -> u64 {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).frames
    }

    /// Returns the newest frame as RGBA bytes, if one arrived since the last call.
    /// Copies the newest displayed frame into an RGBA buffer for Slint, in one pass.
    /// libVLC gives BGRA, so red and blue are swapped while copying.
    pub fn take_frame(&self) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.fresh {
            return None;
        }
        slot.fresh = false;
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(slot.width, slot.height);
        for (dst, src) in buf.make_mut_slice().iter_mut().zip(slot.front.chunks_exact(4)) {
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
        unsafe {
            ACTIVE_SLOT.store(ptr::null_mut(), Ordering::SeqCst);
            (api().libvlc_media_player_stop)(self.mp);
            (api().libvlc_media_player_release)(self.mp);
            drop(Box::from_raw(self.raw_slot));
        }
    }
}
