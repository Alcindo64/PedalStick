# PedalStick

Use USB footswitches and joysticks as a keyboard and mouse on Windows.

PedalStick reads devices that games don't understand and turns them into ordinary key presses and
mouse movement. It started as a replacement for the lost software of the old **Linemaster USB
footswitch** (Delcom USB HID I/O chip), and now also handles game controllers. It was made for
World of Warcraft, which only listens to keyboard and mouse.

- **Footswitches:** each pedal sends a key, key combination or mouse button for as long as it's held.
  Several units can be connected at once. Each is recognised by its serial number, so each can
  have its own keys.
- **Joysticks:** buttons, the hat switch and stick directions send keys.
- **Analogue stick as mouse:** the further from centre, the faster the pointer moves. Dead zone,
  speed, curve and ramp can be adjusted. It can move the pointer only while a chosen button is held
  (handy for WoW mouselook).
- **Digital sticks** such as the Competition Pro ramp up smoothly when used as a mouse.
- **Profiles:** switch them in the app or from the tray. A ready-made WoW profile is included.
- **Learn buttons:** click Learn, press the pedal or move the stick, done.
- **Tray app:** starts with Windows, minimizes or closes to the tray, and the icon is green while
  sending.
- **Single small exe**, no installer framework and no runtime.

Mappings stay one press = one action: no macros or auto-repeat, so they stay within game rules.

## Tested hardware
| Device | USB ID | Notes |
|---|---|---|
| Linemaster footswitch (Delcom USB HID I/O) | 0FC5:B080 | Pedals on port 0, bits 0 and 1 |
| Logitech Extreme 3D Pro | 046D:C215 | Analogue X/Y, twist, throttle, 12 buttons, hat |
| Speedlink Competition Pro USB | 0738:2217 | Digital stick, 4 buttons |

Any joystick that Windows lists under "Set up USB game controllers" should work.

## Install
Download a release zip and unpack it, then right-click `Install.ps1` and choose **Run with PowerShell**.
Or run it from a PowerShell window:
```powershell
powershell -ExecutionPolicy Bypass -File .\Install.ps1 [-KeepConfig] [-Autostart]
```
The app goes to `%LOCALAPPDATA%\Programs\PedalStick`, the config to `%APPDATA%\PedalStick\pedalstick.json`,
and a Start menu shortcut is added.

**User guide:** https://alcindo64.github.io/PedalStick/ (also included in the zip as `How-to.html`).
Its source is [docs/how-to.html](docs/how-to.html).

## Build
1. Install Rust from https://rustup.rs, with the default MSVC toolchain.
2. `cargo run` builds a debug version with a console window, `cargo test` runs the tests, and
   `cargo build --release` produces `target\release\pedalstick.exe`.
3. `packaging\make-package.ps1` builds `dist\PedalStick.zip` (exe, guide, sample config, installer).

`cargo run --example probe` lists connected footswitch units with their serials and raw reports.

## Layout
| Path | Contents |
|---|---|
| `src/device.rs` | Footswitch reading (hidapi), learn, key sending |
| `src/joystick.rs` | Joysticks through winmm, stick-to-mouse |
| `src/output.rs` | Key and mouse names, Win32 `SendInput` |
| `src/config.rs` | Profiles and JSON config |
| `src/app.rs` | The window (egui/eframe) |
| `src/tray.rs`, `src/platform.rs` | Tray icon, single instance, autostart, crash log |
| `reference/footswitch.py` | The original Python prototype |

## License
MIT. See [LICENSE](LICENSE).
