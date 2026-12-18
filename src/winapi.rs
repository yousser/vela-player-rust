//! The few Win32 calls Vela Player makes itself. They are declared here, so the
//! program needs no extra crates. Windows only.

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(owner: *mut c_void, text: *const u16, caption: *const u16, style: u32) -> i32;
    fn LoadImageW(instance: *mut c_void, name: *const u16, kind: u32, cx: i32, cy: i32, load: u32) -> *mut c_void;
    fn SendMessageW(window: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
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

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn SetDllDirectoryW(dir: *const u16) -> i32;
    fn GetLastError() -> u32;
}

/// The folder that holds vela-player.exe, if the system can say.
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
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
