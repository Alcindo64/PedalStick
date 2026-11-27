//! Background worker: polls every Delcom USB HID I/O chip (one per footswitch unit),
//! publishes raw state to the UI, handles "learn", and sends keys when running.
//!
//! Several units can be connected at once. They all share VID/PID, so each one is
//! identified by the serial number burned into its Delcom chip (feature report 10).
//! That serial stays the same whichever USB port the unit is plugged into.

use crate::config::{Config, Pedal};
use crate::output::{self, Action};
use hidapi::{HidApi, HidDevice};
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const VID: u16 = 0x0FC5; // Delcom Products
pub const PID: u16 = 0xB080; // Delcom USB HID I/O
/// Delcom HID I/O "read firmware" feature report: bytes 0..4 = serial number (LE).
const FEATURE_READ_FIRMWARE: u8 = 10;
/// Delcom HID I/O "read ports" feature report.
const FEATURE_READ_PORTS: u8 = 100;
/// Delcom reports are 8 bytes; anything after that is stale buffer contents.
const REPORT_LEN: usize = 8;
const POLL: Duration = Duration::from_millis(10);
/// How often to look for newly plugged-in units.
const SCAN: Duration = Duration::from_secs(1);
const LOG_LEN: usize = 200;

pub struct LearnRequest {
    pub pedal: usize,
    /// State of each unit (by serial) when Learn was clicked; filled in by the worker.
    pub baselines: HashMap<String, Vec<u8>>,
}

/// One connected footswitch unit, as seen by the UI.
#[derive(Clone)]
pub struct DeviceView {
    pub serial: String,
    /// Where the raw bytes come from: "feature report 100" or "input report".
    pub source: &'static str,
    pub raw: Vec<u8>,
}

/// State shared between the worker thread and the UI.
pub struct Shared {
    pub connected: bool,
    pub status: String,
    /// Connected units, sorted by serial.
    pub devices: Vec<DeviceView>,
    pub log: VecDeque<String>,
    pub pressed: Vec<bool>,
    /// When true, pedal presses are turned into keystrokes.
    pub running: bool,
    pub config: Config,
    /// Bumped whenever `config` changes so both sides can resync.
    pub config_version: u64,
    pub learn: Option<LearnRequest>,
    /// Connected joysticks (see joystick.rs).
    pub joysticks: Vec<crate::joystick::JoyView>,
    /// Per `config.joy_keys` entry: is it held right now?
    pub joy_pressed: Vec<bool>,
    pub joy_learn: Option<crate::joystick::JoyLearn>,
    /// Set when the tray switched profile (and saved that choice), so the UI can mark it as saved.
    pub saved_active: Option<String>,
}

impl Shared {
    pub fn new(config: Config) -> Self {
        Shared {
            connected: false,
            status: "Starting...".into(),
            devices: Vec::new(),
            log: VecDeque::new(),
            pressed: Vec::new(),
            running: config.send_on_startup,
            config,
            config_version: 1,
            learn: None,
            joysticks: Vec::new(),
            joy_pressed: Vec::new(),
            joy_learn: None,
            saved_active: None,
        }
    }

    /// Switch to another profile (from the UI or the tray). Cancels any Learn in progress.
    pub fn switch_profile(&mut self, name: &str) {
        if self.config.active != name && self.config.profiles.iter().any(|p| p.name == name) {
            self.config.active = name.to_string();
            self.config_version += 1;
            self.learn = None;
            self.joy_learn = None;
        }
    }

    pub fn push_log(&mut self, line: String) {
        if self.log.len() >= LOG_LEN {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }
}

/// Is this pedal pressed on (one of) the unit(s) it belongs to?
pub fn pedal_pressed(p: &Pedal, devices: &[DeviceView]) -> bool {
    devices.iter().any(|d| p.on_device(&d.serial) && p.is_pressed(&d.raw))
}

/// Returns (byte, bit, new_bit_value) for every bit that differs.
pub fn bit_changes(a: &[u8], b: &[u8]) -> Vec<(usize, u8, u8)> {
    let mut out = Vec::new();
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        let d = x ^ y;
        for bit in 0..8u8 {
            if d & (1 << bit) != 0 {
                out.push((i, bit, (y >> bit) & 1));
            }
        }
    }
    out
}

/// Read the current pin state. Tries the Delcom feature report first,
/// falls back to a non-blocking input report read.
fn read_state(dev: &HidDevice) -> Result<Option<(Vec<u8>, &'static str)>, hidapi::HidError> {
    let mut buf = [0u8; 16];
    buf[0] = FEATURE_READ_PORTS;
    if let Ok(n) = dev.get_feature_report(&mut buf) {
        if n > 0 {
            return Ok(Some((buf[..n.min(REPORT_LEN)].to_vec(), "feature report 100")));
        }
    }
    let mut ib = [0u8; 64];
    let n = dev.read_timeout(&mut ib, 0)?;
    Ok(if n > 0 { Some((ib[..n].to_vec(), "input report")) } else { None })
}

/// The unit's Delcom serial number, as a decimal string.
fn read_serial(dev: &HidDevice) -> Option<String> {
    let mut buf = [0u8; 16];
    buf[0] = FEATURE_READ_FIRMWARE;
    match dev.get_feature_report(&mut buf) {
        Ok(n) if n >= 4 => Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]).to_string()),
        _ => None,
    }
}

struct OpenDevice {
    path: CString,
    dev: HidDevice,
    view: DeviceView,
    last: Option<Vec<u8>>,
}

pub fn spawn(shared: Arc<Mutex<Shared>>, repaint: impl Fn() + Send + 'static) {
    std::thread::spawn(move || worker(shared, repaint));
}

fn worker(shared: Arc<Mutex<Shared>>, repaint: impl Fn()) {
    let start = Instant::now();
    let stamp = || start.elapsed().as_secs_f32();
    let mut api = match HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            shared.lock().unwrap().status = format!("HID init failed: {e}");
            repaint();
            return;
        }
    };
    let mut open: Vec<OpenDevice> = Vec::new();
    let mut next_scan = Instant::now();
    let mut seen_version = 0u64;
    let mut parsed: Vec<Option<Vec<Action>>> = Vec::new();
    // Actions currently held down, per pedal.
    let mut held: Vec<Option<Vec<Action>>> = Vec::new();

    let release_all = |held: &mut Vec<Option<Vec<Action>>>| {
        for h in held.iter_mut() {
            if let Some(a) = h.take() {
                output::release(&a);
            }
        }
    };

    loop {
        let mut changed = false;
        let mut lines: Vec<String> = Vec::new();

        // Look for newly plugged-in units.
        if Instant::now() >= next_scan {
            next_scan = Instant::now() + SCAN;
            let _ = api.refresh_devices();
            let found: Vec<CString> = api
                .device_list()
                .filter(|d| d.vendor_id() == VID && d.product_id() == PID)
                .map(|d| d.path().to_owned())
                .filter(|p| !open.iter().any(|o| &o.path == p))
                .collect();
            for path in found {
                let Ok(dev) = api.open_path(&path) else { continue };
                let mut serial = read_serial(&dev).unwrap_or_else(|| path.to_string_lossy().into_owned());
                // Two units reporting the same serial would be odd, but keep them apart anyway.
                let base = serial.clone();
                let mut n = 2;
                while open.iter().any(|o| o.view.serial == serial) {
                    serial = format!("{base}-{n}");
                    n += 1;
                }
                lines.push(format!("{:8.2}s  #{serial} connected", stamp()));
                open.push(OpenDevice { path, dev, view: DeviceView { serial, source: "", raw: Vec::new() }, last: None });
                changed = true;
            }
            open.sort_by(|a, b| a.view.serial.cmp(&b.view.serial));
        }

        // Read every unit; drop the ones that went away.
        let mut states: Vec<Option<Vec<u8>>> = Vec::with_capacity(open.len());
        let mut lost = false;
        open.retain_mut(|o| match read_state(&o.dev) {
            Ok(s) => {
                states.push(s.map(|(raw, source)| {
                    o.view.source = source;
                    raw
                }));
                true
            }
            Err(_) => {
                lines.push(format!("{:8.2}s  #{} disconnected", stamp(), o.view.serial));
                lost = true;
                false
            }
        });
        if lost {
            release_all(&mut held);
            changed = true;
        }

        {
            let mut sh = shared.lock().unwrap();
            for l in lines {
                sh.push_log(l);
            }

            // Config changed: drop held keys and re-parse.
            if sh.config_version != seen_version {
                release_all(&mut held);
                seen_version = sh.config_version;
                parsed = sh.config.profile().pedals.iter().map(|p| output::parse_combo(&p.keys).ok()).collect();
                held = vec![None; parsed.len()];
                changed = true;
            }
            if !sh.running && held.iter().any(|h| h.is_some()) {
                release_all(&mut held);
            }

            let mut learned = None;
            for (o, state) in open.iter_mut().zip(states) {
                let Some(s) = state else { continue };
                if o.last.as_ref() != Some(&s) {
                    let t = stamp();
                    let serial = &o.view.serial;
                    let line = match &o.last {
                        Some(prev) => {
                            let ch: Vec<String> = bit_changes(prev, &s)
                                .iter()
                                .map(|(by, bi, v)| format!("byte {by} bit {bi} -> {v}"))
                                .collect();
                            format!("{t:8.2}s  #{serial}  {}   {}", hex(&s), ch.join(", "))
                        }
                        None => format!("{t:8.2}s  #{serial}  {}   (initial)", hex(&s)),
                    };
                    sh.push_log(line);
                    o.view.raw = s.clone();
                    o.last = Some(s.clone());
                    changed = true;
                }

                // Learn: the first bit to change from the baseline, on any unit, belongs to the pedal.
                if let (Some(req), None) = (sh.learn.as_mut(), &learned) {
                    match req.baselines.get(&o.view.serial) {
                        None => {
                            req.baselines.insert(o.view.serial.clone(), s.clone());
                        }
                        Some(base) => {
                            if let Some(&(byte, bit, val)) = bit_changes(base, &s).first() {
                                learned = Some((req.pedal, o.view.serial.clone(), byte, bit, val));
                            }
                        }
                    }
                }
            }
            if let Some((idx, serial, byte, bit, val)) = learned {
                sh.learn = None;
                if let Some(p) = sh.config.profile_mut().pedals.get_mut(idx) {
                    p.device = Some(serial.clone());
                    p.byte = byte;
                    p.bit = bit;
                    p.pressed_value = val;
                }
                sh.config_version += 1;
                let t = stamp();
                sh.push_log(format!("{t:8.2}s  learned pedal {idx}: footswitch #{serial} byte {byte} bit {bit} pressed={val}"));
                changed = true;
            }

            let views: Vec<DeviceView> = open.iter().map(|o| o.view.clone()).collect();
            let connected = !views.is_empty();
            if sh.connected != connected || sh.devices.len() != views.len() || sh.status == "Starting..." {
                sh.status = match views.len() {
                    0 => "Footswitch not found (VID 0FC5, PID B080)".into(),
                    1 => "Connected: 1 footswitch".into(),
                    n => format!("Connected: {n} footswitches"),
                };
                changed = true;
            }
            sh.connected = connected;
            sh.devices = views;

            // Pedal states and key output.
            let pressed: Vec<bool> = sh.config.profile().pedals.iter().map(|p| pedal_pressed(p, &sh.devices)).collect();
            if pressed != sh.pressed {
                sh.pressed = pressed.clone();
                changed = true;
            }
            let learning = sh.learn.is_some() || sh.joy_learn.is_some();
            if sh.running && !learning && sh.config_version == seen_version {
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
        }
        if changed {
            repaint();
        }
        std::thread::sleep(if open.is_empty() { Duration::from_millis(250) } else { POLL });
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pedal(device: Option<&str>, bit: u8) -> Pedal {
        Pedal { name: "p".into(), device: device.map(Into::into), byte: 0, bit, pressed_value: 0, keys: "f13".into() }
    }

    fn dev(serial: &str, byte0: u8) -> DeviceView {
        DeviceView { serial: serial.into(), source: "", raw: vec![byte0, 0xFF] }
    }

    #[test]
    fn pedals_only_follow_their_own_unit() {
        let a_pressed = [dev("123456", 0xFE), dev("654321", 0xFF)];
        assert!(pedal_pressed(&pedal(Some("123456"), 0), &a_pressed));
        assert!(!pedal_pressed(&pedal(Some("654321"), 0), &a_pressed));
        // Unbound pedals (old configs) match any unit.
        assert!(pedal_pressed(&pedal(None, 0), &a_pressed));
        // Only the other unit plugged in: the bound pedal stays up.
        assert!(!pedal_pressed(&pedal(Some("123456"), 0), &[dev("654321", 0xFE)]));
    }
}
