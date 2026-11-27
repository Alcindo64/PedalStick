//! Turns key-combo strings like "ctrl+shift+p" or "mouse5" into synthetic
//! keyboard/mouse input via the Win32 SendInput API.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Windows virtual-key code.
    Key(u16),
    /// SendInput mouse flags for button down/up, plus mouseData (XBUTTON1/2).
    Mouse { down: u32, up: u32, data: u32 },
    /// One mouse-wheel notch on press (positive = up/away), nothing on release.
    Wheel(i32),
}

const MOUSE_LEFT: Action = Action::Mouse { down: 0x0002, up: 0x0004, data: 0 };
const MOUSE_RIGHT: Action = Action::Mouse { down: 0x0008, up: 0x0010, data: 0 };
const MOUSE_MIDDLE: Action = Action::Mouse { down: 0x0020, up: 0x0040, data: 0 };
const MOUSE_X1: Action = Action::Mouse { down: 0x0080, up: 0x0100, data: 1 }; // back
const MOUSE_X2: Action = Action::Mouse { down: 0x0080, up: 0x0100, data: 2 }; // forward

/// Help text listing accepted names.
pub const KEY_HELP: &str = "Combine with '+', e.g. ctrl+alt+1 or shift+f. Names: ctrl alt shift win \
(lctrl rctrl lalt ralt lshift rshift) space enter tab esc backspace pageup pagedown home end left right up down \
insert delete capslock numlock num0-num9 numplus numminus nummultiply numdivide numdot - = , . / ; ' [ ] \\ ` \
f1-f24 a-z 0-9 playpause nexttrack prevtrack mute volumeup volumedown \
mouse1-mouse5 (mouse4=back, mouse5=forward) leftclick rightclick middleclick wheelup wheeldown";

fn lookup(name: &str) -> Option<Action> {
    let vk = |v: u16| Some(Action::Key(v));
    match name {
        "ctrl" | "control" => vk(0x11),
        "shift" => vk(0x10),
        "alt" => vk(0x12),
        "lshift" => vk(0xA0),
        "rshift" => vk(0xA1),
        "lctrl" => vk(0xA2),
        "rctrl" => vk(0xA3),
        "lalt" => vk(0xA4),
        "ralt" | "altgr" => vk(0xA5),
        "win" | "windows" => vk(0x5B),
        "capslock" => vk(0x14),
        "numlock" => vk(0x90),
        "scrolllock" => vk(0x91),
        "printscreen" => vk(0x2C),
        "pause" => vk(0x13),
        "nummultiply" => vk(0x6A),
        "numplus" | "numadd" => vk(0x6B),
        "numminus" | "numsubtract" => vk(0x6D),
        "numdot" | "numdecimal" => vk(0x6E),
        "numdivide" => vk(0x6F),
        "-" | "minus" => vk(0xBD),
        "=" | "equals" => vk(0xBB),
        "," | "comma" => vk(0xBC),
        "." | "period" => vk(0xBE),
        "/" | "slash" => vk(0xBF),
        ";" | "semicolon" => vk(0xBA),
        "'" | "quote" => vk(0xDE),
        "\\" | "backslash" => vk(0xDC),
        "[" | "lbracket" => vk(0xDB),
        "]" | "rbracket" => vk(0xDD),
        "`" | "backtick" | "grave" => vk(0xC0),
        "space" => vk(0x20),
        "enter" | "return" => vk(0x0D),
        "tab" => vk(0x09),
        "esc" | "escape" => vk(0x1B),
        "backspace" => vk(0x08),
        "pageup" => vk(0x21),
        "pagedown" => vk(0x22),
        "end" => vk(0x23),
        "home" => vk(0x24),
        "left" => vk(0x25),
        "up" => vk(0x26),
        "right" => vk(0x27),
        "down" => vk(0x28),
        "insert" => vk(0x2D),
        "delete" | "del" => vk(0x2E),
        "playpause" => vk(0xB3),
        "nexttrack" => vk(0xB0),
        "prevtrack" => vk(0xB1),
        "mute" => vk(0xAD),
        "volumedown" => vk(0xAE),
        "volumeup" => vk(0xAF),
        "mouse1" | "leftclick" => Some(MOUSE_LEFT),
        "mouse2" | "rightclick" => Some(MOUSE_RIGHT),
        "mouse3" | "middleclick" => Some(MOUSE_MIDDLE),
        "mouse4" => Some(MOUSE_X1),
        "mouse5" => Some(MOUSE_X2),
        "wheelup" => Some(Action::Wheel(120)),
        "wheeldown" => Some(Action::Wheel(-120)),
        _ => {
            // num0..num9
            if let Some(n) = name.strip_prefix("num").and_then(|s| s.parse::<u16>().ok()) {
                if n <= 9 {
                    return vk(0x60 + n);
                }
            }
            // f1..f24
            if let Some(n) = name.strip_prefix('f').and_then(|s| s.parse::<u16>().ok()) {
                if (1..=24).contains(&n) {
                    return vk(0x6F + n);
                }
            }
            // single letter or digit
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => vk(c.to_ascii_uppercase() as u16),
                _ => None,
            }
        }
    }
}

/// Parse "ctrl+shift+p" / "Mouse 5" etc. Case and spaces are ignored.
pub fn parse_combo(text: &str) -> Result<Vec<Action>, String> {
    if text.trim().is_empty() {
        return Err("empty".into());
    }
    text.split('+')
        .map(|part| {
            let name: String = part.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
            lookup(&name).ok_or_else(|| format!("unknown key '{}'", part.trim()))
        })
        .collect()
}

/// Modifier tick boxes in the UI: (canonical name, label, every name that counts as it).
pub const MODIFIERS: [(&str, &str, &[&str]); 3] = [
    ("ctrl", "Ctrl", &["ctrl", "control", "lctrl", "rctrl"]),
    ("alt", "Alt", &["alt", "lalt", "ralt", "altgr"]),
    ("shift", "Shift", &["shift", "lshift", "rshift"]),
];

fn norm(part: &str) -> String {
    part.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

/// Is modifier `m` (index into MODIFIERS) part of this combo?
pub fn has_modifier(combo: &str, m: usize) -> bool {
    combo.split('+').any(|p| MODIFIERS[m].2.contains(&norm(p).as_str()))
}

/// Add or remove modifier `m`. Modifiers are kept first, in Ctrl, Alt, Shift order.
pub fn set_modifier(combo: &str, m: usize, on: bool) -> String {
    let parts: Vec<&str> = combo.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let group = |p: &str| MODIFIERS.iter().position(|(_, _, names)| names.contains(&norm(p).as_str()));
    let mut out: Vec<String> = Vec::new();
    for (i, (canonical, _, _)) in MODIFIERS.iter().enumerate() {
        let existing: Vec<&str> = parts.iter().copied().filter(|p| group(p) == Some(i)).collect();
        if i == m {
            if on {
                if existing.is_empty() {
                    out.push(canonical.to_string());
                } else {
                    out.extend(existing.iter().map(|s| s.to_string()));
                }
            }
        } else {
            out.extend(existing.iter().map(|s| s.to_string()));
        }
    }
    out.extend(parts.iter().filter(|p| group(p).is_none()).map(|s| s.to_string()));
    out.join("+")
}

pub fn press(actions: &[Action]) {
    for a in actions {
        send(a, false);
    }
}

pub fn release(actions: &[Action]) {
    for a in actions.iter().rev() {
        send(a, true);
    }
}

/// Move the mouse pointer by a relative amount (pixels, before Windows pointer speed).
#[cfg(windows)]
pub fn move_mouse(dx: i32, dy: i32) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput};
    if dx == 0 && dy == 0 {
        return;
    }
    let mut input = INPUT::default();
    input.r#type = INPUT_MOUSE;
    input.Anonymous.mi = MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn move_mouse(dx: i32, dy: i32) {
    if dx != 0 || dy != 0 {
        eprintln!("mouse move {dx} {dy}");
    }
}

#[cfg(windows)]
fn send(action: &Action, up: bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
        MOUSEEVENTF_WHEEL, MOUSEINPUT, MapVirtualKeyW, SendInput,
    };
    let mut input = INPUT::default();
    match *action {
        Action::Key(vk) => {
            // Include the hardware scan code too: some games read that instead of the virtual key.
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            // Arrows, Insert/Delete/Home/End/PageUp/PageDown and the right-hand Win key are "extended".
            // Right Ctrl/Alt, numpad divide, NumLock and PrintScreen too.
            let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0xA3 | 0xA5 | 0x6F | 0x90 | 0x2C);
            let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            input.r#type = INPUT_KEYBOARD;
            input.Anonymous.ki = KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
        }
        Action::Wheel(delta) => {
            if up {
                return;
            }
            input.r#type = INPUT_MOUSE;
            input.Anonymous.mi = MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            };
        }
        Action::Mouse { down, up: up_flag, data } => {
            input.r#type = INPUT_MOUSE;
            input.Anonymous.mi = MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: if up { up_flag } else { down },
                time: 0,
                dwExtraInfo: 0,
            };
        }
    }
    unsafe {
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
fn send(action: &Action, up: bool) {
    // Not supported off Windows; log so the rest of the app can still be developed/tested.
    eprintln!("send {:?} {}", action, if up { "up" } else { "down" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combos() {
        assert_eq!(parse_combo("f13").unwrap(), vec![Action::Key(0x7C)]);
        assert_eq!(parse_combo("Ctrl + Shift + P").unwrap(), vec![Action::Key(0x11), Action::Key(0x10), Action::Key(0x50)]);
        assert_eq!(parse_combo("Mouse 5").unwrap(), vec![MOUSE_X2]);
        assert!(parse_combo("f25").is_err());
        assert!(parse_combo("").is_err());
        assert_eq!(parse_combo("ctrl+alt+-").unwrap(), vec![Action::Key(0x11), Action::Key(0x12), Action::Key(0xBD)]);
        assert_eq!(parse_combo("shift+=").unwrap(), vec![Action::Key(0x10), Action::Key(0xBB)]);
        assert_eq!(parse_combo("num7").unwrap(), vec![Action::Key(0x67)]);
        assert_eq!(parse_combo("ralt+1").unwrap(), vec![Action::Key(0xA5), Action::Key(0x31)]);
    }

    #[test]
    fn modifier_checkboxes_edit_the_combo() {
        assert_eq!(set_modifier("1", 0, true), "ctrl+1");
        assert_eq!(set_modifier("ctrl+1", 2, true), "ctrl+shift+1");
        assert_eq!(set_modifier("shift+1", 1, true), "alt+shift+1");
        assert_eq!(set_modifier("Ctrl + Alt + 1", 0, false), "Alt+1");
        assert_eq!(set_modifier("rctrl+q", 0, true), "rctrl+q");
        assert!(has_modifier("LAlt+q", 1) && !has_modifier("q", 1));
    }
}
