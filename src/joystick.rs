//! Joysticks / game controllers, read through the Windows multimedia joystick API (winmm).
//! That API is built into Windows and handles any standard HID game controller, so no extra
//! drivers or crates are needed.
//!
//! Each joystick is identified by "VID:PID" (e.g. "046D:C215" = Logitech Extreme 3D).
//! A second identical stick gets "#2" appended.
//!
//! - `config.joy_keys`: button / hat direction / axis direction -> held key or mouse button.
//! - `config.joy_mouse`: axis -> relative mouse movement, faster the further it's pushed
//!   (analogue sticks) or the longer it's held (digital sticks, via `ramp`).
//!
//! Polling runs on its own thread every 8 ms. Looking for newly plugged-in sticks runs on a
//! second thread, because probing empty joystick slots can be slow and would stutter the mouse.

use crate::config::{Axis, HatDir, JoyInput, JoyKey, JoyMouse, MouseDir};
use crate::device::Shared;
use crate::output::{self, Action};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(8);
const SCAN: Duration = Duration::from_secs(3);
/// Don't repaint the UI more than ~30x a second just because an analogue axis jitters.
const REPAINT_EVERY: Duration = Duration::from_millis(33);

/// One connected joystick, as seen by the UI.
#[derive(Clone, Debug, PartialEq)]
pub struct JoyView {
    pub id: String,
    pub name: String,
    /// -1..1 per axis (X, Y, Z, R, U, V); `None` if the stick doesn't have that axis.
    pub axes: [Option<f32>; 6],
    /// Bit n = button n+1.
    pub buttons: u32,
    pub num_buttons: u32,
    pub has_hat: bool,
    /// Hat angle in hundredths of a degree (0 = up, 9000 = right); `None` = centred.
    pub hat: Option<u32>,
}

impl JoyView {
    pub fn axis(&self, a: Axis) -> f32 {
        self.axes[a.index()].unwrap_or(0.0)
    }

    pub fn button(&self, n: u8) -> bool {
        (1..=32).contains(&n) && self.buttons & (1 << (n - 1)) != 0
    }

    pub fn hat_dir(&self, dir: HatDir) -> bool {
        let Some(a) = self.hat else { return false };
        // 45-degree sectors either side, so diagonals count for both neighbours.
        match dir {
            HatDir::Up => a >= 31500 || a <= 4500,
            HatDir::Right => (4500..=13500).contains(&a),
            HatDir::Down => (13500..=22500).contains(&a),
            HatDir::Left => (22500..=31500).contains(&a),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LearnTarget {
    Key(usize),
    Mouse(usize),
}

pub struct JoyLearn {
    pub target: LearnTarget,
    /// State of each stick when Learn was clicked.
    pub baselines: HashMap<String, JoyView>,
}

fn matches(device: &Option<String>, j: &JoyView) -> bool {
    device.as_deref().is_none_or(|d| d == j.id)
}

pub fn input_active(input: &JoyInput, j: &JoyView) -> bool {
    match *input {
        JoyInput::Button { button } => j.button(button),
        JoyInput::Hat { dir } => j.hat_dir(dir),
        JoyInput::Axis { axis, positive, threshold } => {
            let v = j.axis(axis);
            if positive { v >= threshold } else { v <= -threshold }
        }
    }
}

pub fn key_pressed(b: &JoyKey, joys: &[JoyView]) -> bool {
    joys.iter().any(|j| matches(&b.device, j) && input_active(&b.input, j))
}

/// For Learn: the first control that moved away from the baseline.
/// With `axis_only`, buttons and the hat are ignored (for mouse bindings).
pub fn detect(base: &JoyView, now: &JoyView, axis_only: bool) -> Option<JoyInput> {
    if !axis_only {
        let new = now.buttons & !base.buttons;
        if new != 0 {
            return Some(JoyInput::Button { button: new.trailing_zeros() as u8 + 1 });
        }
        if let (None, Some(a)) = (base.hat, now.hat) {
            let dir = [HatDir::Up, HatDir::Right, HatDir::Down, HatDir::Left][((a + 4500) / 9000 % 4) as usize];
            return Some(JoyInput::Hat { dir });
        }
    }
    for axis in Axis::ALL {
        if let (Some(b), Some(n)) = (base.axes[axis.index()], now.axes[axis.index()]) {
            let delta = n - b;
            if delta.abs() >= 0.5 {
                return Some(JoyInput::Axis { axis, positive: delta > 0.0, threshold: 0.5 });
            }
        }
    }
    None
}

/// Signed pointer speed in pixels/second for axis value `v` (-1..1), given how long
/// (seconds) the axis has been outside the dead zone.
pub fn mouse_speed(m: &JoyMouse, v: f32, held: f32) -> f32 {
    let v = if m.invert { -v } else { v };
    let dz = m.deadzone.clamp(0.0, 0.95);
    let mag = v.abs();
    if mag <= dz {
        return 0.0;
    }
    let d = ((mag - dz) / (1.0 - dz)).min(1.0);
    let mut s = d.powf(m.curve.max(0.1)) * m.speed.max(0.0);
    if m.ramp > 0.0 {
        s *= 0.15 + 0.85 * (held / m.ramp).min(1.0);
    }
    s * v.signum()
}

/// Is this mouse binding allowed to move the pointer right now? (Its hold button, if any, is held.)
pub fn mouse_enabled(m: &JoyMouse, joys: &[JoyView]) -> bool {
    match m.hold_button {
        None => true,
        Some(b) => joys.iter().any(|j| matches(&m.device, j) && j.button(b)),
    }
}

/// The value of this mouse binding's axis: the strongest of the sticks it applies to.
pub fn mouse_axis_value(m: &JoyMouse, joys: &[JoyView]) -> f32 {
    joys.iter()
        .filter(|j| matches(&m.device, j))
        .map(|j| j.axis(m.axis))
        .fold(0.0, |acc: f32, v| if v.abs() > acc.abs() { v } else { acc })
}

pub fn spawn(shared: Arc<Mutex<Shared>>, repaint: impl Fn() + Send + 'static) {
    let found: Arc<Mutex<Vec<imp::Stick>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let found = found.clone();
        std::thread::spawn(move || {
            loop {
                let list = imp::scan();
                *found.lock().unwrap() = list;
                std::thread::sleep(SCAN);
            }
        });
    }
    std::thread::spawn(move || worker(shared, found, repaint));
}

/// Ask Windows to re-check for joysticks (e.g. one plugged in after the app started).
pub fn rescan() {
    imp::config_changed();
}

fn worker(shared: Arc<Mutex<Shared>>, found: Arc<Mutex<Vec<imp::Stick>>>, repaint: impl Fn()) {
    let start = Instant::now();
    let mut sticks: Vec<imp::Stick> = Vec::new();
    let mut seen_version = 0u64;
    let mut parsed: Vec<Option<Vec<Action>>> = Vec::new();
    let mut held: Vec<Option<Vec<Action>>> = Vec::new();
    // Per joy_mouse entry: when its axis left the dead zone.
    let mut moving_since: Vec<Option<Instant>> = Vec::new();
    let mut remainder = (0.0f32, 0.0f32);
    let mut last_tick = Instant::now();
    let mut dirty = false;
    let mut last_repaint = Instant::now();

    let release_all = |held: &mut Vec<Option<Vec<Action>>>| {
        for h in held.iter_mut() {
            if let Some(a) = h.take() {
                output::release(&a);
            }
        }
    };

    loop {
        let now = Instant::now();
        let dt = (now - last_tick).as_secs_f32().min(0.05);
        last_tick = now;
        let mut lines = Vec::new();

        // Pick up sticks the scanner found.
        if let Ok(list) = found.try_lock() {
            for s in list.iter() {
                if !sticks.iter().any(|o| o.joy_id == s.joy_id) {
                    lines.push(format!("{:8.2}s  joystick {} ({}) connected", start.elapsed().as_secs_f32(), s.id, s.name));
                    sticks.push(s.clone());
                }
            }
        }
        // Read them all; drop the ones that went away.
        let mut views = Vec::with_capacity(sticks.len());
        sticks.retain(|s| match imp::read(s) {
            Some(v) => {
                views.push(v);
                true
            }
            None => {
                lines.push(format!("{:8.2}s  joystick {} disconnected", start.elapsed().as_secs_f32(), s.id));
                false
            }
        });
        if !lines.is_empty() {
            // Forget them in the scanner's list too, so a re-plug is reported again.
            if let Ok(mut list) = found.lock() {
                list.retain(|s| sticks.iter().any(|o| o.joy_id == s.joy_id));
            }
        }

        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        {
            let mut sh = shared.lock().unwrap();
            for l in lines.drain(..) {
                sh.push_log(l);
                dirty = true;
            }
            if sticks.len() != sh.joysticks.len() {
                release_all(&mut held);
            }

            if sh.config_version != seen_version {
                release_all(&mut held);
                seen_version = sh.config_version;
                parsed = sh.config.profile().joy_keys.iter().map(|b| output::parse_combo(&b.keys).ok()).collect();
                held = vec![None; parsed.len()];
                moving_since = vec![None; sh.config.profile().joy_mouse.len()];
                dirty = true;
            }
            if !sh.running && held.iter().any(|h| h.is_some()) {
                release_all(&mut held);
            }

            // Learn.
            let mut learned = None;
            if let Some(req) = sh.joy_learn.as_mut() {
                let axis_only = matches!(req.target, LearnTarget::Mouse(_));
                for v in &views {
                    match req.baselines.get(&v.id) {
                        None => {
                            req.baselines.insert(v.id.clone(), v.clone());
                        }
                        Some(base) => {
                            if let Some(input) = detect(base, v, axis_only) {
                                learned = Some((req.target, v.id.clone(), input));
                                break;
                            }
                        }
                    }
                }
            }
            if let Some((target, id, input)) = learned {
                sh.joy_learn = None;
                match target {
                    LearnTarget::Key(i) => {
                        if let Some(b) = sh.config.profile_mut().joy_keys.get_mut(i) {
                            b.device = Some(id.clone());
                            b.input = input;
                        }
                    }
                    LearnTarget::Mouse(i) => {
                        if let (Some(m), JoyInput::Axis { axis, .. }) = (sh.config.profile_mut().joy_mouse.get_mut(i), input) {
                            m.device = Some(id.clone());
                            m.axis = axis;
                        }
                    }
                }
                sh.config_version += 1;
                let t = start.elapsed().as_secs_f32();
                sh.push_log(format!("{t:8.2}s  learned joystick {id}: {}", input.label()));
                dirty = true;
            }

            // Keys.
            let pressed: Vec<bool> = sh.config.profile().joy_keys.iter().map(|b| key_pressed(b, &views)).collect();
            if pressed != sh.joy_pressed {
                sh.joy_pressed = pressed.clone();
                dirty = true;
            }
            let active = sh.running && sh.learn.is_none() && sh.joy_learn.is_none() && sh.config_version == seen_version;
            if active {
                for (i, &down) in pressed.iter().enumerate() {
                    match (down, held[i].is_some(), &parsed[i]) {
                        (true, false, Some(actions)) => {
                            output::press(actions);
                            held[i] = Some(actions.clone());
                        }
                        (false, true, _) => {
                            if let Some(a) = held[i].take() {
                                output::release(&a);
                            }
                        }
                        _ => {}
                    }
                }
            }

            // Mouse.
            for (i, m) in sh.config.profile().joy_mouse.iter().enumerate() {
                let v = mouse_axis_value(m, &views);
                let outside = mouse_enabled(m, &views) && mouse_speed(m, v, f32::MAX) != 0.0;
                let since = &mut moving_since[i];
                if !outside {
                    *since = None;
                    continue;
                }
                let held_for = since.get_or_insert(now).elapsed().as_secs_f32();
                if active {
                    let s = mouse_speed(m, v, held_for) * dt;
                    match m.target {
                        MouseDir::Horizontal => dx += s,
                        MouseDir::Vertical => dy += s,
                    }
                }
            }

            if sh.joysticks != views {
                sh.joysticks = views;
                dirty = true;
            }
        }

        // Send whole pixels, carrying the fractions over to the next tick.
        if dx == 0.0 && dy == 0.0 {
            remainder = (0.0, 0.0);
        } else {
            remainder.0 += dx;
            remainder.1 += dy;
            let (ix, iy) = (remainder.0.trunc(), remainder.1.trunc());
            remainder.0 -= ix;
            remainder.1 -= iy;
            output::move_mouse(ix as i32, iy as i32);
        }

        if dirty && last_repaint.elapsed() >= REPAINT_EVERY {
            dirty = false;
            last_repaint = Instant::now();
            repaint();
        }
        std::thread::sleep(if sticks.is_empty() { Duration::from_millis(100) } else { POLL });
    }
}

#[cfg(windows)]
mod imp {
    use super::JoyView;
    use std::ffi::c_void;
    use windows_sys::Win32::Media::Multimedia::{
        JOY_RETURNBUTTONS, JOY_RETURNPOV, JOY_RETURNPOVCTS, JOY_RETURNR, JOY_RETURNU, JOY_RETURNV, JOY_RETURNX,
        JOY_RETURNY, JOY_RETURNZ, JOYCAPS_HASPOV, JOYCAPS_HASR, JOYCAPS_HASU, JOYCAPS_HASV, JOYCAPS_HASZ,
        JOYCAPS_POVCTS, JOYCAPSW, JOYERR_NOERROR, JOYINFOEX, joyGetDevCapsW, joyGetNumDevs, joyGetPosEx,
    };
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn joyConfigChanged(flags: u32) -> u32;
    }

    const POV_CENTERED: u32 = 0xFFFF;

    #[derive(Clone)]
    pub struct Stick {
        pub joy_id: u32,
        pub id: String,
        pub name: String,
        /// (min, max) per axis, or None if absent.
        ranges: [Option<(u32, u32)>; 6],
        num_buttons: u32,
        has_hat: bool,
        flags: u32,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The name Windows shows in "Set up USB game controllers".
    fn oem_name(vid: u16, pid: u16) -> Option<String> {
        let key = wide(&format!(
            "System\\CurrentControlSet\\Control\\MediaProperties\\PrivateProperties\\Joystick\\OEM\\VID_{vid:04X}&PID_{pid:04X}"
        ));
        let value = wide("OEMName");
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let mut buf = [0u16; 260];
            let mut size = (buf.len() * 2) as u32;
            let err = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    value.as_ptr(),
                    RRF_RT_REG_SZ,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                )
            };
            if err == 0 {
                let len = (size as usize / 2).saturating_sub(1).min(buf.len());
                let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }

    pub fn scan() -> Vec<Stick> {
        let n = unsafe { joyGetNumDevs() };
        let mut out: Vec<Stick> = Vec::new();
        for joy_id in 0..n {
            let mut info = JOYINFOEX { dwSize: size_of::<JOYINFOEX>() as u32, dwFlags: JOY_RETURNBUTTONS as u32, ..Default::default() };
            if unsafe { joyGetPosEx(joy_id, &mut info) } != JOYERR_NOERROR {
                continue;
            }
            let mut caps = JOYCAPSW::default();
            if unsafe { joyGetDevCapsW(joy_id as usize, &mut caps, size_of::<JOYCAPSW>() as u32) } != JOYERR_NOERROR {
                continue;
            }
            let (vid, pid, c) = (caps.wMid, caps.wPid, caps.wCaps);
            let has = |flag: u32| c & flag != 0;
            let ranges = [
                Some((caps.wXmin, caps.wXmax)),
                Some((caps.wYmin, caps.wYmax)),
                has(JOYCAPS_HASZ).then_some((caps.wZmin, caps.wZmax)),
                has(JOYCAPS_HASR).then_some((caps.wRmin, caps.wRmax)),
                has(JOYCAPS_HASU).then_some((caps.wUmin, caps.wUmax)),
                has(JOYCAPS_HASV).then_some((caps.wVmin, caps.wVmax)),
            ];
            let has_hat = has(JOYCAPS_HASPOV);
            let mut flags = (JOY_RETURNX | JOY_RETURNY | JOY_RETURNZ | JOY_RETURNR | JOY_RETURNU | JOY_RETURNV | JOY_RETURNBUTTONS) as u32;
            if has_hat {
                flags |= if has(JOYCAPS_POVCTS) { JOY_RETURNPOVCTS } else { JOY_RETURNPOV } as u32;
            }
            let base = format!("{vid:04X}:{pid:04X}");
            let mut id = base.clone();
            let mut k = 2;
            while out.iter().any(|s| s.id == id) {
                id = format!("{base}#{k}");
                k += 1;
            }
            let pname = String::from_utf16_lossy(&{ caps.szPname }).trim_end_matches('\0').trim().to_string();
            let name = oem_name(vid, pid).unwrap_or(if pname.is_empty() { format!("Joystick {base}") } else { pname });
            out.push(Stick { joy_id, id, name, ranges, num_buttons: caps.wNumButtons, has_hat, flags });
        }
        out
    }

    pub fn read(s: &Stick) -> Option<JoyView> {
        let mut info = JOYINFOEX { dwSize: size_of::<JOYINFOEX>() as u32, dwFlags: s.flags, ..Default::default() };
        if unsafe { joyGetPosEx(s.joy_id, &mut info) } != JOYERR_NOERROR {
            return None;
        }
        let raw = [info.dwXpos, info.dwYpos, info.dwZpos, info.dwRpos, info.dwUpos, info.dwVpos];
        let mut axes = [None; 6];
        for (i, r) in s.ranges.iter().enumerate() {
            if let Some((min, max)) = *r {
                if max > min {
                    let v = (raw[i].clamp(min, max) - min) as f32 / (max - min) as f32;
                    axes[i] = Some(v * 2.0 - 1.0);
                }
            }
        }
        let pov = info.dwPOV;
        Some(JoyView {
            id: s.id.clone(),
            name: s.name.clone(),
            axes,
            buttons: info.dwButtons,
            num_buttons: s.num_buttons,
            has_hat: s.has_hat,
            hat: (s.has_hat && pov != POV_CENTERED && pov < 36000).then_some(pov),
        })
    }

    pub fn config_changed() {
        unsafe { joyConfigChanged(0) };
    }
}

#[cfg(not(windows))]
mod imp {
    use super::JoyView;
    #[derive(Clone)]
    pub struct Stick {
        pub joy_id: u32,
        pub id: String,
        pub name: String,
    }
    pub fn scan() -> Vec<Stick> {
        Vec::new()
    }
    pub fn read(_s: &Stick) -> Option<JoyView> {
        None
    }
    pub fn config_changed() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(axes: [f32; 2], buttons: u32, hat: Option<u32>) -> JoyView {
        JoyView {
            id: "046D:C215".into(),
            name: "test".into(),
            axes: [Some(axes[0]), Some(axes[1]), None, Some(0.0), None, None],
            buttons,
            num_buttons: 12,
            has_hat: true,
            hat,
        }
    }

    #[test]
    fn hat_diagonals_count_for_both() {
        let v = view([0.0, 0.0], 0, Some(4500));
        assert!(v.hat_dir(HatDir::Up) && v.hat_dir(HatDir::Right));
        assert!(!v.hat_dir(HatDir::Down) && !v.hat_dir(HatDir::Left));
        assert!(!view([0.0, 0.0], 0, None).hat_dir(HatDir::Up));
    }

    #[test]
    fn learn_detects_buttons_hat_and_axes() {
        let base = view([0.0, 0.0], 0, None);
        assert_eq!(detect(&base, &view([0.0, 0.0], 0b100, None), false), Some(JoyInput::Button { button: 3 }));
        assert_eq!(detect(&base, &view([0.0, 0.0], 0, Some(27000)), false), Some(JoyInput::Hat { dir: HatDir::Left }));
        assert_eq!(
            detect(&base, &view([-1.0, 0.0], 0, None), false),
            Some(JoyInput::Axis { axis: Axis::X, positive: false, threshold: 0.5 })
        );
        // Mouse learn ignores buttons.
        assert_eq!(detect(&base, &view([0.0, 0.0], 1, None), true), None);
        // Small jitter isn't a move.
        assert_eq!(detect(&base, &view([0.1, -0.2], 0, None), false), None);
    }

    #[test]
    fn mouse_speed_scales_with_deflection_and_ramp() {
        let a = JoyMouse::analogue(None, Axis::X, MouseDir::Horizontal);
        assert_eq!(mouse_speed(&a, 0.05, 1.0), 0.0); // dead zone
        let half = mouse_speed(&a, 0.5, 1.0);
        let full = mouse_speed(&a, 1.0, 1.0);
        assert!(half > 0.0 && half < full);
        assert_eq!(full, a.speed);
        assert_eq!(mouse_speed(&a, -1.0, 1.0), -a.speed);

        let d = JoyMouse::digital(None, Axis::X, MouseDir::Horizontal);
        let early = mouse_speed(&d, 1.0, 0.0);
        let late = mouse_speed(&d, 1.0, 10.0);
        assert!(early > 0.0 && early < late * 0.2);
        assert_eq!(late, d.speed);
    }

    #[test]
    fn axis_threshold_keys() {
        let b = JoyKey {
            name: "left".into(),
            device: Some("046D:C215".into()),
            input: JoyInput::Axis { axis: Axis::X, positive: false, threshold: 0.5 },
            keys: "a".into(),
        };
        assert!(key_pressed(&b, &[view([-0.8, 0.0], 0, None)]));
        assert!(!key_pressed(&b, &[view([-0.3, 0.0], 0, None)]));
        let mut other = view([-0.8, 0.0], 0, None);
        other.id = "0738:2217".into();
        assert!(!key_pressed(&b, &[other]));
    }
}
