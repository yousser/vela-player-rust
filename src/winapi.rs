//! The few Win32 calls Vela Player makes itself. They are declared here, so the
//! program needs no extra crates. Windows only.
//!
//! The window has no system frame. This module replaces its window procedure
//! (a plain subclass, no comctl32 needed) so that Windows itself does the work the
//! frame would do: the title bar moves the window, the edges resize it, and double-clicking
//! the title bar maximizes it. Windows runs the move and resize loops, so the program
//! never starts a drag from inside a UI callback.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};

use crate::diag;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(owner: *mut c_void, text: *const u16, caption: *const u16, style: u32) -> i32;
    fn LoadImageW(instance: *mut c_void, name: *const u16, kind: u32, cx: i32, cy: i32, load: u32) -> *mut c_void;
    fn SendMessageW(window: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowLongPtrW(window: *mut c_void, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(window: *mut c_void, index: i32) -> isize;
    fn CallWindowProcW(prev: isize, window: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn GetWindowRect(window: *mut c_void, rect: *mut Rect) -> i32;
    fn IsZoomed(window: *mut c_void) -> i32;
    fn ShowWindow(window: *mut c_void, cmd: i32) -> i32;
    fn SetWindowPos(window: *mut c_void, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

const MB_OK: u32 = 0x0000_0000;
const MB_ICONERROR: u32 = 0x0000_0010;
const IMAGE_ICON: u32 = 1;
const LR_DEFAULTSIZE: u32 = 0x0000_0040;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
/// The icon embedded by build.rs is resource number 1.
const APP_ICON_RESOURCE: usize = 1;

const GWLP_WNDPROC: i32 = -4;
const GWL_STYLE: i32 = -16;
const WS_THICKFRAME: isize = 0x0004_0000;
const WS_MINIMIZEBOX: isize = 0x0002_0000;
const WS_MAXIMIZEBOX: isize = 0x0001_0000;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NCHITTEST: u32 = 0x0084;
const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
const HTCLIENT: isize = 1;
const HTCAPTION: isize = 2;
const HTLEFT: isize = 10;
const HTRIGHT: isize = 11;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;
const HTBOTTOM: isize = 15;
const HTBOTTOMLEFT: isize = 16;
const HTBOTTOMRIGHT: isize = 17;
const SW_MAXIMIZE: i32 = 3;
const SW_RESTORE: i32 = 9;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;

/// Window procedure that was in place before ours (winit's), called for every other message.
static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Sizes in physical pixels, set from the Slint layout (34 px title bar, 176 px of window
/// buttons, 6 px resize edge) times the window scale factor.
static CAPTION_PX: AtomicI32 = AtomicI32::new(34);
static BUTTONS_PX: AtomicI32 = AtomicI32::new(176);
static EDGE_PX: AtomicI32 = AtomicI32::new(6);
/// Fullscreen windows have no resize edges.
static FULLSCREEN: AtomicBool = AtomicBool::new(false);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Shows an error box with an OK button. Returns when the member closes it.
pub fn message_box(title: &str, text: &str) {
    let (t, c) = (wide(text), wide(title));
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that live across the call.
    unsafe {
        MessageBoxW(ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

/// Gives a window the icon embedded in the program (title bar and taskbar).
pub fn set_window_icon(window: isize) {
    // SAFETY: the handle comes from the live Slint window; LoadImageW with a
    // resource number is the MAKEINTRESOURCE form the API documents.
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let icon = LoadImageW(module, APP_ICON_RESOURCE as *const u16, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE);
        if icon.is_null() {
            return;
        }
        SendMessageW(window as *mut c_void, WM_SETICON, ICON_BIG, icon as isize);
        SendMessageW(window as *mut c_void, WM_SETICON, ICON_SMALL, icon as isize);
    }
}

/// Replaces the window procedure of the window so that it has no system frame but keeps
/// native move, resize, double-click maximize, snap and Aero Shake. Runs once.
pub fn install_frameless(window: isize) {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let h = window as *mut c_void;
    // SAFETY: the handle is the live window of the Slint program; the new procedure
    // is a function of this module with the WNDPROC signature.
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        SetWindowLongPtrW(h, GWL_STYLE, style | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX);
        SetWindowPos(
            h,
            ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let old = SetWindowLongPtrW(h, GWLP_WNDPROC, frame_proc as usize as isize);
        OLD_PROC.store(old, Ordering::SeqCst);
    }
}

/// Updates the hit-test sizes. Called from the UI tick, so a change of scale or of
/// fullscreen is picked up within one tick.
pub fn set_metrics(scale: f32, fullscreen: bool) {
    let px = |logical: f32| (logical * scale).round() as i32;
    CAPTION_PX.store(px(34.0), Ordering::SeqCst);
    BUTTONS_PX.store(px(176.0), Ordering::SeqCst);
    EDGE_PX.store(px(6.0), Ordering::SeqCst);
    FULLSCREEN.store(fullscreen, Ordering::SeqCst);
}

/// Last state given to DWM: 0 normal, 1 maximized, -1 not set yet.
static CORNER_STATE: AtomicI32 = AtomicI32::new(-1);

#[repr(C)]
struct Margins {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
}

/// Asks Windows 11 for the native rounded corners and a thin border, through dwmapi.dll,
/// loaded by name so that older Windows versions still start. Every failure is ignored:
/// the window then simply has square corners. Called every UI tick; it only calls DWM
/// when the window goes between normal and maximized (a maximized window has square corners).
pub fn update_window_frame(window: isize) {
    if window == 0 {
        return;
    }
    // SAFETY: the handle is the live window; every pointer passed to DWM points to a local
    // value that lives across the call; the function pointers come from dwmapi.dll.
    unsafe {
        let zoomed = IsZoomed(window as *mut c_void) != 0;
        let state = if zoomed { 1 } else { 0 };
        if CORNER_STATE.swap(state, Ordering::SeqCst) == state {
            return;
        }
        let Ok(dll) = load_library(Path::new("dwmapi.dll")) else {
            return;
        };
        let set = proc_address(dll, "DwmSetWindowAttribute");
        if !set.is_null() {
            let set: unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32 = std::mem::transmute(set);
            // DWMWA_WINDOW_CORNER_PREFERENCE (33): 2 round, 1 square when maximized.
            let corner: u32 = if zoomed { 1 } else { 2 };
            set(window as *mut c_void, 33, &corner as *const u32 as *const c_void, 4);
            // DWMWA_BORDER_COLOR (34): a thin grey border, COLORREF 0x00BBGGRR (60, 60, 60).
            let border: u32 = 0x003C_3C3C;
            set(window as *mut c_void, 34, &border as *const u32 as *const c_void, 4);
        }
        let extend = proc_address(dll, "DwmExtendFrameIntoClientArea");
        if !extend.is_null() {
            let extend: unsafe extern "system" fn(*mut c_void, *const Margins) -> i32 = std::mem::transmute(extend);
            // A one pixel top margin keeps the shadow and the border drawn by Windows.
            let margins = Margins { left: 0, right: 0, top: 1, bottom: 0 };
            extend(window as *mut c_void, &margins);
        }
    }
}

/// Moves and resizes the window (used by the stress check).
pub fn move_window(window: isize, x: i32, y: i32, w: i32, h: i32) -> bool {
    // SAFETY: plain call with the window handle of the live program window.
    unsafe { SetWindowPos(window as *mut c_void, ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) != 0 }
}

/// The window procedure installed by `install_frameless`.
unsafe extern "system" fn frame_proc(window: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
    match msg {
        // No system frame: the whole window is the client area.
        WM_NCCALCSIZE => return 0,
        WM_NCHITTEST => return hit_test(window, lparam),
        // Double-clicking the title bar maximizes or restores the window, as a system title bar does.
        WM_NCLBUTTONDBLCLK if wparam == HTCAPTION as usize => {
            let cmd = if IsZoomed(window) != 0 { SW_RESTORE } else { SW_MAXIMIZE };
            ShowWindow(window, cmd);
            return 0;
        }
        WM_ENTERSIZEMOVE => diag::set_modal(true),
        WM_EXITSIZEMOVE => diag::set_modal(false),
        _ => {}
    }
    CallWindowProcW(OLD_PROC.load(Ordering::SeqCst), window, msg, wparam, lparam)
}

/// Decides what the mouse is over: resize edges, the title bar (moves the window), or the client.
unsafe fn hit_test(window: *mut c_void, lparam: isize) -> isize {
    // The pointer position is in screen pixels, signed 16-bit per axis.
    let x = (lparam & 0xffff) as i16 as i32;
    let y = ((lparam >> 16) & 0xffff) as i16 as i32;
    let mut r = Rect::default();
    if GetWindowRect(window, &mut r) == 0 {
        return HTCLIENT;
    }
    let (lx, ly) = (x - r.left, y - r.top);
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let edge = EDGE_PX.load(Ordering::SeqCst);
    if !FULLSCREEN.load(Ordering::SeqCst) && IsZoomed(window) == 0 {
        let left = lx < edge;
        let right = lx >= w - edge;
        let top = ly < edge;
        let bottom = ly >= h - edge;
        match (top, bottom, left, right) {
            (true, _, true, _) => return HTTOPLEFT,
            (true, _, _, true) => return HTTOPRIGHT,
            (_, true, true, _) => return HTBOTTOMLEFT,
            (_, true, _, true) => return HTBOTTOMRIGHT,
            (true, _, _, _) => return HTTOP,
            (_, true, _, _) => return HTBOTTOM,
            (_, _, true, _) => return HTLEFT,
            (_, _, _, true) => return HTRIGHT,
            _ => {}
        }
    }
    // The title bar moves the window, except over the window buttons on its right.
    let caption = CAPTION_PX.load(Ordering::SeqCst);
    let buttons = BUTTONS_PX.load(Ordering::SeqCst);
    if ly >= 0 && ly < caption && lx < w - buttons {
        return HTCAPTION;
    }
    HTCLIENT
}

/// The Win32 handle of a window, as an integer.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn SetDllDirectoryW(dir: *const u16) -> i32;
    fn GetLastError() -> u32;
}

/// Adds the program folder to the DLL search path, so libvlc.dll finds libvlccore.dll.
pub fn set_dll_directory(dir: &Path) {
    let w = wide(&dir.to_string_lossy());
    // SAFETY: the buffer is NUL-terminated and lives across the call.
    unsafe {
        SetDllDirectoryW(w.as_ptr());
    }
}

/// Loads a DLL by full path. On failure returns the Windows error code.
pub fn load_library(path: &Path) -> Result<*mut c_void, u32> {
    let w = wide(&path.to_string_lossy());
    // SAFETY: the buffer is NUL-terminated and lives across the call.
    let module = unsafe { LoadLibraryW(w.as_ptr()) };
    if module.is_null() {
        // SAFETY: plain query of the calling thread's last error.
        Err(unsafe { GetLastError() })
    } else {
        Ok(module)
    }
}

/// Looks up an exported function. Returns null when the DLL does not export it.
pub fn proc_address(module: *mut c_void, name: &str) -> *mut c_void {
    let Ok(c) = std::ffi::CString::new(name) else {
        return ptr::null_mut();
    };
    // SAFETY: the name is a valid NUL-terminated C string for the call.
    unsafe { GetProcAddress(module, c.as_ptr()) }
}
