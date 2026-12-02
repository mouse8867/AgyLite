//! System-tray icon (Windows only).
//!
//! Created once at startup in `main()` and kept alive for the life of the
//! process.
//!
//! BUG (alpha.4, user report 2026-12-01): hiding the eframe window into the
//! tray with `ViewportCommand::Visible(false)` caused the main thread to spin
//! at 100% of one CPU core (~6.25% on a 16-thread 5800X). Root cause:
//!
//! 1. `eframe 0.31` switches winit's event loop to `ControlFlow::Poll` inside
//!    `check_redraw_requests()` whenever a repaint is due, expecting Windows
//!    to send `WM_PAINT` so `run_ui_and_paint()` can switch it back to
//!    `ControlFlow::Wait`.
//! 2. A window hidden with `ShowWindow(SW_HIDE)` never receives `WM_PAINT`,
//!    so any repaint (our old 250 ms timer, button animation, or `WM_KILLFOCUS`
//!    on hide) traps the event loop in `ControlFlow::Poll` permanently.
//!
//! Fix (alpha.5): instead of hiding a live eframe/OpenGL window, minimising to
//! tray closes the eframe window (`run_and_return: true`), releasing the GL
//! context and stopping the winit event loop completely. While in the tray,
//! the main thread blocks in Win32 `GetMessageW` (0.00% CPU, zero polling
//! threads) and wakes immediately via `tray-icon`'s event handlers when the
//! user clicks the tray icon or chooses 显示窗口 / 退出 AgyLite.

#[cfg(windows)]
use crate::win;

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[cfg(windows)]
use tray_icon::{
    menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
    Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

pub const MENU_SHOW_ID: &str = "show";
pub const MENU_QUIT_ID: &str = "quit";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayAction {
    Show,
    Quit,
}

const ACTION_NONE: u8 = 0;
const ACTION_SHOW: u8 = 1;
const ACTION_QUIT: u8 = 2;

/// True while the eframe GUI window is currently open.
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
/// True when the current window close was triggered by "hide to tray" rather
/// than an actual exit (title-bar X, AfterLaunch::Close, or tray Quit).
static HIDE_ON_CLOSE: AtomicBool = AtomicBool::new(false);
/// Pending action delivered by the synchronous tray/menu event handlers.
static PENDING_ACTION: AtomicU8 = AtomicU8::new(ACTION_NONE);

pub fn set_window_open(open: bool) {
    WINDOW_OPEN.store(open, Ordering::SeqCst);
}

pub fn set_hide_on_close(hide: bool) {
    HIDE_ON_CLOSE.store(hide, Ordering::SeqCst);
}

pub fn take_hide_on_close() -> bool {
    HIDE_ON_CLOSE.swap(false, Ordering::SeqCst)
}

pub fn pending_quit() -> bool {
    PENDING_ACTION.load(Ordering::SeqCst) == ACTION_QUIT
}

fn take_pending_action() -> Option<TrayAction> {
    match PENDING_ACTION.swap(ACTION_NONE, Ordering::SeqCst) {
        ACTION_SHOW => Some(TrayAction::Show),
        ACTION_QUIT => Some(TrayAction::Quit),
        _ => None,
    }
}

/// The app icon from assets/icon.png (self-drawn: gradient slate rounded
/// square, white orbit ring, copper planet) — the same artwork embedded
/// into the exe and used as the window icon. Falls back to the code-drawn
/// mark below if decoding ever fails.
fn make_icon() -> Result<Icon, tray_icon::BadIcon> {
    match image::load_from_memory(include_bytes!("../assets/icon.png")) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            Icon::from_rgba(rgba.into_raw(), w, h)
        }
        Err(_) => make_icon_drawn(),
    }
}

fn make_icon_drawn() -> Result<Icon, tray_icon::BadIcon> {
    let size = 32u32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let r = (dx * dx + dy * dy).sqrt();
            let px: [u8; 4] = if r <= 5.0 {
                [0xB6, 0x6D, 0x44, 255] // copper centre
            } else if (12.5..14.5).contains(&r) {
                [255, 255, 255, 210] // orbit ring
            } else if r <= 15.0 {
                [0x1B, 0x1B, 0x19, 255] // dark disc
            } else {
                [0, 0, 0, 0] // transparent corners
            };
            rgba.extend_from_slice(&px);
        }
    }
    Icon::from_rgba(rgba, size, size)
}

use std::cell::RefCell;

thread_local! {
    /// Process-wide tray icon, kept alive on the main thread across eframe
    /// window open/close cycles. Created lazily on the first `AgyApp::new()`
    /// (after winit has initialised COM/OLE on this thread) and dropped right
    /// before `main()` exits.
    static TRAY_SLOT: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

/// Ensure the process-wide tray icon exists on the main thread.
/// Safe to call on every `AgyApp::new()` — creates the icon and registers
/// event handlers only once.
#[cfg(windows)]
pub fn ensure_tray() -> Result<(), String> {
    let already = TRAY_SLOT.with(|slot| slot.borrow().is_some());
    if already {
        return Ok(());
    }
    // Retry briefly in case explorer.exe is still starting up at login.
    let mut last_err = String::new();
    for attempt in 0..3 {
        match build_tray() {
            Ok(icon) => {
                install_handlers();
                TRAY_SLOT.with(|slot| *slot.borrow_mut() = Some(icon));
                return Ok(());
            }
            Err(e) => {
                last_err = e;
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }
        }
    }
    Err(last_err)
}

#[cfg(windows)]
pub fn has_tray() -> bool {
    TRAY_SLOT.with(|slot| slot.borrow().is_some())
}

#[cfg(windows)]
pub fn drop_tray() {
    TRAY_SLOT.with(|slot| *slot.borrow_mut() = None);
}

#[cfg(windows)]
pub fn build_tray() -> Result<TrayIcon, String> {
    let menu = Menu::new();
    menu.append(&MenuItem::with_id(
        MenuId::new(MENU_SHOW_ID),
        "显示窗口",
        true,
        None,
    ))
    .map_err(|e| e.to_string())?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| e.to_string())?;
    menu.append(&MenuItem::with_id(
        MenuId::new(MENU_QUIT_ID),
        "退出 AgyLite",
        true,
        None,
    ))
    .map_err(|e| e.to_string())?;

    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("AgyLite · Antigravity 免 TUN 启动器")
        .with_icon(make_icon().map_err(|e| e.to_string())?)
        .build()
        .map_err(|e| e.to_string())
}

/// Register event-driven handlers for tray icon clicks and menu selections.
///
/// Both handlers run synchronously inside the tray helper window's Win32
/// WndProc on the main thread (pumped by winit while the window is open, or
/// by `wait_for_tray_action` while idling in the tray). No background polling
/// thread is needed.
#[cfg(windows)]
pub fn install_handlers() {
    TrayIconEvent::set_event_handler(Some(|event| match event {
        TrayIconEvent::Click {
            button: tray_icon::MouseButton::Left,
            button_state: tray_icon::MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: tray_icon::MouseButton::Left,
            ..
        } => on_show_requested(),
        _ => {}
    }));

    MenuEvent::set_event_handler(Some(|event: MenuEvent| {
        if event.id.as_ref() == MENU_SHOW_ID {
            on_show_requested();
        } else if event.id.as_ref() == MENU_QUIT_ID {
            on_quit_requested();
        }
    }));
}

fn on_show_requested() {
    if WINDOW_OPEN.load(Ordering::SeqCst) {
        if let Some(hwnd) = win::titled_main_window() {
            win::show_and_focus(hwnd);
        }
    } else {
        // Don't overwrite a pending Quit with Show.
        let _ = PENDING_ACTION.compare_exchange(
            ACTION_NONE,
            ACTION_SHOW,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

fn on_quit_requested() {
    HIDE_ON_CLOSE.store(false, Ordering::SeqCst);
    PENDING_ACTION.store(ACTION_QUIT, Ordering::SeqCst);
    if WINDOW_OPEN.load(Ordering::SeqCst) {
        if let Some(hwnd) = win::titled_main_window() {
            win::post_quit(hwnd);
        } else {
            std::process::exit(0);
        }
    }
}

/// Block in the native Win32 message loop with 0% CPU until the user asks to
/// show the window again or quit the app from the system tray.
#[cfg(windows)]
pub fn wait_for_tray_action() -> TrayAction {
    if let Some(action) = take_pending_action() {
        return action;
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        let ret = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if ret <= 0 {
            return TrayAction::Quit;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(action) = take_pending_action() {
            return action;
        }
    }
}
