"""
footswitch.py - turns a Linemaster (Delcom USB I/O, VID 0FC5 / PID B080)
footswitch into keyboard keys on Windows.

Setup (once):
    pip install hidapi

Usage:
    python footswitch.py monitor   -> shows raw data from the switch; press pedals to see changes
    python footswitch.py learn     -> press each pedal when asked; saves footswitch.json
    python footswitch.py run       -> sends the keys defined in footswitch.json

Edit "keys" in footswitch.json, e.g. "f13", "space", "ctrl+shift+p", "pagedown",
or a mouse button: "mouse1".."mouse5" (mouse4 = back, mouse5 = forward),
"leftclick", "rightclick", "middleclick". Combos work too: "ctrl+mouse1".
A key is held down for as long as the pedal is pressed.
"""
import ctypes
import json
import os
import sys
import time

import hid

VID, PID = 0x0FC5, 0xB080
FEATURE_READ_PORTS = 100          # Delcom HID I/O "read ports" feature report
POLL_S = 0.01
CONFIG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "footswitch.json")


# ---------- device access ----------
def open_device():
    devs = hid.enumerate(VID, PID)
    if not devs:
        sys.exit("Footswitch (VID 0FC5, PID B080) not found. Is it plugged in?")
    d = hid.device()
    d.open_path(devs[0]["path"])
    d.set_nonblocking(1)
    return d


def read_state(d):
    """Return a bytes snapshot of the pin state, or None.
    Tries the Delcom feature report first, then falls back to input reports."""
    try:
        r = d.get_feature_report(FEATURE_READ_PORTS, 16)
        if r:
            return bytes(r)
    except (OSError, IOError, ValueError):
        pass
    r = d.read(64)
    return bytes(r) if r else None


def bits_differ(a, b):
    out = []
    for i in range(min(len(a), len(b))):
        x = a[i] ^ b[i]
        for bit in range(8):
            if x & (1 << bit):
                out.append((i, bit, bool(b[i] & (1 << bit))))
    return out


# ---------- keyboard output (SendInput) ----------
VK = {
    "ctrl": 0x11, "shift": 0x10, "alt": 0x12, "win": 0x5B,
    "space": 0x20, "enter": 0x0D, "tab": 0x09, "esc": 0x1B, "backspace": 0x08,
    "pageup": 0x21, "pagedown": 0x22, "end": 0x23, "home": 0x24,
    "left": 0x25, "up": 0x26, "right": 0x27, "down": 0x28,
    "insert": 0x2D, "delete": 0x2E,
    "playpause": 0xB3, "nexttrack": 0xB0, "prevtrack": 0xB1, "mute": 0xAD,
    "volumeup": 0xAF, "volumedown": 0xAE,
}
VK.update({f"f{n}": 0x6F + n for n in range(1, 25)})
VK.update({c: ord(c.upper()) for c in "abcdefghijklmnopqrstuvwxyz0123456789"})

KEYEVENTF_KEYUP = 0x0002


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", ctypes.c_ushort), ("wScan", ctypes.c_ushort),
                ("dwFlags", ctypes.c_ulong), ("time", ctypes.c_ulong),
                ("dwExtraInfo", ctypes.c_size_t)]


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", ctypes.c_long), ("dy", ctypes.c_long),
                ("mouseData", ctypes.c_ulong), ("dwFlags", ctypes.c_ulong),
                ("time", ctypes.c_ulong), ("dwExtraInfo", ctypes.c_size_t)]


class _U(ctypes.Union):
    _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT), ("pad", ctypes.c_byte * 32)]


class INPUT(ctypes.Structure):
    _fields_ = [("type", ctypes.c_ulong), ("u", _U)]


# mouse button name -> (down flag, up flag, mouseData)
MOUSE = {
    "mouse1": (0x0002, 0x0004, 0),   # left
    "mouse2": (0x0008, 0x0010, 0),   # right
    "mouse3": (0x0020, 0x0040, 0),   # middle
    "mouse4": (0x0080, 0x0100, 1),   # XBUTTON1 (back)
    "mouse5": (0x0080, 0x0100, 2),   # XBUTTON2 (forward)
}
MOUSE.update({"leftclick": MOUSE["mouse1"], "rightclick": MOUSE["mouse2"],
              "middleclick": MOUSE["mouse3"]})


def send_action(action, up):
    kind, code = action
    if kind == "key":
        i = INPUT(type=1)
        i.u.ki = KEYBDINPUT(code, 0, KEYEVENTF_KEYUP if up else 0, 0, 0)
    else:
        down_f, up_f, data = code
        i = INPUT(type=0)
        i.u.mi = MOUSEINPUT(0, 0, data, up_f if up else down_f, 0, 0)
    ctypes.windll.user32.SendInput(1, ctypes.byref(i), ctypes.sizeof(INPUT))


def parse_combo(text):
    actions = []
    for p in text.split("+"):
        name = p.strip().lower().replace(" ", "")
        if name in VK:
            actions.append(("key", VK[name]))
        elif name in MOUSE:
            actions.append(("mouse", MOUSE[name]))
        else:
            sys.exit(f"Unknown key name '{p}' in '{text}'. Known: "
                     f"{', '.join(sorted(VK) + sorted(MOUSE))}")
    return actions


def press_combo(actions):
    for a in actions:
        send_action(a, False)


def release_combo(actions):
    for a in reversed(actions):
        send_action(a, True)


# ---------- modes ----------
def monitor():
    d = open_device()
    print("Monitoring. Press the pedals (Ctrl+C to stop).")
    last = None
    while True:
        s = read_state(d)
        if s is not None and s != last:
            changes = bits_differ(last, s) if last else []
            print(s.hex(" "), " changed:", changes)
            last = s
        time.sleep(POLL_S)


def wait_for_change(d, baseline, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        s = read_state(d)
        if s is not None and s != baseline:
            ch = bits_differ(baseline, s)
            if ch:
                return ch[0], s
        time.sleep(POLL_S)
    return None, baseline


def learn():
    d = open_device()
    time.sleep(0.2)
    baseline = None
    while baseline is None:
        baseline = read_state(d)
        time.sleep(POLL_S)
    pedals = []
    defaults = ["f13", "f14", "f15", "f16"]
    for n, name in enumerate(["LEFT", "RIGHT"]):
        input(f"Release all pedals, then press Enter, then press and HOLD the {name} pedal...")
        baseline = read_state(d) or baseline
        (byte, bit, val), _ = wait_for_change(d, baseline)
        if byte is None:
            print("No change seen. Try 'monitor' mode to check the device.")
            return
        print(f"  {name}: byte {byte}, bit {bit}, pressed = {int(val)}")
        pedals.append({"name": name.lower(), "byte": byte, "bit": bit,
                       "pressed_value": int(val), "keys": defaults[n]})
        input("  Release it and press Enter.")
    with open(CONFIG, "w") as f:
        json.dump({"pedals": pedals}, f, indent=2)
    print(f"Saved {CONFIG}. Pedals send F13/F14 by default; edit 'keys' there to change.")


def run():
    if not os.path.exists(CONFIG):
        sys.exit("No footswitch.json yet. Run:  python footswitch.py learn")
    cfg = json.load(open(CONFIG))["pedals"]
    for p in cfg:
        p["vks"] = parse_combo(p["keys"])
        p["down"] = False
    while True:
        try:
            d = open_device()
            print("Running:", ", ".join(f"{p['name']} -> {p['keys']}" for p in cfg),
                  "(Ctrl+C to stop)")
            while True:
                s = read_state(d)
                if s is not None:
                    for p in cfg:
                        if p["byte"] >= len(s):
                            continue
                        pressed = bool(s[p["byte"]] & (1 << p["bit"])) == bool(p["pressed_value"])
                        if pressed and not p["down"]:
                            press_combo(p["vks"])
                            p["down"] = True
                        elif not pressed and p["down"]:
                            release_combo(p["vks"])
                            p["down"] = False
                time.sleep(POLL_S)
        except (OSError, IOError):
            for p in cfg:
                if p["down"]:
                    release_combo(p["vks"])
                    p["down"] = False
            print("Footswitch disconnected, waiting...")
            time.sleep(2)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "run"
    {"monitor": monitor, "learn": learn, "run": run}.get(mode, run)()
