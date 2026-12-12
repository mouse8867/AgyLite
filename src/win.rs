//! Direct Win32 control of the app's own window (Windows only).
//!
//! Why this module exists — the alpha.3 dead end (fixed in alpha.4):
//!
//! eframe applies `egui::ViewportCommand`s (show / focus / close) inside
//! its frame loop, and a frame only happens when Windows paints the
//! window. A window hidden with `set_visible(false)` never receives
//! `WM_PAINT`, so it produces no frames — and every command queued for
//! it stays unapplied forever: "显示窗口" queued `Visible(true)` that
//! nobody executed, "退出" queued `Close` that nobody executed. The tray
//! events were arriving all along; there was simply no path from the
//! event to the window.
//!
//! So the tray thread talks to the window directly (ShowWindow /
//! SetForegroundWindow / PostMessage(WM_CLOSE)), the way a native tray
//! app does. WM_CLOSE in particular lets winit deliver a normal
//! `WindowEvent::CloseRequested`, which eframe turns into a clean exit
//! (`on_exit` + state save) instead of a hard kill.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallWindowProcW, EnumWindows, GetClassNameW, GetForegroundWindow,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, PostMessageW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, GWLP_WNDPROC, SC_MINIMIZE, SW_RESTORE,
    SW_SHOW, WM_APP, WM_CLOSE, WM_NCDESTROY, WM_SYSCOMMAND, WNDPROC,
};

/// Custom window messages handled by our WndProc hook on the main thread
/// (safely outside eframe's `run_ui_and_paint` frame).
const WM_AGY_HIDE_TO_TRAY: u32 = WM_APP + 1;
const WM_AGY_QUIT: u32 = WM_APP + 2;

/// Original winit WndProc pointer for the currently hooked main window.
static PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);
/// HWND of the currently hooked main window (0 when none).
static HOOKED_HWND: AtomicIsize = AtomicIsize::new(0);

/// Subclass the main eframe window so that:
/// 1. Clicking the title-bar minimize button (`SC_MINIMIZE`) destroys the
///    eframe window immediately (instead of minimizing to taskbar and leaving
///    eframe waiting for a `WM_PAINT` that never comes), dropping `main()`
///    into the zero-CPU Win32 tray loop.
/// 2. `post_hide_to_tray` / `post_quit` destroy the window cleanly on the
///    main thread outside `run_ui_and_paint`, triggering `WindowEvent::Destroyed`
///    -> `EventResult::Exit` -> `eframe::run_native` returns cleanly.
pub fn install_window_hook() -> bool {
    let Some(hwnd) = titled_main_window() else {
        return false;
    };
    let hwnd_val = hwnd as isize;
    if HOOKED_HWND.load(Ordering::SeqCst) == hwnd_val {
        return true;
    }
    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, subclass_wndproc as *const () as isize);
        if prev != 0 {
            PREV_WNDPROC.store(prev, Ordering::SeqCst);
            HOOKED_HWND.store(hwnd_val, Ordering::SeqCst);
            true
        } else {
            false
        }
    }
}

unsafe extern "system" fn subclass_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SYSCOMMAND if (wparam & 0xFFF0) == SC_MINIMIZE as usize => {
            crate::tray::set_hide_on_close(true);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return 0;
        }
        WM_AGY_HIDE_TO_TRAY => {
            crate::tray::set_hide_on_close(true);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return 0;
        }
        WM_AGY_QUIT => {
            crate::tray::set_hide_on_close(false);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return 0;
        }
        WM_NCDESTROY => {
            HOOKED_HWND.store(0, Ordering::SeqCst);
        }
        _ => {}
    }

    let prev = PREV_WNDPROC.load(Ordering::SeqCst);
    if prev != 0 {
        let proc_fn: WNDPROC = std::mem::transmute(prev);
        CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam)
    } else {
        0
    }
}

/// Ask the hooked main window to hide into the tray by destroying the eframe
/// window cleanly outside `run_ui_and_paint`.
pub fn post_hide_to_tray() -> bool {
    let Some(hwnd) = titled_main_window() else {
        return false;
    };
    unsafe { PostMessageW(hwnd, WM_AGY_HIDE_TO_TRAY, 0, 0) != 0 }
}

/// Ask the hooked main window to exit the application cleanly, even if it is
/// not currently painting frames.
pub fn post_quit(hwnd: HWND) {
    unsafe {
        if HOOKED_HWND.load(Ordering::SeqCst) == hwnd as isize {
            PostMessageW(hwnd, WM_AGY_QUIT, 0, 0);
        } else {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

/// Title prefix of the main window (see `main.rs`).
const TITLE_PREFIX: &str = "AgyLite";

/// Class name of the tray icon's own helper window (tray-icon crate).
/// It is a top-level window too, so it has to be skipped explicitly.
const TRAY_CLASS: &str = "tray_icon_app";

/// Find the app's own main window.
///
/// The process owns two top-level windows: the eframe one and the tray
/// icon's helper window (class "tray_icon_app"), which is skipped
/// explicitly. The title tells the main window apart from transient
/// windows (a file dialog, for instance); if no title matches, the first
/// remaining window of this process is used.
/// Find the app's own main window strictly by title prefix ("AgyLite").
/// Never falls back to transient/helper windows (OpenGL pbuffers, IME, tooltips).
pub fn titled_main_window() -> Option<HWND> {
    let mut search = Search {
        pid: unsafe { GetCurrentProcessId() },
        titled: None,
        fallback: None,
    };
    unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            &mut search as *mut Search as LPARAM,
        );
    }
    search.titled
}

#[allow(dead_code)]
pub fn main_window() -> Option<HWND> {
    let mut search = Search {
        pid: unsafe { GetCurrentProcessId() },
        titled: None,
        fallback: None,
    };
    unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            &mut search as *mut Search as LPARAM,
        );
    }
    search.titled.or(search.fallback)
}

struct Search {
    pid: u32,
    titled: Option<HWND>,
    fallback: Option<HWND>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam as *mut Search);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != search.pid {
        return 1; // not ours — keep enumerating
    }
    if class_name(hwnd) == TRAY_CLASS {
        return 1; // the tray icon's helper window — not the app window
    }
    if title_starts_with(hwnd, TITLE_PREFIX) {
        search.titled = Some(hwnd);
        return 0; // found it — stop
    }
    if search.fallback.is_none() {
        search.fallback = Some(hwnd);
    }
    1
}

/// Window class name of a window (same process, so GetClassNameW works).
fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

/// Window caption of our own window (same process, so GetWindowTextW works).
fn title_starts_with(hwnd: HWND, prefix: &str) -> bool {
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    String::from_utf16_lossy(&buf[..len as usize]).starts_with(prefix)
}

/// Bring the window back on screen and give it the keyboard focus.
///
/// `ShowWindow` alone is not enough: a window that was hidden (not
/// minimised) comes back without activation, so the user would have to
/// click it again.
pub fn show_and_focus(hwnd: HWND) {
    unsafe {
        let cmd = if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW };
        ShowWindow(hwnd, cmd);

        // SetForegroundWindow is refused unless the calling thread may
        // take the foreground; borrowing the foreground thread's input
        // queue (AttachThreadInput) is the standard way around that.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let cur_thread = GetCurrentThreadId();
        let attached = fg_thread != 0
            && fg_thread != cur_thread
            && AttachThreadInput(cur_thread, fg_thread, 1) != 0;
        SetForegroundWindow(hwnd);
        BringWindowToTop(hwnd);
        if attached {
            AttachThreadInput(cur_thread, fg_thread, 0);
        }
    }
}

/// Ask the window to close exactly like the title-bar X button does.
///
/// WM_CLOSE makes winit deliver `WindowEvent::CloseRequested`, which
/// eframe turns into a clean shutdown (on_exit, state save, exit).
#[allow(dead_code)]
pub fn request_close(hwnd: HWND) {
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
}

/// Is the window still alive? False once it has been destroyed.
#[allow(dead_code)]
pub fn is_alive(hwnd: HWND) -> bool {
    unsafe { IsWindow(hwnd) != 0 }
}

/// Inspect a running 64-bit process's PEB environment block to check whether
/// `HTTP_PROXY` or `HTTPS_PROXY` is set (non-empty).
///
/// This lets AgyLite recognize a healthy proxied Antigravity session even when
/// Antigravity was launched before the current AgyLite version or `config.json`
/// has no recorded `last_launched_pid`.
pub fn process_has_proxy_env(pid: u32) -> bool {
    use core::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    #[repr(C)]
    struct ProcessBasicInformation {
        reserved1: usize,
        peb_base_address: usize,
        reserved2: [usize; 2],
        unique_process_id: usize,
        reserved3: usize,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn ReadProcessMemory(
            h_process: HANDLE,
            lp_base_address: *const c_void,
            lp_buffer: *mut c_void,
            n_size: usize,
            lp_number_of_bytes_read: *mut usize,
        ) -> i32;
    }

    unsafe fn read_usize(handle: HANDLE, addr: usize) -> Option<usize> {
        let mut val: usize = 0;
        let mut read: usize = 0;
        let ok = ReadProcessMemory(
            handle,
            addr as *const c_void,
            (&mut val as *mut usize).cast::<c_void>(),
            core::mem::size_of::<usize>(),
            &mut read,
        );
        if ok != 0 && read == core::mem::size_of::<usize>() {
            Some(val)
        } else {
            None
        }
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return false;
        }

        let mut pbi: ProcessBasicInformation = core::mem::zeroed();
        let mut ret_len: u32 = 0;
        let status = NtQueryInformationProcess(
            handle,
            0, // ProcessBasicInformation
            (&mut pbi as *mut ProcessBasicInformation).cast::<c_void>(),
            core::mem::size_of::<ProcessBasicInformation>() as u32,
            &mut ret_len,
        );
        if status != 0 || pbi.peb_base_address == 0 {
            CloseHandle(handle);
            return false;
        }

        // x64 PEB + 0x20 -> RTL_USER_PROCESS_PARAMETERS*
        let Some(proc_params) = read_usize(handle, pbi.peb_base_address + 0x20) else {
            CloseHandle(handle);
            return false;
        };
        if proc_params == 0 {
            CloseHandle(handle);
            return false;
        }

        // x64 RTL_USER_PROCESS_PARAMETERS + 0x80 -> Environment, + 0x03F0 -> EnvironmentSize
        let Some(env_ptr) = read_usize(handle, proc_params + 0x80) else {
            CloseHandle(handle);
            return false;
        };
        if env_ptr == 0 {
            CloseHandle(handle);
            return false;
        }
        let raw_size = read_usize(handle, proc_params + 0x03F0).unwrap_or(65536);
        let env_size = if raw_size == 0 || raw_size > 1024 * 1024 {
            65536
        } else {
            raw_size
        };

        let mut buf = vec![0u8; env_size];
        let mut read: usize = 0;
        let ok = ReadProcessMemory(
            handle,
            env_ptr as *const c_void,
            buf.as_mut_ptr().cast::<c_void>(),
            buf.len(),
            &mut read,
        );
        CloseHandle(handle);
        if ok == 0 || read < 2 {
            return false;
        }

        let utf16: Vec<u16> = buf[..read]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        for slice in utf16.split(|&ch| ch == 0) {
            if slice.is_empty() {
                continue;
            }
            let entry = String::from_utf16_lossy(slice);
            if let Some((k, v)) = entry.split_once('=') {
                if (k.eq_ignore_ascii_case("HTTP_PROXY") || k.eq_ignore_ascii_case("HTTPS_PROXY"))
                    && !v.trim().is_empty()
                {
                    return true;
                }
            }
        }
        false
    }
}
