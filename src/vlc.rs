//! Minimal libVLC 3.x binding. Only the calls Vela Player needs are declared.
//!
//! On Windows the functions are resolved straight from libvlc.dll with
//! `raw-dylib`, so the official VLC zip (which has no .lib files) is enough
//! to link. Video frames are taken through the vmem callbacks: libVLC writes
//! BGRA pixels into a buffer that we own, and the UI thread copies them out.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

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

#[cfg_attr(windows, link(name = "libvlc", kind = "raw-dylib"))]
extern "C" {
    fn libvlc_new(argc: c_int, argv: *const *const c_char) -> *mut c_void;
    fn libvlc_release(inst: *mut c_void);
    fn libvlc_get_version() -> *const c_char;
    fn libvlc_media_new_path(inst: *mut c_void, path: *const c_char) -> *mut c_void;
    fn libvlc_media_release(media: *mut c_void);
    fn libvlc_media_player_new(inst: *mut c_void) -> *mut c_void;
    fn libvlc_media_player_release(mp: *mut c_void);
    fn libvlc_media_player_set_media(mp: *mut c_void, media: *mut c_void);
    fn libvlc_media_player_play(mp: *mut c_void) -> c_int;
    fn libvlc_media_player_set_pause(mp: *mut c_void, do_pause: c_int);
    fn libvlc_media_player_stop(mp: *mut c_void);
    fn libvlc_media_player_get_time(mp: *mut c_void) -> i64;
    fn libvlc_media_player_set_time(mp: *mut c_void, time: i64);
    fn libvlc_media_player_get_length(mp: *mut c_void) -> i64;
    fn libvlc_media_player_is_playing(mp: *mut c_void) -> c_int;
    fn libvlc_media_player_get_state(mp: *mut c_void) -> c_int;
    fn libvlc_media_player_set_rate(mp: *mut c_void, rate: f32) -> c_int;
    fn libvlc_media_player_set_position(mp: *mut c_void, pos: f32);
    fn libvlc_audio_set_volume(mp: *mut c_void, volume: c_int) -> c_int;
    fn libvlc_audio_set_mute(mp: *mut c_void, status: c_int);
    fn libvlc_audio_get_track_description(mp: *mut c_void) -> *mut TrackDescription;
    fn libvlc_audio_set_track(mp: *mut c_void, track: c_int) -> c_int;
    fn libvlc_video_get_spu_description(mp: *mut c_void) -> *mut TrackDescription;
    fn libvlc_video_set_spu(mp: *mut c_void, spu: c_int) -> c_int;
    fn libvlc_track_description_list_release(list: *mut TrackDescription);
    fn libvlc_video_set_format_callbacks(mp: *mut c_void, setup: Option<FormatSetup>, cleanup: Option<FormatCleanup>);
    fn libvlc_video_set_callbacks(mp: *mut c_void, lock: Option<Lock>, unlock: Option<Unlock>, display: Option<Display>, opaque: *mut c_void);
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

unsafe extern "C" fn format_setup(_opaque: *mut *mut c_void, chroma: *mut c_char, width: *mut u32, height: *mut u32, pitches: *mut u32, lines: *mut u32) -> u32 {
    let slot_ptr = ACTIVE_SLOT.load(Ordering::SeqCst);
    if slot_ptr.is_null() || chroma.is_null() || width.is_null() || height.is_null() {
        return 0;
    }
    let (w, h) = (*width, *height);
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return 0;
    }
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

pub struct Instance {
    raw: *mut c_void,
}

// libVLC instances are thread-safe for the calls we make from the UI thread.
unsafe impl Send for Instance {}

impl Instance {
    pub fn new(args: &[&str]) -> Result<Self, String> {
        let cargs: Vec<CString> = args.iter().map(|a| CString::new(*a).expect("argument without NUL")).collect();
        let argv: Vec<*const c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
        let raw = unsafe { libvlc_new(argv.len() as c_int, argv.as_ptr()) };
        if raw.is_null() {
            return Err("libVLC could not start".into());
        }
        Ok(Instance { raw })
    }

    pub fn version() -> String {
        unsafe {
            let p = libvlc_get_version();
            if p.is_null() {
                return "unknown".into();
            }
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { libvlc_release(self.raw) };
    }
}

pub struct Player {
    mp: *mut c_void,
    slot: Shared,
    raw_slot: *mut Shared,
}

impl Player {
    pub fn new(inst: &Instance, vol: i32) -> Result<Self, String> {
        let mp = unsafe { libvlc_media_player_new(inst.raw) };
        if mp.is_null() {
            return Err("libVLC could not create a player".into());
        }
        let slot: Shared = Arc::new(Mutex::new(FrameSlot::default()));
        let raw_slot = Box::into_raw(Box::new(slot.clone()));
        ACTIVE_SLOT.store(Arc::as_ptr(&slot) as *mut Mutex<FrameSlot>, Ordering::SeqCst);
        unsafe {
            libvlc_video_set_format_callbacks(mp, Some(format_setup), Some(format_cleanup));
            libvlc_video_set_callbacks(mp, Some(vmem_lock), Some(vmem_unlock), Some(vmem_display), raw_slot as *mut c_void);
            libvlc_audio_set_volume(mp, vol.clamp(0, 200));
        }
        Ok(Player { mp, slot, raw_slot })
    }

    pub fn open(&mut self, inst: &Instance, path: &Path) -> Result<(), String> {
        let cpath = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "bad file name".to_string())?;
        let media = unsafe { libvlc_media_new_path(inst.raw, cpath.as_ptr()) };
        if media.is_null() {
            return Err("file could not be opened".into());
        }
        unsafe {
            libvlc_media_player_set_media(self.mp, media);
            libvlc_media_release(media);
            if libvlc_media_player_play(self.mp) != 0 {
                return Err("playback could not start".into());
            }
        }
        Ok(())
    }

    pub fn toggle_pause(&self) {
        unsafe {
            if libvlc_media_player_is_playing(self.mp) != 0 {
                libvlc_media_player_set_pause(self.mp, 1);
            } else {
                libvlc_media_player_set_pause(self.mp, 0);
            }
        }
    }

    pub fn is_playing(&self) -> bool {
        unsafe { libvlc_media_player_is_playing(self.mp) != 0 }
    }

    pub fn state(&self) -> c_int {
        unsafe { libvlc_media_player_get_state(self.mp) }
    }

    pub fn time_ms(&self) -> i64 {
        unsafe { libvlc_media_player_get_time(self.mp) }
    }

    pub fn length_ms(&self) -> i64 {
        unsafe { libvlc_media_player_get_length(self.mp) }
    }

    pub fn seek_fraction(&self, f: f32) {
        unsafe { libvlc_media_player_set_position(self.mp, f.clamp(0.0, 1.0)) };
    }

    pub fn seek_ms(&self, ms: i64) {
        unsafe { libvlc_media_player_set_time(self.mp, ms.max(0)) };
    }

    pub fn set_volume(&self, vol: i32) {
        unsafe { libvlc_audio_set_volume(self.mp, vol.clamp(0, 200)) };
    }

    pub fn set_mute(&self, mute: bool) {
        unsafe { libvlc_audio_set_mute(self.mp, mute as c_int) };
    }

    pub fn set_rate(&self, rate: f32) {
        unsafe { libvlc_media_player_set_rate(self.mp, rate) };
    }

    pub fn audio_tracks(&self) -> Vec<(i32, String)> {
        let list = unsafe { libvlc_audio_get_track_description(self.mp) };
        collect_tracks(list)
    }

    pub fn subtitle_tracks(&self) -> Vec<(i32, String)> {
        let list = unsafe { libvlc_video_get_spu_description(self.mp) };
        collect_tracks(list)
    }

    pub fn set_audio_track(&self, id: i32) {
        unsafe { libvlc_audio_set_track(self.mp, id) };
    }

    pub fn set_subtitle(&self, id: i32) {
        unsafe { libvlc_video_set_spu(self.mp, id) };
    }

    pub fn frame_count(&self) -> u64 {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).frames
    }

    /// Returns the newest frame as RGBA bytes, if one arrived since the last call.
    pub fn take_frame(&self) -> Option<(u32, u32, Vec<u8>)> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if !slot.fresh {
            return None;
        }
        slot.fresh = false;
        let mut rgba = slot.front.clone();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        Some((slot.width, slot.height, rgba))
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
        unsafe { libvlc_track_description_list_release(list) };
    }
    out
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            ACTIVE_SLOT.store(ptr::null_mut(), Ordering::SeqCst);
            libvlc_media_player_stop(self.mp);
            libvlc_media_player_release(self.mp);
            drop(Box::from_raw(self.raw_slot));
        }
    }
}
