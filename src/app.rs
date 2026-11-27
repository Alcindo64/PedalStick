//! egui window: status bar + profile bar, Monitor tab (raw bits + change log), Footswitch tab
//! (pedals, learn), Joysticks tab (live view, buttons -> keys, stick -> mouse), Settings tab.
//! Save/Revert sit at the bottom.

use crate::config::{self, Axis, Config, HatDir, JoyInput, JoyKey, JoyMouse, MouseDir, Pedal, Profile};
use crate::device::{self, LearnRequest, Shared};
use crate::joystick::{self, JoyLearn, JoyView, LearnTarget};
use crate::output;
use crate::platform::{self, Autostart};
use eframe::egui::{self, Color32, RichText};
use std::sync::{Arc, Mutex};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Monitor,
    Configure,
    Joysticks,
    Settings,
}

pub struct FootswitchApp {
    shared: Arc<Mutex<Shared>>,
    tab: Tab,
    /// Config being edited in the UI (pushed to the worker on every change).
    draft: Config,
    draft_version: u64,
    /// Last config written to / read from disk, to show "unsaved changes".
    saved: Config,
    message: Option<String>,
    /// "Start with Windows" state, read from the registry (not part of the JSON config).
    autostart: Autostart,
    /// Minimize the window on the first frame (set when launched by autostart).
    minimize_pending: bool,
    /// New name being typed while renaming the active profile.
    renaming: Option<String>,
}

const ON: Color32 = Color32::from_rgb(60, 200, 90);
const OFF: Color32 = Color32::from_rgb(70, 70, 70);
const WARN: Color32 = Color32::from_rgb(230, 80, 60);

impl FootswitchApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config, load_error: Option<String>, start_minimized: bool) -> Self {
        let shared = Arc::new(Mutex::new(Shared::new(config.clone())));
        let ctx = cc.egui_ctx.clone();
        device::spawn(shared.clone(), move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        crate::joystick::spawn(shared.clone(), move || ctx.request_repaint());
        crate::tray::spawn(shared.clone());
        FootswitchApp {
            shared,
            tab: Tab::Monitor,
            draft: config.clone(),
            draft_version: 1,
            saved: config,
            message: load_error.map(|e| format!("Could not load config, using defaults: {e}")),
            autostart: platform::autostart_status(),
            minimize_pending: start_minimized,
            renaming: None,
        }
    }

    /// Make `name` the active profile, and remember that choice on disk right away.
    fn select_profile(&mut self, name: String) {
        if self.draft.active == name {
            return;
        }
        self.draft.active = name.clone();
        self.shared.lock().unwrap().switch_profile(&name);
        if self.saved.profiles.iter().any(|p| p.name == name) {
            self.saved.active = name.clone();
            Config::save_active_choice(&name);
        }
        self.renaming = None;
    }

    /// Profile picker, new / rename / delete.
    fn profile_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Profile:");
            if let Some(name) = self.renaming.as_mut() {
                let resp = ui.add(egui::TextEdit::singleline(name).desired_width(160.0));
                let name = name.trim().to_string();
                let taken = self.draft.profiles.iter().any(|p| p.name == name && p.name != self.draft.active);
                let ok = !name.is_empty() && !taken;
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(ok, egui::Button::new("OK")).clicked() || (enter && ok) {
                    self.draft.profile_mut().name = name.clone();
                    self.draft.active = name;
                    self.renaming = None;
                } else if ui.button("Cancel").clicked() {
                    self.renaming = None;
                } else if taken {
                    ui.label(RichText::new("name already used").color(WARN));
                }
                return;
            }
            let names: Vec<String> = self.draft.profiles.iter().map(|p| p.name.clone()).collect();
            let mut chosen = self.draft.active.clone();
            egui::ComboBox::from_id_salt("profile").width(160.0).selected_text(&chosen).show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut chosen, n.clone(), n);
                }
            });
            if chosen != self.draft.active {
                self.select_profile(chosen);
            }
            ui.menu_button("➕ New", |ui| {
                let pedals = self.draft.profile().pedals.clone();
                let mut new = None;
                if ui.button("World of Warcraft (ready-made)").clicked() {
                    new = Some(Profile::wow(self.draft.unique_name("WoW"), pedals.clone()));
                }
                if ui.button("Copy of this profile").clicked() {
                    let mut p = self.draft.profile().clone();
                    p.name = self.draft.unique_name(&format!("{} copy", p.name));
                    new = Some(p);
                }
                if ui.button("Empty (keeps the pedals)").clicked() {
                    new = Some(Profile::empty(self.draft.unique_name("New profile"), pedals));
                }
                if let Some(p) = new {
                    let name = p.name.clone();
                    self.draft.profiles.push(p);
                    self.draft.active = name.clone();
                    self.push_draft();
                    {
                        let mut sh = self.shared.lock().unwrap();
                        sh.learn = None;
                        sh.joy_learn = None;
                    }
                    self.message = Some(format!("Created profile '{name}'. Click Save to keep it."));
                    ui.close();
                }
            });
            if ui.button("Rename").clicked() {
                self.renaming = Some(self.draft.active.clone());
            }
            if ui
                .add_enabled(self.draft.profiles.len() > 1, egui::Button::new("Delete"))
                .on_hover_text("Remove this profile (undo with Revert until you Save).")
                .clicked()
            {
                let i = self.draft.active_index();
                self.draft.profiles.remove(i);
                let next = self.draft.profiles[i.min(self.draft.profiles.len() - 1)].name.clone();
                self.draft.active = next;
                let mut sh = self.shared.lock().unwrap();
                sh.learn = None;
                sh.joy_learn = None;
            }
        });
    }

    fn push_draft(&mut self) {
        let mut sh = self.shared.lock().unwrap();
        sh.config = self.draft.clone();
        sh.config_version += 1;
        self.draft_version = sh.config_version;
    }
}

struct Snapshot {
    connected: bool,
    status: String,
    devices: Vec<device::DeviceView>,
    log: Vec<String>,
    pressed: Vec<bool>,
    running: bool,
    learning: Option<usize>,
    joysticks: Vec<JoyView>,
    joy_pressed: Vec<bool>,
    joy_learning: Option<LearnTarget>,
}

impl eframe::App for FootswitchApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.minimize_pending {
            self.minimize_pending = false;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        // Take a snapshot so the lock isn't held while drawing.
        // Close button with "close to tray" on: minimize instead (the tray then hides the window).
        // The tray's Exit sets EXIT_REQUESTED so that one still quits.
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && self.draft.close_to_tray && !crate::tray::exit_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let snap = {
            let mut sh = self.shared.lock().unwrap();
            if sh.config_version != self.draft_version {
                // Worker or tray changed the config (e.g. after "learn" or a profile switch).
                self.draft = sh.config.clone();
                self.draft_version = sh.config_version;
            }
            if let Some(name) = sh.saved_active.take() {
                if self.saved.profiles.iter().any(|p| p.name == name) {
                    self.saved.active = name;
                }
            }
            Snapshot {
                connected: sh.connected,
                status: sh.status.clone(),
                devices: sh.devices.clone(),
                log: sh.log.iter().cloned().collect(),
                pressed: sh.pressed.clone(),
                running: sh.running,
                learning: sh.learn.as_ref().map(|l| l.pedal),
                joysticks: sh.joysticks.clone(),
                joy_pressed: sh.joy_pressed.clone(),
                joy_learning: sh.joy_learn.as_ref().map(|l| l.target),
            }
        };

        egui::Panel::top("status").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 6.0, if snap.connected { ON } else { WARN });
                ui.label(&snap.status);
                match snap.joysticks.len() {
                    0 => {}
                    1 => {
                        ui.label("· 1 joystick");
                    }
                    n => {
                        ui.label(format!("· {n} joysticks"));
                    }
                }
                ui.separator();
                let mut running = snap.running;
                if ui.checkbox(&mut running, "Send keys").changed() {
                    self.shared.lock().unwrap().running = running;
                }
                ui.separator();
                for (i, p) in self.draft.profile().pedals.iter().enumerate() {
                    let down = snap.pressed.get(i).copied().unwrap_or(false);
                    ui.label(RichText::new(format!(" {} ", p.name)).color(Color32::WHITE).background_color(if down { ON } else { OFF }));
                }
            });
            ui.add_space(4.0);
            let before = self.draft.clone();
            self.profile_bar(ui);
            if self.draft != before {
                self.push_draft();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Monitor, "Monitor");
                ui.selectable_value(&mut self.tab, Tab::Configure, "Footswitch");
                ui.selectable_value(&mut self.tab, Tab::Joysticks, "Joysticks");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
            });
            ui.add_space(2.0);
        });

        if self.tab != Tab::Monitor {
            egui::Panel::bottom("save").show(ui, |ui| {
                ui.add_space(4.0);
                self.save_bar(ui);
                ui.add_space(4.0);
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let before = self.draft.clone();
            match self.tab {
                Tab::Monitor => self.monitor_tab(ui, &snap),
                Tab::Configure => self.configure_tab(ui, &snap),
                Tab::Joysticks => self.joysticks_tab(ui, &snap),
                Tab::Settings => self.settings_tab(ui),
            }
            if self.draft != before {
                self.push_draft();
            }
        });
    }
}

impl FootswitchApp {
    /// "Start with Windows" checkbox. Applied immediately (it lives in the registry,
    /// not in footswitch.json, so Save/Revert don't affect it).
    fn autostart_ui(&mut self, ui: &mut egui::Ui) {
        let mut enabled = self.autostart != Autostart::Off;
        if ui
            .checkbox(&mut enabled, "Start with Windows (minimized)")
            .on_hover_text("Adds this program to your Windows sign-in startup list. Takes effect immediately.")
            .changed()
        {
            self.apply_autostart(enabled);
        }
        if let Autostart::OtherPath(cmd) = &self.autostart {
            let cmd = cmd.clone();
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Startup currently runs a different copy: {cmd}")).color(Color32::YELLOW).small());
                if ui.small_button("Use this copy").clicked() {
                    self.apply_autostart(true);
                }
            });
        }
    }

    fn apply_autostart(&mut self, enable: bool) {
        if let Err(e) = platform::set_autostart(enable) {
            self.message = Some(format!("Could not change startup setting: {e}"));
        }
        self.autostart = platform::autostart_status();
    }

    fn monitor_tab(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        if snap.devices.iter().all(|d| d.raw.is_empty()) {
            ui.label("No data from the footswitch yet.");
        }
        for d in snap.devices.iter().filter(|d| !d.raw.is_empty()) {
            ui.label(RichText::new(format!("Footswitch #{}", d.serial)).strong());
            ui.label(format!("Raw state ({}): {}", d.source, device::hex(&d.raw)));
            ui.add_space(4.0);
            egui::Grid::new(("bits", &d.serial)).spacing([6.0, 4.0]).show(ui, |ui| {
                ui.label("");
                for bit in (0..8).rev() {
                    ui.label(RichText::new(format!("b{bit}")).monospace());
                }
                ui.end_row();
                // In the feature report only bytes 0 and 1 (Delcom ports 0 and 1) carry pin states.
                let rows = if d.source == "feature report 100" { 2 } else { d.raw.len() };
                for (byte, value) in d.raw.iter().enumerate().take(rows) {
                    ui.label(RichText::new(format!("byte {byte}  {value:02X}")).monospace());
                    for bit in (0..8u8).rev() {
                        let set = value & (1 << bit) != 0;
                        let mapped = self
                            .draft
                            .profile()
                            .pedals
                            .iter()
                            .find(|p| p.on_device(&d.serial) && p.byte == byte && p.bit == bit);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 18.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 3.0, if set { ON } else { OFF });
                        if let Some(p) = mapped {
                            ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(2.0, Color32::YELLOW), egui::StrokeKind::Outside);
                            resp.on_hover_text(format!("pedal '{}'", p.name));
                        }
                    }
                    ui.end_row();
                }
            });
            ui.label(RichText::new("Yellow outline = bit assigned to a pedal.").small());
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Change log");
            if ui.small_button("Clear").clicked() {
                self.shared.lock().unwrap().log.clear();
            }
        });
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            for line in &snap.log {
                ui.label(RichText::new(line).monospace());
            }
        });
    }

    fn configure_tab(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let mut learn_clicked = None;
        let mut remove = None;
        let mut pedals = std::mem::take(&mut self.draft.profile_mut().pedals);

        // Units to offer in the "Footswitch" column: connected ones plus any the config mentions.
        let mut units: Vec<String> = snap.devices.iter().map(|d| d.serial.clone()).collect();
        for p in &pedals {
            if let Some(s) = &p.device {
                if !units.contains(s) {
                    units.push(s.clone());
                }
            }
        }
        let unit_label = |s: &Option<String>| match s {
            None => "Any".to_string(),
            Some(s) if snap.devices.iter().any(|d| &d.serial == s) => format!("#{s}"),
            Some(s) => format!("#{s} (unplugged)"),
        };

        egui::Grid::new("pedals").striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
            for h in ["", "Name", "Footswitch", "Byte", "Bit", "Pressed =", "Keys / mouse", ""] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (i, p) in pedals.iter_mut().enumerate() {
                let down = snap.pressed.get(i).copied().unwrap_or(false);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 7.0, if down { ON } else { OFF });
                ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(80.0));
                let combo = egui::ComboBox::from_id_salt(("dev", i))
                    .width(110.0)
                    .selected_text(unit_label(&p.device))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.device, None, unit_label(&None));
                        for s in &units {
                            ui.selectable_value(&mut p.device, Some(s.clone()), unit_label(&Some(s.clone())));
                        }
                    });
                if p.device.is_none() && snap.devices.len() > 1 {
                    combo.response.on_hover_text("Reacts to every footswitch. Click Learn and press the pedal to tie it to one unit.");
                }
                ui.add(egui::DragValue::new(&mut p.byte).range(0..=63));
                ui.add(egui::DragValue::new(&mut p.bit).range(0..=7));
                egui::ComboBox::from_id_salt(("pv", i))
                    .width(40.0)
                    .selected_text(p.pressed_value.to_string())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut p.pressed_value, 0, "0");
                        ui.selectable_value(&mut p.pressed_value, 1, "1");
                    });
                keys_field(ui, &mut p.keys, 140.0);
                ui.horizontal(|ui| {
                    if snap.learning == Some(i) {
                        ui.label(RichText::new("Press this pedal...").color(Color32::YELLOW));
                        if ui.small_button("Cancel").clicked() {
                            self.shared.lock().unwrap().learn = None;
                        }
                    } else if ui.add_enabled(snap.connected, egui::Button::new("Learn")).clicked() {
                        learn_clicked = Some(i);
                    }
                    if ui.small_button("✖").on_hover_text("Remove pedal").clicked() {
                        remove = Some(i);
                    }
                });
                ui.end_row();
            }
        });

        if let Some(i) = remove {
            pedals.remove(i);
            self.shared.lock().unwrap().learn = None;
        }
        ui.add_space(4.0);
        if ui.button("➕ Add pedal").clicked() {
            let n = pedals.len();
            pedals.push(Pedal {
                name: format!("pedal{}", n + 1),
                device: None,
                byte: 0,
                bit: n.min(7) as u8,
                pressed_value: 0,
                keys: format!("f{}", 13 + n.min(11)),
            });
        }
        self.draft.profile_mut().pedals = pedals;
        ui.add_space(6.0);
        ui.label(RichText::new(output::KEY_HELP).small());
        ui.label(RichText::new("Tip: F13-F24 don't exist on normal keyboards, so they never clash with real keys; map them to actions in your app or AutoHotkey.").small());

        if let Some(i) = learn_clicked {
            let mut sh = self.shared.lock().unwrap();
            let baselines = sh.devices.iter().filter(|d| !d.raw.is_empty()).map(|d| (d.serial.clone(), d.raw.clone())).collect();
            sh.learn = Some(LearnRequest { pedal: i, baselines });
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("General (all profiles)").strong());
        ui.add_space(4.0);
        ui.checkbox(&mut self.draft.send_on_startup, "Send keys automatically when the program starts");
        ui.checkbox(&mut self.draft.close_to_tray, "Close button (X) hides to the tray instead of quitting")
            .on_hover_text("Use Exit in the tray icon's right-click menu to quit.");
        self.autostart_ui(ui);
        ui.label(RichText::new("Minimizing always hides the window to the tray (notification area).").small());
    }

    /// Save / Revert / open folder, shown under the config tabs.
    fn save_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let dirty = self.draft != self.saved;
            if ui.add_enabled(dirty, egui::Button::new("💾 Save")).clicked() {
                match self.draft.save() {
                    Ok(()) => {
                        self.saved = self.draft.clone();
                        self.message = Some(format!("Saved to {}", Config::path().display()));
                    }
                    Err(e) => self.message = Some(format!("Save failed: {e}")),
                }
            }
            if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                match Config::load() {
                    Ok(c) => {
                        self.draft = c.clone();
                        self.saved = c;
                        self.push_draft();
                        self.message = None;
                    }
                    Err(e) => self.message = Some(e),
                }
            }
            if dirty {
                ui.label(RichText::new("Unsaved changes").color(Color32::YELLOW));
            }
            #[cfg(windows)]
            if ui.button("Open config folder").clicked() {
                if let Some(dir) = Config::path().parent() {
                    let _ = std::fs::create_dir_all(dir);
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                }
            }
        });
        if let Some(m) = &self.message {
            ui.label(m);
        }
    }

    fn joysticks_tab(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            joystick_live(ui, snap);
            ui.separator();
            self.joy_keys_ui(ui, snap);
            ui.separator();
            self.joy_mouse_ui(ui, snap);
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "WoW tip: map a button to 'mouse2' (held right mouse button) and use the mouse stick to steer \
                     camera and character (mouselook). Tick 'Only while held' with that same button to have the \
                     stick move the mouse only during mouselook. WoW expects one game action per press, so stick \
                     to plain key mappings: no macros or auto-repeat.",
                )
                .small(),
            );
        });
    }

    /// Joystick ids to offer in the "Joystick" column: connected ones plus any the config mentions.
    fn known_joy_ids(&self, snap: &Snapshot) -> Vec<String> {
        let mut ids: Vec<String> = snap.joysticks.iter().map(|j| j.id.clone()).collect();
        let p = self.draft.profile();
        let referenced = p.joy_keys.iter().map(|b| &b.device).chain(p.joy_mouse.iter().map(|m| &m.device));
        for id in referenced.flatten() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids
    }

    fn start_joy_learn(&self, target: LearnTarget) {
        let mut sh = self.shared.lock().unwrap();
        let baselines = sh.joysticks.iter().map(|j| (j.id.clone(), j.clone())).collect();
        sh.joy_learn = Some(JoyLearn { target, baselines });
    }

    /// Learn / Cancel / remove buttons at the end of a row.
    fn learn_cell(&self, ui: &mut egui::Ui, snap: &Snapshot, target: LearnTarget, prompt: &str) -> (bool, bool) {
        let (mut learn, mut remove) = (false, false);
        ui.horizontal(|ui| {
            if snap.joy_learning == Some(target) {
                ui.label(RichText::new(prompt).color(Color32::YELLOW));
                if ui.small_button("Cancel").clicked() {
                    self.shared.lock().unwrap().joy_learn = None;
                }
            } else if ui.add_enabled(!snap.joysticks.is_empty(), egui::Button::new("Learn")).clicked() {
                learn = true;
            }
            if ui.small_button("✖").on_hover_text("Remove").clicked() {
                remove = true;
            }
        });
        (learn, remove)
    }

    fn joy_keys_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.label(RichText::new("Buttons & directions → keys").strong());
        let known = self.known_joy_ids(snap);
        let max_buttons = snap.joysticks.iter().map(|j| j.num_buttons).max().unwrap_or(12).clamp(12, 32) as u8;
        let mut learn = None;
        let mut remove = None;
        let mut keys = std::mem::take(&mut self.draft.profile_mut().joy_keys);
        egui::Grid::new("joy_keys").striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
            for h in ["", "Name", "Joystick", "Input", "Keys / mouse", ""] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (i, b) in keys.iter_mut().enumerate() {
                indicator(ui, snap.joy_pressed.get(i).copied().unwrap_or(false));
                ui.add(egui::TextEdit::singleline(&mut b.name).desired_width(90.0));
                device_combo(ui, ("jk_dev", i), &mut b.device, &snap.joysticks, &known);
                ui.horizontal(|ui| {
                    let threshold = match b.input {
                        JoyInput::Axis { threshold, .. } => threshold,
                        _ => 0.5,
                    };
                    egui::ComboBox::from_id_salt(("jk_in", i)).width(90.0).selected_text(b.input.label()).show_ui(ui, |ui| {
                        for n in 1..=max_buttons {
                            ui.selectable_value(&mut b.input, JoyInput::Button { button: n }, format!("Button {n}"));
                        }
                        for dir in HatDir::ALL {
                            ui.selectable_value(&mut b.input, JoyInput::Hat { dir }, dir.label());
                        }
                        for axis in Axis::ALL {
                            for positive in [false, true] {
                                let opt = JoyInput::Axis { axis, positive, threshold };
                                ui.selectable_value(&mut b.input, opt, opt.label());
                            }
                        }
                    });
                    if let JoyInput::Axis { threshold, .. } = &mut b.input {
                        ui.add(egui::DragValue::new(threshold).range(0.05..=0.95).speed(0.01).prefix("past "))
                            .on_hover_text("How far from centre (0-1) the stick must be pushed.");
                    }
                });
                keys_field(ui, &mut b.keys, 120.0);
                let (l, r) = self.learn_cell(ui, snap, LearnTarget::Key(i), "Press a button or push the stick...");
                if l {
                    learn = Some(i);
                }
                if r {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            keys.remove(i);
            self.shared.lock().unwrap().joy_learn = None;
        }
        ui.label(RichText::new("Axes: X− = left, X+ = right, Y− = forward, Y+ = back.").small());
        ui.horizontal_wrapped(|ui| {
            if ui.button("➕ Add").clicked() {
                keys.push(JoyKey {
                    name: format!("button{}", keys.len() + 1),
                    device: None,
                    input: JoyInput::Button { button: 1 },
                    keys: "space".into(),
                });
            }
            for j in &snap.joysticks {
                if ui
                    .button(format!("➕ {}: stick → W Q S E", j.name))
                    .on_hover_text("Forward W, back S, turn left Q, turn right E (WoW: A/D strafe, Q/E turn).")
                    .clicked()
                {
                    keys.extend(config::movement_wqse(Some(j.id.clone())));
                }
            }
        });
        self.draft.profile_mut().joy_keys = keys;
        if let Some(i) = learn {
            self.start_joy_learn(LearnTarget::Key(i));
        }
    }

    fn joy_mouse_ui(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.label(RichText::new("Stick → mouse movement").strong());
        let known = self.known_joy_ids(snap);
        let mut learn = None;
        let mut remove = None;
        let max_buttons = snap.joysticks.iter().map(|j| j.num_buttons).max().unwrap_or(12).clamp(12, 32) as u8;
        let mut list = std::mem::take(&mut self.draft.profile_mut().joy_mouse);
        egui::Grid::new("joy_mouse").striped(true).spacing([8.0, 6.0]).show(ui, |ui| {
            for h in ["", "Name", "Joystick", "Axis", "Moves", "Invert", "Speed", "Dead zone", "Curve", "Ramp", "Only while held", ""] {
                ui.label(RichText::new(h).strong());
            }
            ui.end_row();
            for (i, m) in list.iter_mut().enumerate() {
                let v = joystick::mouse_axis_value(m, &snap.joysticks);
                indicator(ui, joystick::mouse_enabled(m, &snap.joysticks) && joystick::mouse_speed(m, v, f32::MAX) != 0.0);
                ui.add(egui::TextEdit::singleline(&mut m.name).desired_width(90.0));
                device_combo(ui, ("jm_dev", i), &mut m.device, &snap.joysticks, &known);
                egui::ComboBox::from_id_salt(("jm_axis", i)).width(40.0).selected_text(m.axis.label()).show_ui(ui, |ui| {
                    for a in Axis::ALL {
                        ui.selectable_value(&mut m.axis, a, a.label());
                    }
                });
                egui::ComboBox::from_id_salt(("jm_dir", i))
                    .width(80.0)
                    .selected_text(if m.target == MouseDir::Horizontal { "left/right" } else { "up/down" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut m.target, MouseDir::Horizontal, "left/right");
                        ui.selectable_value(&mut m.target, MouseDir::Vertical, "up/down");
                    });
                ui.checkbox(&mut m.invert, "");
                ui.add(egui::DragValue::new(&mut m.speed).range(10.0..=10000.0).speed(10.0).suffix(" px/s"))
                    .on_hover_text("Pointer speed at full deflection.");
                ui.add(egui::DragValue::new(&mut m.deadzone).range(0.0..=0.95).speed(0.01))
                    .on_hover_text("Movement around the centre that is ignored (0-1). Raise it if the pointer drifts.");
                ui.add(egui::DragValue::new(&mut m.curve).range(0.5..=4.0).speed(0.05))
                    .on_hover_text("1 = linear. Higher = slower near the centre for fine aiming, still fast at the edge.");
                ui.add(egui::DragValue::new(&mut m.ramp).range(0.0..=5.0).speed(0.05).suffix(" s"))
                    .on_hover_text("Seconds to build up to full speed while held. 0 = instant. Use ~0.5-1 s for digital (on/off) sticks.");
                ui.horizontal(|ui| {
                    let mut on = m.hold_button.is_some();
                    if ui
                        .checkbox(&mut on, "")
                        .on_hover_text("Only move the mouse while a button on this joystick is held.")
                        .changed()
                    {
                        m.hold_button = on.then_some(2);
                    }
                    if let Some(b) = m.hold_button.as_mut() {
                        egui::ComboBox::from_id_salt(("jm_hold", i)).width(80.0).selected_text(format!("Button {b}")).show_ui(ui, |ui| {
                            for n in 1..=max_buttons {
                                ui.selectable_value(b, n, format!("Button {n}"));
                            }
                        });
                    }
                });
                let (l, r) = self.learn_cell(ui, snap, LearnTarget::Mouse(i), "Move the stick...");
                if l {
                    learn = Some(i);
                }
                if r {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            list.remove(i);
            self.shared.lock().unwrap().joy_learn = None;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("➕ Add").clicked() {
                list.push(JoyMouse::analogue(None, Axis::X, MouseDir::Horizontal));
            }
            for j in &snap.joysticks {
                let id = Some(j.id.clone());
                if ui
                    .button(format!("➕ {}: analogue → mouse", j.name))
                    .on_hover_text("Further from centre = faster. For sticks like the Logitech Extreme 3D.")
                    .clicked()
                {
                    list.push(JoyMouse::analogue(id.clone(), Axis::X, MouseDir::Horizontal));
                    list.push(JoyMouse::analogue(id.clone(), Axis::Y, MouseDir::Vertical));
                }
                if ui
                    .button(format!("➕ {}: digital → mouse", j.name))
                    .on_hover_text("Starts slow and speeds up the longer it's held. For on/off sticks like the Competition Pro.")
                    .clicked()
                {
                    list.push(JoyMouse::digital(id.clone(), Axis::X, MouseDir::Horizontal));
                    list.push(JoyMouse::digital(id, Axis::Y, MouseDir::Vertical));
                }
            }
        });
        self.draft.profile_mut().joy_mouse = list;
        if let Some(i) = learn {
            self.start_joy_learn(LearnTarget::Mouse(i));
        }
    }
}

/// Key combo text box with Ctrl / Alt / Shift tick boxes and a parse error underneath.
fn keys_field(ui: &mut egui::Ui, keys: &mut String, width: f32) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(keys).desired_width(width));
            for (m, (_, label, _)) in output::MODIFIERS.iter().enumerate() {
                let mut on = output::has_modifier(keys, m);
                if ui.checkbox(&mut on, *label).changed() {
                    *keys = output::set_modifier(keys, m, on);
                }
            }
        });
        if let Err(e) = output::parse_combo(keys) {
            ui.label(RichText::new(e).color(WARN).small());
        }
    });
}

fn indicator(ui: &mut egui::Ui, on: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 7.0, if on { ON } else { OFF });
}

fn joy_label(device: &Option<String>, joys: &[JoyView]) -> String {
    match device {
        None => "Any".into(),
        Some(id) => match joys.iter().find(|j| &j.id == id) {
            Some(j) => j.name.clone(),
            None => format!("{id} (unplugged)"),
        },
    }
}

fn device_combo(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, device: &mut Option<String>, joys: &[JoyView], known: &[String]) {
    egui::ComboBox::from_id_salt(salt).width(150.0).selected_text(joy_label(device, joys)).show_ui(ui, |ui| {
        ui.selectable_value(device, None, "Any");
        for id in known {
            ui.selectable_value(device, Some(id.clone()), joy_label(&Some(id.clone()), joys));
        }
    });
}

/// Live axis position: a bar filled from the centre towards the current value.
fn axis_bar(ui: &mut egui::Ui, v: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(220.0, 12.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, OFF);
    let cx = rect.center().x;
    let x = cx + v.clamp(-1.0, 1.0) * rect.width() / 2.0;
    let fill = egui::Rect::from_min_max(egui::pos2(cx.min(x), rect.top()), egui::pos2(cx.max(x), rect.bottom()));
    p.rect_filled(fill, 3.0, ON);
    p.line_segment([egui::pos2(cx, rect.top()), egui::pos2(cx, rect.bottom())], egui::Stroke::new(1.0, Color32::WHITE));
}

fn joystick_live(ui: &mut egui::Ui, snap: &Snapshot) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Connected joysticks").strong());
        if ui.small_button("Rescan").on_hover_text("Look again for joysticks plugged in after the program started.").clicked() {
            joystick::rescan();
        }
    });
    if snap.joysticks.is_empty() {
        ui.label("No joysticks found.");
    }
    for j in &snap.joysticks {
        ui.add_space(4.0);
        ui.label(RichText::new(format!("{}   ({})", j.name, j.id)).strong());
        egui::Grid::new(("axes", &j.id)).spacing([8.0, 2.0]).show(ui, |ui| {
            for axis in Axis::ALL {
                if let Some(v) = j.axes[axis.index()] {
                    ui.label(RichText::new(axis.label()).monospace());
                    axis_bar(ui, v);
                    ui.label(RichText::new(format!("{v:+.2}")).monospace());
                    ui.end_row();
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Buttons");
            for n in 1..=j.num_buttons.min(32) as u8 {
                let bg = if j.button(n) { ON } else { OFF };
                ui.label(RichText::new(format!(" {n} ")).monospace().color(Color32::WHITE).background_color(bg));
            }
            if j.has_hat {
                ui.separator();
                let dirs: Vec<&str> = HatDir::ALL
                    .iter()
                    .filter(|d| j.hat_dir(**d))
                    .map(|d| d.label().trim_start_matches("Hat "))
                    .collect();
                ui.label(format!("Hat: {}", if dirs.is_empty() { "centre".to_string() } else { dirs.join(" + ") }));
            }
        });
    }
}
