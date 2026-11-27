//! Notification-area ("system tray") icon. Windows only; other platforms get no-ops.
//!
//! Runs on its own thread with a hidden window that receives the tray callbacks.
//! - Minimizing the main window hides it from the taskbar; it lives in the tray instead.
//! - Left-click the icon (or "Open" in its menu) to bring the window back.
//! - Right-click menu: Open / Send keys (toggle) / profiles / Exit.
//! - The icon is green while keys are being sent and grey when not; the tooltip shows
//!   how many footswitches are connected and the active profile.
//!
//! Robustness rules (a boot-time crash came from breaking them):
//! - The window procedure can be re-entered: Windows delivers messages sent from other threads
//!   (and broadcasts) while we're inside calls like ShowWindow, Shell_NotifyIconW or
//!   GetWindowTextW. So state lives in atomics/short-lived locks, and no lock is ever held
//!   across a Win32 call.
//! - A panic must never unwind out of an `extern "system"` callback (Rust aborts the process),
//!   so every callback body runs inside `catch_unwind`.
//! - At sign-in Explorer may not be ready yet, so adding the icon is retried until it works.

use crate::device::Shared;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Set by the tray's "Exit" so a close-to-tray window really closes.
pub static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn exit_requested() -> bool {
    EXIT_REQUESTED.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::platform::{WINDOW_TITLE, icon_rgba};
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
    use std::sync::{MutexGuard, OnceLock};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DispatchMessageW, EnumWindows, GetCursorPos, GetMessageW, GetWindowTextW, GetWindowThreadProcessId, HICON,
        ICONINFO, IsIconic, IsWindow, IsWindowVisible, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
        RegisterClassW, RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
        SetMenuDefaultItem, SetTimer, ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
        TranslateMessage, WM_APP, WM_CLOSE, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    };

    const WM_TRAY: u32 = WM_APP + 1;
    const TRAY_ID: u32 = 1;
    const TIMER_ID: usize = 1;
    const CMD_OPEN: u32 = 1;
    const CMD_SEND: u32 = 2;
    const CMD_EXIT: u32 = 3;
    /// Profile i = CMD_PROFILE + i.
    const CMD_PROFILE: u32 = 100;

    // All tray state. Statics rather than a RefCell, so re-entering the window procedure is harmless.
    static TRAY_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static MAIN_HWND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static ICON_ON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static ICON_OFF: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    /// Is the icon currently in the notification area?
    static ICON_ADDED: AtomicBool = AtomicBool::new(false);
    /// What the icon shows right now (to skip needless updates). Never held across a Win32 call.
    static SHOWN: Mutex<Option<(bool, usize, String)>> = Mutex::new(None);
    static SHARED: OnceLock<Arc<Mutex<Shared>>> = OnceLock::new();

    /// Lock the shared state, carrying on even if another thread panicked while holding it.
    fn shared() -> Option<MutexGuard<'static, Shared>> {
        SHARED.get().map(|s| s.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Build an HICON with a proper alpha channel from RGBA pixels.
    unsafe fn make_icon(size: u32, rgba: &[u8]) -> HICON {
        unsafe {
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = size as i32;
            bi.bmiHeader.biHeight = -(size as i32); // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(std::ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if color.is_null() || bits.is_null() {
                return std::ptr::null_mut();
            }
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
            for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                d.copy_from_slice(&[s[2], s[1], s[0], s[3]]); // RGBA -> BGRA
            }
            let mask_bits = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, mask_bits.as_ptr() as *const c_void);
            let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info);
            DeleteObject(color);
            DeleteObject(mask);
            icon
        }
    }

    fn notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ID;
        nid
    }

    /// Add the icon if it isn't there yet, otherwise refresh it when the state changed.
    /// If Explorer isn't ready (sign-in) or was restarted, this is retried on the next tick.
    fn update_icon(hwnd: HWND, force: bool) {
        let Some(state) = shared().map(|sh| (sh.running, sh.devices.len(), sh.config.active.clone())) else { return };
        let added = ICON_ADDED.load(Ordering::SeqCst);
        {
            let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
            if added && !force && shown.as_ref() == Some(&state) {
                return;
            }
            *shown = Some(state.clone());
        } // SHOWN unlocked before calling into the shell
        let (running, count, profile) = state;
        let mut nid = notify_data(hwnd);
        nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = if running { ICON_ON.load(Ordering::SeqCst) } else { ICON_OFF.load(Ordering::SeqCst) };
        let units = match count {
            0 => "no footswitch connected".to_string(),
            1 => "1 footswitch".to_string(),
            n => format!("{n} footswitches"),
        };
        let tip = format!(
            "{WINDOW_TITLE}\n{} - {units}\nProfile: {profile}",
            if running { "Sending keys" } else { "Not sending keys" }
        );
        for (d, s) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *d = s;
        }
        let ok = unsafe {
            if added {
                Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
            } else {
                // A stale icon from before an Explorer restart would make NIM_ADD fail; clear it first.
                Shell_NotifyIconW(NIM_DELETE, &notify_data(hwnd));
                Shell_NotifyIconW(NIM_ADD, &nid) != 0
            }
        };
        ICON_ADDED.store(ok, Ordering::SeqCst);
        if !ok {
            // Try again next tick.
            *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    /// Find this process's main eframe window (by title; it may be hidden).
    fn find_main_window(tray: HWND) -> HWND {
        struct Search {
            pid: u32,
            tray: HWND,
            found: HWND,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
            let r = catch_unwind(AssertUnwindSafe(|| unsafe {
                let s = &mut *(lparam as *mut Search);
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != s.pid || hwnd == s.tray {
                    return 1;
                }
                let mut buf = [0u16; 128];
                let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
                if n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == WINDOW_TITLE {
                    s.found = hwnd;
                    return 0;
                }
                1
            }));
            r.unwrap_or(0) // on panic: stop enumerating
        }
        let mut s = Search { pid: unsafe { GetCurrentProcessId() }, tray, found: std::ptr::null_mut() };
        unsafe { EnumWindows(Some(cb), &mut s as *mut Search as LPARAM) };
        s.found
    }

    fn main_window(tray: HWND) -> HWND {
        let cached = MAIN_HWND.load(Ordering::SeqCst);
        if !cached.is_null() && unsafe { IsWindow(cached) } != 0 {
            return cached;
        }
        let found = find_main_window(tray);
        MAIN_HWND.store(found, Ordering::SeqCst);
        found
    }

    fn show_main(main: HWND) {
        if main.is_null() {
            return;
        }
        unsafe {
            ShowWindow(main, SW_SHOW);
            if IsIconic(main) != 0 {
                ShowWindow(main, SW_RESTORE);
            }
            SetForegroundWindow(main);
        }
    }

    fn show_menu(hwnd: HWND) {
        let Some((running, profiles, active)) = shared().map(|sh| {
            let names: Vec<String> = sh.config.profiles.iter().map(|p| p.name.clone()).collect();
            (sh.running, names, sh.config.active.clone())
        }) else {
            return;
        };
        let main = main_window(hwnd);
        unsafe {
            let menu = CreatePopupMenu();
            AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, wide("Open").as_ptr());
            AppendMenuW(menu, MF_STRING | if running { MF_CHECKED } else { 0 }, CMD_SEND as usize, wide("Send keys").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            for (i, name) in profiles.iter().enumerate() {
                let flags = MF_STRING | if *name == active { MF_CHECKED } else { 0 };
                AppendMenuW(menu, flags, (CMD_PROFILE + i as u32) as usize, wide(&format!("Profile: {name}")).as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, wide("Exit").as_ptr());
            SetMenuDefaultItem(menu, CMD_OPEN, 0);
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd); // so the menu closes when clicking elsewhere
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            match cmd as u32 {
                CMD_OPEN => show_main(main),
                CMD_SEND => {
                    if let Some(mut sh) = shared() {
                        sh.running = !sh.running;
                    }
                }
                CMD_EXIT if !main.is_null() => {
                    EXIT_REQUESTED.store(true, Ordering::SeqCst);
                    PostMessageW(main, WM_CLOSE, 0, 0);
                }
                c if c >= CMD_PROFILE && ((c - CMD_PROFILE) as usize) < profiles.len() => {
                    let name = &profiles[(c - CMD_PROFILE) as usize];
                    if let Some(mut sh) = shared() {
                        sh.switch_profile(name);
                        sh.saved_active = Some(name.clone());
                    }
                    crate::config::Config::save_active_choice(name);
                }
                _ => {}
            }
        }
        update_icon(hwnd, false);
    }

    fn handle(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TIMER if wparam == TIMER_ID => {
                // A minimized main window goes to the tray instead of the taskbar.
                let main = main_window(hwnd);
                if !main.is_null() && unsafe { IsWindowVisible(main) != 0 && IsIconic(main) != 0 } {
                    unsafe { ShowWindow(main, SW_HIDE) };
                }
                update_icon(hwnd, false);
                Some(0)
            }
            WM_TRAY => {
                match lparam as u32 {
                    WM_LBUTTONUP => show_main(main_window(hwnd)),
                    WM_RBUTTONUP => show_menu(hwnd),
                    _ => {}
                }
                Some(0)
            }
            m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => {
                // Explorer (re)started: the tray was rebuilt, so add the icon again.
                ICON_ADDED.store(false, Ordering::SeqCst);
                update_icon(hwnd, true);
                Some(0)
            }
            _ => None,
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // Never let a panic unwind into Windows (that aborts the whole program); it's logged by
        // the panic hook and the message is simply treated as handled.
        match catch_unwind(AssertUnwindSafe(|| handle(hwnd, msg, wparam, lparam))) {
            Ok(Some(r)) => r,
            Ok(None) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            Err(_) => 0,
        }
    }

    pub fn spawn(shared: Arc<Mutex<Shared>>) {
        let _ = SHARED.set(shared);
        let _ = std::thread::Builder::new().name("tray".into()).spawn(move || unsafe {
            ICON_ON.store(make_icon(32, &icon_rgba(32, true)), Ordering::SeqCst);
            ICON_OFF.store(make_icon(32, &icon_rgba(32, false)), Ordering::SeqCst);
            TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::SeqCst);

            let hinst = GetModuleHandleW(std::ptr::null());
            let class = wide("PedalStickTray");
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(wndproc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            // A hidden top-level window (not message-only, so it gets "TaskbarCreated").
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            TRAY_HWND.store(hwnd, Ordering::SeqCst);
            update_icon(hwnd, true);
            SetTimer(hwnd, TIMER_ID, 200, None);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }

    /// Remove the icon (call on exit, or it lingers until the mouse passes over it).
    pub fn remove() {
        let hwnd = TRAY_HWND.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !hwnd.is_null() {
            let nid = notify_data(hwnd);
            unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn spawn(_shared: Arc<Mutex<Shared>>) {}
    pub fn remove() {}
}

pub use imp::*;
