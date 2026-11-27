//! Pedal configuration, stored as JSON in %APPDATA%\PedalStick\pedalstick.json.
//! The format is compatible with the footswitch.json written by reference/footswitch.py.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pedal {
    pub name: String,
    /// Which footswitch unit this pedal is on: its Delcom serial number (e.g. "654321").
    /// `None` = any unit (older configs, before several units were supported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Index into the raw state bytes read from the device.
    pub byte: usize,
    /// Bit number (0..=7) within that byte.
    pub bit: u8,
    /// Value of the bit (0 or 1) when the pedal is pressed.
    pub pressed_value: u8,
    /// Key/mouse combo, e.g. "f13", "ctrl+shift+p", "mouse5". See output.rs for names.
    pub keys: String,
}

impl Pedal {
    /// Does this pedal belong to the unit with this serial?
    pub fn on_device(&self, serial: &str) -> bool {
        self.device.as_deref().is_none_or(|d| d == serial)
    }

    pub fn is_pressed(&self, raw: &[u8]) -> bool {
        match raw.get(self.byte) {
            Some(b) => ((b >> self.bit) & 1) == self.pressed_value,
            None => false,
        }
    }
}

fn yes() -> bool {
    true
}

/// A joystick axis as Windows (winmm) numbers them. On the Logitech Extreme 3D, X/Y are the
/// stick, R is the twist and Z is the throttle slider (check the Joysticks tab).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
    Z,
    R,
    U,
    V,
}

impl Axis {
    pub const ALL: [Axis; 6] = [Axis::X, Axis::Y, Axis::Z, Axis::R, Axis::U, Axis::V];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn label(self) -> &'static str {
        ["X", "Y", "Z", "R", "U", "V"][self as usize]
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HatDir {
    Up,
    Down,
    Left,
    Right,
}

impl HatDir {
    pub const ALL: [HatDir; 4] = [HatDir::Up, HatDir::Down, HatDir::Left, HatDir::Right];
    pub fn label(self) -> &'static str {
        ["Hat up", "Hat down", "Hat left", "Hat right"][self as usize]
    }
}

/// Which joystick control triggers a key binding.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum JoyInput {
    /// Button number as Windows' game controller panel shows it (1-based).
    Button { button: u8 },
    /// Hat switch (POV) direction. Diagonals count for both neighbouring directions.
    Hat { dir: HatDir },
    /// Axis pushed past `threshold` (0..1 from centre) in one direction, e.g. stick left = X negative.
    /// For Y, negative = forward/up.
    Axis { axis: Axis, positive: bool, threshold: f32 },
}

impl JoyInput {
    pub fn label(&self) -> String {
        match *self {
            JoyInput::Button { button } => format!("Button {button}"),
            JoyInput::Hat { dir } => dir.label().into(),
            JoyInput::Axis { axis, positive, .. } => format!("{} {}", axis.label(), if positive { "+" } else { "−" }),
        }
    }
}

/// Joystick button / hat direction / axis direction -> held key or mouse button.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JoyKey {
    pub name: String,
    /// Joystick "VID:PID" (e.g. "046D:C215"); `None` = any joystick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(flatten)]
    pub input: JoyInput,
    pub keys: String,
}

/// Which way the pointer moves for a joystick axis.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MouseDir {
    /// Left/right.
    Horizontal,
    /// Up/down.
    Vertical,
}

/// Joystick axis -> mouse movement. Further from centre = faster.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct JoyMouse {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub axis: Axis,
    pub target: MouseDir,
    #[serde(default)]
    pub invert: bool,
    /// Pointer speed in pixels per second at full deflection.
    pub speed: f32,
    /// Fraction of travel around the centre that is ignored (0..1).
    pub deadzone: f32,
    /// 1 = linear; higher = finer control near the centre.
    pub curve: f32,
    /// Seconds to ramp up to full speed while held; 0 = instant. Gives digital
    /// (on/off) sticks a slow start for aiming and speed for long moves.
    pub ramp: f32,
    /// Only move the mouse while this button (on the same joystick) is held. `None` = always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_button: Option<u8>,
}

impl JoyMouse {
    /// Starting point for an analogue stick: speed follows how far it's pushed.
    pub fn analogue(device: Option<String>, axis: Axis, target: MouseDir) -> Self {
        JoyMouse {
            name: format!("mouse {}", if target == MouseDir::Horizontal { "left/right" } else { "up/down" }),
            device,
            axis,
            target,
            invert: false,
            speed: 1200.0,
            deadzone: 0.12,
            curve: 1.6,
            ramp: 0.0,
            hold_button: None,
        }
    }

    /// Starting point for a digital (on/off) stick: speed builds up the longer it's held.
    pub fn digital(device: Option<String>, axis: Axis, target: MouseDir) -> Self {
        JoyMouse { speed: 1400.0, deadzone: 0.5, curve: 1.0, ramp: 0.8, ..Self::analogue(device, axis, target) }
    }
}

/// The owner's joysticks (see the Joysticks tab for ids).
pub const LOGITECH_EXTREME_3D: &str = "046D:C215";
pub const COMPETITION_PRO: &str = "0738:2217";

fn joy_key(name: &str, device: &Option<String>, input: JoyInput, keys: &str) -> JoyKey {
    JoyKey { name: name.into(), device: device.clone(), input, keys: keys.into() }
}

/// Stick -> movement keys as WoW uses them: forward W, back S, turn left Q, turn right E
/// (A/D are strafe).
pub fn movement_wqse(device: Option<String>) -> Vec<JoyKey> {
    let axis = |axis, positive| JoyInput::Axis { axis, positive, threshold: 0.5 };
    vec![
        joy_key("forward", &device, axis(Axis::Y, false), "w"),
        joy_key("back", &device, axis(Axis::Y, true), "s"),
        joy_key("turn left", &device, axis(Axis::X, false), "q"),
        joy_key("turn right", &device, axis(Axis::X, true), "e"),
    ]
}

/// One named set of mappings (e.g. one per game).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    #[serde(default)]
    pub pedals: Vec<Pedal>,
    /// Joystick buttons/directions -> keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joy_keys: Vec<JoyKey>,
    /// Joystick axes -> mouse movement.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joy_mouse: Vec<JoyMouse>,
}

impl Profile {
    pub fn default_pedals() -> Vec<Pedal> {
        // On the owner's footswitch the pedals are byte 0, bits 0 and 1, pressed = 0.
        vec![
            Pedal { name: "left".into(), device: None, byte: 0, bit: 0, pressed_value: 0, keys: "f13".into() },
            Pedal { name: "right".into(), device: None, byte: 0, bit: 1, pressed_value: 0, keys: "f14".into() },
        ]
    }

    pub fn empty(name: String, pedals: Vec<Pedal>) -> Self {
        Profile { name, pedals, joy_keys: Vec::new(), joy_mouse: Vec::new() }
    }

    /// Ready-made World of Warcraft layout for the owner's hardware. `pedals` are kept from
    /// the current profile because they're tied to the footswitch units by Learn.
    pub fn wow(name: String, pedals: Vec<Pedal>) -> Self {
        let cp = Some(COMPETITION_PRO.to_string());
        let lg = Some(LOGITECH_EXTREME_3D.to_string());
        let button = |button| JoyInput::Button { button };
        let hat = |dir| JoyInput::Hat { dir };

        let mut joy_keys = movement_wqse(cp.clone());
        joy_keys.push(joy_key("jump", &cp, button(1), "space"));
        joy_keys.push(joy_key("next target", &cp, button(2), "tab"));
        joy_keys.push(joy_key("left click", &lg, button(1), "mouse1"));
        joy_keys.push(joy_key("right click / mouselook", &lg, button(2), "mouse2"));
        for (b, k) in (3u8..=12).zip(["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"]) {
            joy_keys.push(joy_key(&format!("action {k}"), &lg, button(b), k));
        }
        joy_keys.push(joy_key("action -", &lg, hat(HatDir::Left), "-"));
        joy_keys.push(joy_key("action =", &lg, hat(HatDir::Right), "="));
        joy_keys.push(joy_key("zoom in", &lg, hat(HatDir::Up), "wheelup"));
        joy_keys.push(joy_key("zoom out", &lg, hat(HatDir::Down), "wheeldown"));

        let joy_mouse = vec![
            JoyMouse::analogue(lg.clone(), Axis::X, MouseDir::Horizontal),
            JoyMouse::analogue(lg, Axis::Y, MouseDir::Vertical),
        ];
        Profile { name, pedals, joy_keys, joy_mouse }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(from = "RawConfig")]
pub struct Config {
    /// Never empty.
    pub profiles: Vec<Profile>,
    /// Name of the profile in use.
    pub active: String,
    /// Start sending keys immediately when the program starts.
    pub send_on_startup: bool,
    /// The window's close button hides it to the tray instead of quitting.
    pub close_to_tray: bool,
}

/// What's on disk. Also accepts the older single-profile format (pedals etc. at top level).
#[derive(Deserialize)]
struct RawConfig {
    #[serde(default)]
    profiles: Vec<Profile>,
    #[serde(default)]
    active: String,
    #[serde(default)]
    pedals: Option<Vec<Pedal>>,
    #[serde(default)]
    joy_keys: Vec<JoyKey>,
    #[serde(default)]
    joy_mouse: Vec<JoyMouse>,
    #[serde(default = "yes")]
    send_on_startup: bool,
    #[serde(default)]
    close_to_tray: bool,
}

impl From<RawConfig> for Config {
    fn from(r: RawConfig) -> Self {
        let mut profiles = r.profiles;
        if profiles.is_empty() {
            profiles.push(Profile {
                name: "Default".into(),
                pedals: r.pedals.unwrap_or_else(Profile::default_pedals),
                joy_keys: r.joy_keys,
                joy_mouse: r.joy_mouse,
            });
        }
        let active = if profiles.iter().any(|p| p.name == r.active) { r.active } else { profiles[0].name.clone() };
        Config { profiles, active, send_on_startup: r.send_on_startup, close_to_tray: r.close_to_tray }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            profiles: vec![Profile::empty("Default".into(), Profile::default_pedals())],
            active: "Default".into(),
            send_on_startup: true,
            close_to_tray: false,
        }
    }
}

impl Config {
    pub fn active_index(&self) -> usize {
        self.profiles.iter().position(|p| p.name == self.active).unwrap_or(0)
    }

    /// The profile in use.
    pub fn profile(&self) -> &Profile {
        &self.profiles[self.active_index()]
    }

    pub fn profile_mut(&mut self) -> &mut Profile {
        let i = self.active_index();
        &mut self.profiles[i]
    }

    /// `base`, or `base 2`, `base 3`... if that name is taken.
    pub fn unique_name(&self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while self.profiles.iter().any(|p| p.name == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        name
    }

    /// Remember the active profile on disk without saving any other unsaved edits.
    /// Does nothing if that profile hasn't been saved yet.
    pub fn save_active_choice(name: &str) {
        if let Ok(mut on_disk) = Config::load() {
            if on_disk.active != name && on_disk.profiles.iter().any(|p| p.name == name) {
                on_disk.active = name.to_string();
                let _ = on_disk.save();
            }
        }
    }

    pub fn path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("PedalStick").join("pedalstick.json")
    }

    /// Where versions before the PedalStick rename kept their config.
    fn old_path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("LinemasterFootswitch").join("footswitch.json")
    }

    /// First start after the rename: copy the old config to the new place. The old file is left
    /// where it was as a backup. Returns a message for the UI when something was copied.
    pub fn migrate_old_location() -> Option<String> {
        let (old, new) = (Self::old_path(), Self::path());
        if new.exists() || !old.exists() {
            return None;
        }
        std::fs::create_dir_all(new.parent()?).ok()?;
        std::fs::copy(&old, &new).ok()?;
        Some(format!("Moved your settings from {} to {}", old.display(), new.display()))
    }

    /// Load the config, or return defaults if no file exists yet.
    pub fn load() -> Result<Config, String> {
        let path = Self::path();
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Editors like Notepad may add a UTF-8 byte-order mark; serde_json rejects it.
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_single_profile_config_still_loads() {
        let old = r#"{ "pedals": [ { "name": "forward", "device": "654321", "byte": 0, "bit": 1,
            "pressed_value": 0, "keys": "W" } ], "joy_keys": [ { "name": "jump", "input": "button",
            "button": 1, "keys": "space" } ], "send_on_startup": false }"#;
        let c: Config = serde_json::from_str(old).unwrap();
        assert_eq!(c.profiles.len(), 1);
        assert_eq!(c.active, "Default");
        assert_eq!(c.profile().pedals[0].device.as_deref(), Some("654321"));
        assert_eq!(c.profile().joy_keys[0].input, JoyInput::Button { button: 1 });
        assert!(!c.send_on_startup && !c.close_to_tray);
    }

    /// Checks the real config on this PC loads. Run with `cargo test -- --ignored`.
    #[test]
    fn sample_config_loads() {
        let c: Config = serde_json::from_str(include_str!("../packaging/pedalstick.sample.json")).unwrap();
        assert_eq!(c.profile().pedals.len(), 2);
        assert!(c.profile().pedals.iter().all(|p| p.device.is_none()));
        assert_eq!(c.profile().joy_keys.len(), 12);
    }

    #[test]
    #[ignore]
    fn real_config_file_loads() {
        let c = Config::load().expect("config should load");
        for p in &c.profiles {
            println!("profile '{}': {} pedals, {} joy keys, {} joy mouse", p.name, p.pedals.len(), p.joy_keys.len(), p.joy_mouse.len());
        }
        println!("active: {}", c.active);
    }

    #[test]
    fn profiles_round_trip() {
        let mut c = Config::default();
        let name = c.unique_name("WoW");
        c.profiles.push(Profile::wow(name.clone(), c.profile().pedals.clone()));
        c.active = name;
        c.close_to_tray = true;
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.profile().name, "WoW");
        assert_eq!(c.unique_name("WoW"), "WoW 2");
        // Every key in the WoW template must parse.
        for k in &back.profile().joy_keys {
            assert!(crate::output::parse_combo(&k.keys).is_ok(), "{}", k.keys);
        }
    }
}
