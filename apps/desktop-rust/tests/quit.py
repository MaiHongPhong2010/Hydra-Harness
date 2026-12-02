"""Quit an isolated desktop through its native File menu and keyboard."""
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile

from hotkeys import REPO, X11, drive, start_compositor, wait_for


def exercise(root, wayland):
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    os.environ.update({"HOME": str(root), "XDG_RUNTIME_DIR": str(runtime),
                       "XDG_CONFIG_HOME": str(root / "config"), "XDG_DATA_HOME": str(root / "data"),
                       "XDG_CACHE_HOME": str(root / "cache"), "WAYLAND_DISPLAY": "hydra-quit" if wayland else ""})
    if wayland:
        compositor = start_compositor()
        ready = (runtime / "hydra-quit").is_socket
        title = "KDE Wayland Compositor"
    else:
        compositor = subprocess.Popen(["kwin_x11", "--no-kactivities"], env={**os.environ, "QT_QPA_PLATFORM": "xcb"})
        ready = lambda: "window id # 0x" in subprocess.check_output(["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"], text=True)
        title = "Hydra Quit Popout"

    keyboard = X11()
    processes = []
    address = None

    def pulse(stage):
        nonlocal address
        name, _, detail = stage.partition(":")
        if name == "resources":
            listener, main, popout = detail.split(",")
            host, port = listener.split(":")
            assert host == "127.0.0.1", listener
            address = (host, int(port))
            sockets = subprocess.check_output(["ss", "-Hltnp", "sport", "=", port], text=True)
            hosts = re.findall(r"\bpid=(\d+),", sockets)
            assert len(hosts) == 1, sockets
            processes.extend([*hosts, main, popout])
            assert len(set(processes)) == 3 and all(Path("/proc", pid).exists() for pid in processes), processes
        elif name == "close-key":
            keyboard.press_in_window(("Control_L", "w"), title)
        elif name == "quit-key":
            keyboard.press_in_window(("Control_L", "q"), title)
        else:
            assert name in ("menu-cancel", "menu-quit"), stage
            keyboard.menu(detail, 3, title)

    try:
        wait_for("private window manager", ready)
        drive(["node", "apps/desktop-rust/tests/general-settings.mjs"], REPO, {
            **os.environ, "HYDRA_DESKTOP_GENERAL_QUIT": "1", "NO_AT_BRIDGE": "1", "GTK_MODULES": "",
            "GTK_IM_MODULE": "gtk-im-context-simple", "GDK_BACKEND": "wayland" if wayland else "x11",
        }, "quit", pulse, ["resources", "menu-cancel", "close-key", "quit-key", "menu-quit"])
        wait_for("last Host and both PTYs to exit", lambda: all(not Path("/proc", pid).exists() for pid in processes))
        try:
            with socket.create_connection(address, timeout=1):
                raise AssertionError("Quit left its Host listener running")
        except ConnectionRefusedError:
            pass
        print("Quit preserved cancelled windows and reaped the Host and both PTYs", flush=True)
    finally:
        keyboard.close()
        if compositor.poll() is None:
            compositor.terminate()
            try:
                compositor.wait(timeout=5)
            except subprocess.TimeoutExpired:
                compositor.kill()
                compositor.wait()


if __name__ == "__main__":
    args = sys.argv[1:]
    if args in ([], ["--wayland"]):
        os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1520x1024x24",
                                      sys.executable, "-B", __file__, "--private-wayland" if args else "--private-x11"])
    assert args in (["--private-x11"], ["--private-wayland"])
    with tempfile.TemporaryDirectory(prefix="hydra-desktop-quit-") as directory:
        exercise(Path(directory), args == ["--private-wayland"])
