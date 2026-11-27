//! Windows integration: single-instance guard and "Start with Windows" (HKCU Run key).
//! Non-Windows builds get no-op stubs so the UI can still be developed elsewhere.

pub const WINDOW_TITLE: &str = "PedalStick";
/// Command-line flag used by the autostart entry so the window starts minimized.
pub const MINIMIZED_ARG: &str = "--minimized";

/// Local date and time as "YYYY-MM-DD HH:MM:SS".
pub fn local_timestamp() -> String {
    #[cfg(windows)]
    {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
    #[cfg(not(windows))]
    {
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("unix {s}")
    }
}

/// Record every panic (message, location, thread) in crash.log next to the config file.
/// Release builds have no console, so without this a panic leaves no trace.
pub fn install_panic_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = crate::config::Config::path().with_file_name("crash.log");
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let line = format!("{}  v{}  thread '{thread}': {info}\n", local_timestamp(), env!("CARGO_PKG_VERSION"));
        // Keep the log small: start over once it passes 256 KB.
        let append = std::fs::metadata(&path).map(|m| m.len() < 256 * 1024).unwrap_or(true);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let file = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&path);
        if let Ok(mut f) = file {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
        default(info);
    }));
}

/// A simple round "pedal button" icon as RGBA pixels (size x size).
/// Green when keys are being sent, grey when not.
pub fn icon_rgba(size: u32, active: bool) -> Vec<u8> {
    let (r, g, b) = if active { (60u8, 200u8, 90u8) } else { (140, 140, 140) };
    let c = size as f32 / 2.0;
    let outer = c - 0.5;
    let ring = outer * 0.16;
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let alpha = (outer - d + 0.5).clamp(0.0, 1.0);
            // Dark rim, coloured face, lighter centre "button".
            let (pr, pg, pb) = if d > outer - ring {
                (30, 30, 30)
            } else if d < outer * 0.38 {
                (r.saturating_add(50), g.saturating_add(40), b.saturating_add(50))
            } else {
                (r, g, b)
            };
            px.extend_from_slice(&[pr, pg, pb, (alpha * 255.0) as u8]);
        }
    }
    px
}

/// What the Run key currently says about this app.
#[derive(Clone, Debug, PartialEq)]
pub enum Autostart {
    Off,
    /// Registered and pointing at this executable.
    On,
    /// Registered, but for a different path (e.g. the exe was moved, or a debug build).
    OtherPath(String),
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, MB_ICONINFORMATION, MB_OK, MessageBoxW, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindow,
    };

    const MUTEX_NAME: &str = "Local\\PedalStick.SingleInstance";
    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE: &str = "PedalStick";
    /// The Run value used before the PedalStick rename.
    const OLD_RUN_VALUE: &str = "LinemasterFootswitch";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Returns true if this is the only running copy. The mutex handle is
    /// deliberately leaked so it lives until the process exits.
    pub fn acquire_single_instance() -> bool {
        let name = wide(MUTEX_NAME);
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            // If creation failed outright, don't block the user from running the app.
            handle.is_null() || GetLastError() != ERROR_ALREADY_EXISTS
        }
    }

    /// Bring the already-running copy to the front, or explain why we're exiting.
    pub fn activate_existing_instance() {
        let title = wide(WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
                SetForegroundWindow(hwnd);
            } else {
                let text = wide("PedalStick is already running.\n\nRunning two copies would send every pedal press twice.");
                MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
            }
        }
    }

    /// The command line the Run key should contain for this executable.
    pub fn autostart_command() -> Result<String, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(format!("\"{}\" {}", exe.display(), MINIMIZED_ARG))
    }

    /// First start after the rename: replace the old "Start with Windows" entry with one for
    /// this exe. Without this, sign-in would start the old copy (or nothing, if it was removed).
    pub fn migrate_old_autostart() {
        if read_run_value(OLD_RUN_VALUE).is_none() {
            return;
        }
        let (key, value) = (wide(RUN_KEY), wide(OLD_RUN_VALUE));
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        if registered_command().is_none() {
            let _ = set_autostart(true);
        }
    }

    fn registered_command() -> Option<String> {
        read_run_value(RUN_VALUE)
    }

    fn read_run_value(name: &str) -> Option<String> {
        let (key, value) = (wide(RUN_KEY), wide(name));
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let err = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
            )
        };
        if err != 0 {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1); // size includes the trailing NUL
        Some(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
    }

    pub fn autostart_status() -> Autostart {
        match registered_command() {
            None => Autostart::Off,
            Some(cmd) if Ok(&cmd) == autostart_command().as_ref() => Autostart::On,
            Some(cmd) => Autostart::OtherPath(cmd),
        }
    }

    pub fn set_autostart(enable: bool) -> Result<(), String> {
        let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
        let err = unsafe {
            if enable {
                let data = wide(&autostart_command()?);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    REG_SZ,
                    data.as_ptr() as *const c_void,
                    (data.len() * 2) as u32,
                )
            } else {
                match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) {
                    ERROR_FILE_NOT_FOUND => 0,
                    e => e,
                }
            }
        };
        if err == 0 { Ok(()) } else { Err(format!("registry error {err}")) }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn acquire_single_instance() -> bool {
        true
    }
    pub fn activate_existing_instance() {}
    pub fn migrate_old_autostart() {}
    pub fn autostart_status() -> Autostart {
        Autostart::Off
    }
    pub fn set_autostart(_enable: bool) -> Result<(), String> {
        Err("only supported on Windows".into())
    }
}

pub use imp::*;
