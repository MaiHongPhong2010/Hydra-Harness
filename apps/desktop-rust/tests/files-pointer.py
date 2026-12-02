"""Send mouse events to the isolated Files smoke window through XTest."""
import os
from pathlib import Path
import subprocess
import sys
import time

from hotkeys import REPO, X11, drive, start_compositor, wait_for, window_origin


def has_file_manager():
    return subprocess.run(["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
                           "--object-path", "/org/freedesktop/DBus", "--method",
                           "org.freedesktop.DBus.NameHasOwner", "org.freedesktop.FileManager1"],
                          capture_output=True, text=True, timeout=5).stdout.strip() == "(true,)"


def selected_file(application, role):
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib
    from native_picker import children

    root = Atspi.get_desktop(0)
    try:
        pending = [app for app in children(root) if app.get_name() == application]
        while pending:
            node = pending.pop()
            if (node.get_role_name() == role and node.get_name() == "system target.txt"
                    and node.get_state_set().contains(Atspi.StateType.SELECTED)):
                return True
            pending.extend(children(node))
    except GLib.Error:
        return False
    return False


def drag(pointer, stage, wayland):
    x, y = window_origin("KDE Wayland Compositor" if wayland else "Hydra Harness")
    _, coordinates = stage.split(":", 1)
    left, top, right, bottom = map(int, coordinates.split(","))

    def move(px, py):
        assert pointer.xtest.XTestFakeMotionEvent(pointer.display, 0, px + x, py + y, 0)
        pointer.xlib.XSync(pointer.display, 0)
        time.sleep(0.04)

    move(left, top)
    assert pointer.xtest.XTestFakeButtonEvent(pointer.display, 1, 1, 0)
    pointer.xlib.XSync(pointer.display, 0)
    try:
        for step in range(1, 17):
            move(left + (right - left) * step // 16, top + (bottom - top) * step // 16)
        time.sleep(0.25)
    finally:
        pointer.xtest.XTestFakeButtonEvent(pointer.display, 1, 0, 0)
        pointer.xlib.XSync(pointer.display, 0)


def action(pointer, stage, wayland):
    if stage == "open":
        wait_for("the default Kate editor with the requested file selected", lambda: selected_file("kate", "page tab"))
    elif stage == "reveal":
        wait_for("the requested file selected in Dolphin", lambda: selected_file("dolphin", "list item"))
    else:
        drag(pointer, stage, wayland)


if __name__ == "__main__":
    wayland = os.environ["HYDRA_DESKTOP_FILES_PHYSICAL"] == "wayland"
    system = os.environ.get("HYDRA_DESKTOP_FILES_REAL_SYSTEM") == "1"
    manager = None
    compositor = None
    keyboard = X11()
    try:
        stages = ["drag"]
        if wayland:
            compositor = start_compositor()
            socket = Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
            wait_for("nested KWin display", socket.is_socket)
        if system:
            assert subprocess.check_output(["xdg-mime", "query", "default", "text/plain"],
                                           text=True).strip() == "org.kde.kate.desktop"
            manager = subprocess.Popen(["dolphin", "--daemon"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            wait_for("Dolphin FileManager1", has_file_manager)
            stages += ["open", "reveal"]
        drive(sys.argv[1:], REPO, os.environ, "files-window",
              lambda stage: action(keyboard, stage, wayland), stages)
    finally:
        for process in (manager, compositor):
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        keyboard.close()
