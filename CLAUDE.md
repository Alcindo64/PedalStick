# PedalStick: project notes for Claude

## What this is
**PedalStick** (formerly "Linemaster Footswitch") is a small Windows desktop app (Rust, egui/eframe)
that turns USB footswitches and joysticks into keyboard and mouse input. It started by making an old **Linemaster USB footswitch**
(Lektro-Lok form factor, 2 pedals, wired USB) usable again. The original Linemaster
programming/runner software (Win95/Win7 era) is lost. This app replaces it, with a
**monitor**, a **configurator** and a **runner** in one windowed executable.

## Hardware facts (verified on the owner's PC)
- Enumerates as `USB\VID_0FC5&PID_B080` ("USB Input Device", bus-reported description
  "USB IO Controller") plus `HID\VID_0FC5&PID_B080` "HID-compliant vendor-defined device".
- VID 0x0FC5 = **Delcom Products** (formerly Delcom Engineering). PID 0xB080 = Delcom USB HID I/O chip.
- It is **not** a keyboard/mouse HID device. It only reports pin states, so a host program
  must stay running and turn pin changes into keystrokes. (Delcom's later "programmable
  footswitch" products enumerate as keyboards; this one does not.)
- Confirmed on Windows: the pedals change **byte 0, bits 0 and 1** of the raw state.
  Idle state reads `FF FF`, so pressed = 0 (pins pulled up).
- Several units can be connected at once. All are VID/PID 0FC5:B080 with no USB serial string. They are
  told apart by the **Delcom serial** in feature report 10 (bytes 0..4, little-endian u32, a six-digit
  number). Bytes 4..8 are firmware version/date (0x14, 4/11/08). `cargo run --example probe`
  dumps this for every connected unit.
- **This repository is public.** Never commit real serial numbers, Windows usernames, email addresses
  or the owner's own config. Use made-up serials such as 123456 / 654321 in tests and docs.

## How the device is read (src/device.rs)
1. `get_feature_report` with report ID **100** (Delcom HID I/O "read ports"). On Windows the
   report ID is *not* echoed: byte 0 = port 0, byte 1 = port 1. Truncated to 8 bytes.
2. Fallback: non-blocking `read_timeout(…, 0)` of input reports.
The raw bytes are shown as-is; pedals are defined by (byte, bit, pressed_value), so either
source works as long as Learn is used. If neither source changes when a pedal is pressed,
check Delcom's HID I/O datasheet. Ports may need configuring, or the chip may need a
different report ID/length.

## Architecture
- `src/main.rs`: loads config, starts eframe. Release builds use the `windows` subsystem (no console).
- `src/device.rs`: background thread opens **every** matching unit (rescans once a second), polls each
  every 10 ms, keeps a change log, does "learn" (first bit to change from a baseline on any unit; it
  also records that unit's serial in `Pedal.device`), and sends keys when `running`. A pedal with
  `device: None` (old configs) matches any unit.
  Shared state is `Arc<Mutex<Shared>>`. `config_version` is bumped on every config change so
  the UI and worker stay in sync. Held keys are released on config change, when sending is
  turned off, and on disconnect.
- `src/output.rs`: combo parser ("ctrl+shift+p", "f13", "mouse5"…) → `Action`s, sent with
  Win32 `SendInput` (windows-sys). Keys/buttons are held for as long as the pedal is held.
  Non-Windows builds just print, so the UI can be developed elsewhere.
- `src/config.rs`: JSON at `%APPDATA%\PedalStick\pedalstick.json`, made of
  `profiles` (each with name, pedals, joy_keys, joy_mouse), `active` (profile name), `send_on_startup`
  and `close_to_tray`. Use `config.profile()` / `profile_mut()` for the active profile. The older
  single-profile format (pedals at top level, as in the Python prototype) still loads, as profile
  "Default". A UTF-8 BOM is tolerated. Switching profile is saved to disk at once (`save_active_choice`)
  without saving other unsaved edits. `Profile::wow` is the ready-made WoW layout for the owner's
  sticks, and `movement_wqse` is the movement preset: W forward, S back, Q/E **turn**. In the owner's
  WoW, A/D strafe, so it is not WASD.
  `Config::migrate_old_location` copies the pre-rename config (`%APPDATA%\LinemasterFootswitch\footswitch.json`)
  on first start if the new file doesn't exist yet. The old folder is left as a backup.
- `src/platform.rs`: Windows-only bits. A single-instance guard (named mutex
  `Local\PedalStick.SingleInstance`; a second copy brings the first to the front
  and exits). "Start with Windows" writes `HKCU\...\CurrentVersion\Run\PedalStick`
  = `"<exe>" --minimized`. This lives in the registry, not in the JSON config. `migrate_old_autostart` replaces the pre-rename
  `LinemasterFootswitch` Run value with one for the running exe.
- `src/tray.rs`: notification-area icon on its own thread (raw Win32 via windows-sys, hidden
  window + Shell_NotifyIconW). **Re-entrancy rule:** the wndproc gets re-entered during
  ShowWindow / Shell_NotifyIconW / GetWindowTextW, because sent messages and broadcasts are
  delivered then. So tray state lives in statics/atomics, no lock is held across a Win32 call,
  and every `extern "system"` callback body runs in `catch_unwind`. A RefCell borrow held across
  ShowWindow caused a boot-time abort (0xc0000409, 2026-11-27). A stress test reproduces
  that: start with `--minimized`, keep minimizing the window, and flood the tray with TaskbarCreated.
  NIM_ADD is retried each tick until it succeeds, because Explorer may not be ready at sign-in.
- Panics are written to `%APPDATA%\PedalStick\crash.log` (`platform::install_panic_log`),
  because release builds have no console. A 200 ms timer hides the main window when it's minimized, so it
  leaves the taskbar. Left-click shows the window again. The right-click menu has Open / Send keys /
  one entry per profile / Exit. With `close_to_tray`, app.rs turns the window's close request into
  minimize (and so into the tray). The tray's Exit sets `tray::EXIT_REQUESTED`, so that close is let through.
  Joystick mouse rows can have `hold_button`: the mouse moves only while that button is held.
  Key fields have Ctrl/Alt/Shift tick boxes (`output::set_modifier`). The icon is green when sending keys and grey when not. `tray::remove()` runs after
  `run_native` returns. The icon pixels come from `platform::icon_rgba`, which also supplies the window icon.
- `src/joystick.rs`: game controllers through winmm (`joyGetPosEx`/`joyGetDevCapsW`; built in, no
  deps). A joystick's id is "VID:PID", and its name comes from the registry OEMName (szPname is just
  "Microsoft PC-joystick driver"). One thread scans the slots every 3 s (probing empty slots is slow), and
  one polls the found sticks every 8 ms. `config.joy_keys` maps a button, hat direction or axis-past-threshold
  to a held key. `config.joy_mouse` maps an axis to relative `SendInput` mouse moves:
  speed = ((|v|-deadzone)/(1-deadzone))^curve × speed, times a ramp (15%→100% over `ramp` s) for digital sticks.
  Owner's sticks: **046D:C215 Logitech Extreme 3D** (X/Y stick, R twist, Z throttle, 12 buttons, 4-dir hat)
  and **0738:2217 Speedlink Competition Pro** (digital: X/Y only ever ±1/0, 4 buttons).
  Target is World of Warcraft. Keep mappings 1 press = 1 action (no macros/turbo), per Blizzard policy.
- output.rs sends scan codes along with virtual keys (some games read scan codes). It also has `move_mouse`
  and `wheelup`/`wheeldown`.
- `src/app.rs`: UI. A top bar shows connection status, a "Send keys" toggle and live pedal
  indicators. Tabs: **Monitor** (raw hex, bit grid with mapped bits outlined, change log) and
  **Footswitch** (pedal table with name/unit/byte/bit/polarity/keys, Learn, add/remove) and
  **Joysticks** (live axes/buttons/hat, the key table and the mouse table, each with Learn and one-click presets).
  Save/Revert/open config folder sit in a bottom bar under both config tabs.

## Status
- Builds, tests and runs on Windows 11 with eframe 0.37, hidapi 2.6 and windows-sys 0.61. In daily use.
  eframe 0.37's `App` trait uses `fn ui(&mut self, ui: &mut egui::Ui, frame)` and
  `Panel::top(..).show(ui, ..)`. Don't "fix" it back to the old `update(ctx)` API.
- `reference/footswitch.py` is the working-design Python prototype (hidapi + ctypes SendInput)
  that this app was ported from. Use it as a cross-check.
- Public GitHub repository, MIT licence. Commit as the owner's GitHub no-reply address (set in the repo's git config).
## Ideas / TODO (ask the owner before doing big ones)
- Embedded exe icon (build.rs + winres / embed-resource) and version info. The window and tray already have one.
- Optional per-pedal modes: tap vs hold, repeat, and macro sequences.
- Release build: `cargo build --release` gives `target\release\pedalstick.exe`, a single
  file with no runtime needed.
- **Installed copy** (since 2026-11-27): `%LOCALAPPDATA%\Programs\PedalStick\pedalstick.exe`.
  The HKCU Run entry points there. After a release build, stop the app and copy the new exe over
  that one, or the owner keeps running the old version. `packaging\Install.ps1` does exactly that
  (and cleans up the old Linemaster Footswitch install). `packaging\make-package.ps1` builds `dist\PedalStick.zip`
  with the exe, `docs\how-to.html`, `packaging\pedalstick.sample.json` (one footswitch, no serials) and the installer.
  The how-to is also published as a claude.ai artifact; republish it after editing `docs\how-to.html`.
  `.github/workflows/pages.yml` publishes it to https://alcindo64.github.io/PedalStick/ on every push that changes `docs/`.

## Conventions
- Keep it a single small executable; avoid heavy dependencies.
- Don't block the UI thread on HID I/O; all device access stays in the worker thread.
