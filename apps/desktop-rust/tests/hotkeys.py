"""Replay desktop shortcuts on a private X11 display or Wayland portal."""
import ctypes as c
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import tempfile
import time


class X11:
    def __init__(self):
        self.xlib = c.CDLL("libX11.so.6")
        self.xtest = c.CDLL("libXtst.so.6")
        self.xlib.XOpenDisplay.restype = c.c_void_p
        self.display = c.c_void_p(self.xlib.XOpenDisplay(None))
        assert self.display.value, "X11 display unavailable"

    def keycode(self, symbol):
        self.xlib.XStringToKeysym.restype = c.c_ulong
        keysym = self.xlib.XStringToKeysym(symbol.encode())
        result = self.xlib.XKeysymToKeycode(self.display, c.c_ulong(keysym))
        assert result, symbol
        return result

    def reserve_conflicting_key(self):
        self.xlib.XDefaultRootWindow.restype = c.c_ulong
        self.root = c.c_ulong(self.xlib.XDefaultRootWindow(self.display))
        control_mask, alt_mask = 4, 8
        self.xlib.XGrabKey(self.display, self.keycode("k"), control_mask | alt_mask, self.root, 0, 1, 1)
        self.xlib.XSync(self.display, 0)

    def pulse(self, stage):
        self.press(("Control_L", "Alt_L", "j"), self.root)

    def zoom(self, chord, title="Hydra Harness"):
        symbols = {"Ctrl": "Control_L", "Alt": "Alt_L", "Shift": "Shift_L", "=": "equal", "-": "minus", "0": "0"}
        self.press_in_window([symbols[key] for key in chord.split("+")], title)

    def press_in_window(self, symbols, title="Hydra Harness"):
        tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
        windows = re.findall(r'^\s*(0x[\da-f]+) "' + re.escape(title) + r'[^\"]*":', tree, re.MULTILINE)
        assert len(windows) == 1, f"expected one {title} window, got {windows}"
        self.press(symbols, c.c_ulong(int(windows[0], 16)))

    def press(self, symbols, target=None):
        keys = [self.keycode(symbol) for symbol in symbols]
        if target is not None:
            self.xlib.XSetInputFocus(self.display, target, 2, 0)
            self.xlib.XSync(self.display, 0)
        for pressed, codes in [(1, keys), (0, reversed(keys))]:
            for code in codes:
                assert self.xtest.XTestFakeKeyEvent(self.display, code, pressed, 0), symbols
            self.xlib.XSync(self.display, 0)
            time.sleep(0.05)

    def menu(self, point, index, title="Hydra Harness"):
        self.click("click:" + point, title)
        for _ in range(index + 1):
            self.press(("Down",))
        self.press(("Return",))

    def click(self, stage, title="Hydra Harness", button=1):
        assert stage.startswith("click:"), stage
        x, y = map(int, stage.split(":", 1)[1].split(","))
        left, top = window_origin(title)
        assert self.xtest.XTestFakeMotionEvent(self.display, 0, left + x, top + y, 0)
        self.xlib.XSync(self.display, 0)
        time.sleep(0.1)
        for pressed in (1, 0):
            assert self.xtest.XTestFakeButtonEvent(self.display, button, pressed, 0)
            self.xlib.XSync(self.display, 0)
            time.sleep(0.05)

    def close(self):
        self.xlib.XCloseDisplay(self.display)


REPO = Path(__file__).resolve().parents[3]


def wait_for(label, check):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.1)
    raise AssertionError(f"did not observe {label}")


def start_compositor(width=1280, height=900):
    environment = {**os.environ, "QT_QPA_PLATFORM": "xcb"}
    environment.pop("WAYLAND_DISPLAY")
    return subprocess.Popen([
        "kwin_wayland", "--x11-display", os.environ["DISPLAY"], "--no-lockscreen", "--no-kactivities",
        "--socket", os.environ["WAYLAND_DISPLAY"], "--width", str(width), "--height", str(height),
    ], env=environment)


def window_origin(title):
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    window = re.search(r'^\s*(0x[\da-f]+) "' + re.escape(title), tree, re.MULTILINE)
    assert window is not None, f"missing {title} window"
    info = subprocess.check_output(["xwininfo", "-id", window[1]], text=True)
    return tuple(int(re.search(r"Absolute upper-left " + axis + r":\s+(-?\d+)", info)[1]) for axis in ("X", "Y"))


def run(root, mode, pulse, expected, options):
    environment = {
        **os.environ,
        "GDK_BACKEND": "x11",
        "HOME": str(root),
        "HYDRA_HOME": str(root / "home"),
        "HYDRA_TELEMETRY_DISABLED": "1",
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_DATA_HOME": str(root / "data"),
        "XDG_CACHE_HOME": str(root / "cache"),
        **options,
    }
    drive(["node", str(REPO / "apps/cli/lib/bin.js"), "desktop", "--smoke-" + mode],
          root, environment, mode, pulse, expected)


def drive(command, cwd, environment, mode, pulse, expected):
    desktop = subprocess.Popen(command, cwd=cwd, env=environment, start_new_session=True, stdout=subprocess.PIPE)
    stages = []
    buffer = b""
    deadline = time.monotonic() + 75
    try:
        while True:
            timeout = max(0, deadline - time.monotonic())
            assert select.select([desktop.stdout], [], [], timeout)[0], f"{mode} smoke timed out"
            data = os.read(desktop.stdout.fileno(), 8192)
            if not data:
                break
            lines = (buffer + data).split(b"\n")
            buffer = lines.pop()
            for line in lines:
                message = line.decode(errors="replace")
                print(message, flush=True)
                if message.startswith(f"hydra {mode} smoke: "):
                    stage = message.split(": ", 1)[1]
                    stages.append(stage.split(":", 1)[0])
                    pulse(stage)
        assert desktop.wait(timeout=10) == 0, f"desktop {mode} smoke failed"
        assert stages == expected, stages
    finally:
        if desktop.poll() is None:
            os.killpg(desktop.pid, signal.SIGTERM)
            desktop.wait(timeout=10)
        desktop.stdout.close()


def hotkeys(root, keyboard, wayland):
    workspace = root / "workspace"
    workspace.mkdir()
    options = {
        "GDK_BACKEND": "wayland" if wayland else "x11",
        "HYDRA_DESKTOP_HOTKEY_FIXTURE": str(workspace),
        "HYDRA_DESKTOP_HOTKEY_TRIGGER": "Alt+Shift+F8" if wayland else "Ctrl+Alt+J",
        "HYDRA_DESKTOP_HOTKEY_REOPEN": "",
    }
    run(root, "hotkeys", keyboard.pulse, ["workspace", "standalone", "disabled"], options)
    run(root, "hotkeys", keyboard.pulse, [], {**options, "HYDRA_DESKTOP_HOTKEY_REOPEN": "reopen"})


def zoom_and_layout(root, keyboard, window_mode, menus_only=False):
    snapshot = (Path(__file__).with_name("snapshots") / "zoom-shortcuts.expected.md").read_text()
    expected = re.findall(r"^(Ctrl\+[^:]+):", snapshot, re.MULTILINE)
    options = {"NO_AT_BRIDGE": "1", "GTK_MODULES": "", "GTK_IM_MODULE": "gtk-im-context-simple"}
    if window_mode is None:
        run(root, "zoom", keyboard.zoom, expected, {**options, "HYDRA_DESKTOP_WINDOW_PARITY": ""})
        return
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    system = {"HOME": str(root), "XDG_RUNTIME_DIR": str(runtime), "XDG_CONFIG_HOME": str(root / "config"),
              "XDG_DATA_HOME": str(root / "data"), "XDG_CACHE_HOME": str(root / "cache"),
              "WAYLAND_DISPLAY": "hydra-window-parity"}
    os.environ.update(system)
    if window_mode == "wayland":
        compositor = start_compositor(2240, 1260)
        title = "KDE Wayland Compositor"
        ready = (runtime / system["WAYLAND_DISPLAY"]).is_socket
    else:
        compositor = subprocess.Popen(["kwin_x11", "--no-kactivities"], env={**os.environ, "QT_QPA_PLATFORM": "xcb"})
        title = "Hydra Harness"
        ready = lambda: "window id # 0x" in subprocess.check_output(["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"], text=True)
    keys = {"SidebarClose": ("Control_L", "b"), "SidebarOpen": ("Control_L", "b"),
            "BottomOpen": ("Control_L", "j"), "BottomClose": ("Control_L", "j"),
            "FullScreenEnter": ("F11",)}
    menus = {"MenuUndo": 0, "MenuRedo": 1, "MenuSelectAll": 6, "MenuCopy": 3, "MenuPasteCopy": 4,
             "MenuCut": 2, "MenuPasteCut": 4, "MenuDelete": 5, "MenuSettings": 7, "MenuBrowser": 4,
             "MenuFiles": 3, "MenuTerminal": 2, "MenuRightTerminal": 2}
    stages = [*keys, "FullScreenExit", "NewChat"]
    if menus_only:
        expected = []
        stages = ["click", "EditText", "MenuUndo", "MenuRedo", "MenuSelectAll", "MenuCopy", "click", "MenuPasteCopy",
                  "click", "MenuCut", "click", "MenuPasteCut", "MenuDelete", "MenuSettings", "MenuBrowser", "MenuFiles",
                  "MenuTerminal", "BrowserKey", "FilesKey", "TerminalKey", "SettingsKey", "MenuRightTerminal"]
    keys.update({"EditText": ("x",), "SettingsKey": ("Control_L", "comma"), "FullScreenExit": ("F11",),
                 "NewChat": ("Control_L", "n"), "BrowserKey": ("Control_L", "Shift_L", "b"),
                 "FilesKey": ("Control_L", "p"), "TerminalKey": ("Control_L", "grave")})

    def pulse(stage):
        if stage in keys:
            keyboard.press_in_window(keys[stage], title)
        elif stage.startswith("click:"):
            keyboard.click(stage, title)
        elif (menu := stage.partition(":")[0]) in menus:
            keyboard.menu(stage.split(":", 1)[1], menus[menu], title)
        else:
            keyboard.zoom(stage, title)

    try:
        wait_for("private window manager", ready)
        run(root, "zoom", pulse, expected + stages, {**options, "HYDRA_DESKTOP_WINDOW_PARITY": "menus" if menus_only else "1",
                                                     "GDK_BACKEND": window_mode})
    finally:
        if compositor.poll() is None:
            compositor.terminate()
            try:
                compositor.wait(timeout=5)
            except subprocess.TimeoutExpired:
                compositor.kill()
                compositor.wait()


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if arguments == ["--wayland"]:
        os.execvp("dbus-run-session", ["dbus-run-session", "--", sys.executable, "-B", __file__, "--private-portal"])
    if arguments in ([], ["--zoom"], ["--workspace"], ["--window"], ["--window-wayland"], ["--menus"], ["--menus-wayland"]):
        private = "--private-" + arguments[0][2:] if arguments else "--private-display"
        screen = ["-s", "-screen 0 2240x1260x24"] if arguments and arguments != ["--workspace"] else []
        os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", *screen,
                                      sys.executable, __file__, private])
    wayland = arguments == ["--private-portal"]
    zoom = arguments == ["--private-zoom"]
    workspace = arguments == ["--private-workspace"]
    window_mode = {"--private-window": "x11", "--private-window-wayland": "wayland",
                   "--private-menus": "x11", "--private-menus-wayland": "wayland"}.get(arguments[0])
    if wayland:
        from hotkeys_portal import Portal
        keyboard = Portal()
    else:
        assert arguments in (["--private-display"], ["--private-zoom"], ["--private-workspace"]) or (len(arguments) == 1 and window_mode), (
            "expected --wayland, --zoom, --workspace, --window, --window-wayland, --menus, --menus-wayland, or no arguments")
        keyboard = X11()
    try:
        with tempfile.TemporaryDirectory(prefix="hydra-desktop-shortcuts-") as directory:
            root = Path(directory)
            if workspace:
                drive(["node", "apps/desktop-rust/tests/terminal-workspaces.mjs"], REPO, {
                    **os.environ,
                    "HOME": str(root),
                    "GDK_BACKEND": "x11",
                    "HYDRA_DESKTOP_WORKSPACE_POINTER": "x11",
                    "NO_AT_BRIDGE": "1",
                }, "terminal-window", keyboard.click, ["click"] * 4)
            elif zoom or window_mode is not None:
                zoom_and_layout(root, keyboard, window_mode, menus_only=arguments[0].startswith("--private-menus"))
            else:
                if not wayland:
                    keyboard.reserve_conflicting_key()
                hotkeys(root, keyboard, wayland)
        if wayland:
            keyboard.verify()
    finally:
        keyboard.close()
