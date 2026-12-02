"""Select and cancel in a real Zenity or KDialog directory chooser."""
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi


def children(node):
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield child


def controls(node):
    yield node
    if node.get_role() not in (Atspi.Role.TREE, Atspi.Role.LIST, Atspi.Role.TABLE):
        for child in children(node):
            yield from controls(child)


def zenity_location(window, press):
    # The dialog can appear on AT-SPI before KWin can deliver a key to it.
    for _ in range(4):
        press()
        for _ in range(6):
            field = next((node for node in controls(window) if node.get_editable_text_iface() is not None), None)
            if field is not None:
                return field
            time.sleep(0.05)
    raise AssertionError("Zenity did not open its location field with Ctrl+L")


def dialog(picker):
    for application in children(Atspi.get_desktop(0)):
        if application.get_name() != picker:
            continue
        for window in children(application):
            if window.get_name() == "Select Workspace Directory" and window.get_child_count() > 0:
                return window
    return None


def interact(stage, workspace, picker, enter_location):
    for _ in range(100):
        window = dialog(picker)
        if window is not None:
            break
        time.sleep(0.05)
    assert window is not None, f"{picker} did not open for {stage}"
    label = "Cancel" if stage == "cancel" else "OK" if picker == "zenity" else "Open"
    if stage == "select":
        if picker == "zenity":
            field = zenity_location(window, enter_location)
        else:
            name = next(node for node in controls(window)
                        if node.get_role() == Atspi.Role.COMBO_BOX and node.get_name() == "Name:")
            field = next(node for node in children(name) if node.get_editable_text_iface() is not None)
        assert field.set_text_contents(str(workspace)), "could not enter the workspace path"
    button = next(node for node in controls(window)
                  if node.get_role() == Atspi.Role.PUSH_BUTTON and node.get_name() == label)
    assert button.do_action(0), f"could not activate {label}"
    for _ in range(100):
        if dialog(picker) is None:
            return
        time.sleep(0.05)
    raise AssertionError(f"{picker} stayed open after {label}")


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if arguments in ([], ["--zenity"], ["--zenity-wayland"]):
        display = "--private-" + (arguments[0][2:] if arguments else "display")
        os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1520x1024x24",
                                      sys.executable, "-B", __file__, display])
    if arguments == ["--wayland"]:
        os.execvp("dbus-run-session", ["dbus-run-session", "--", sys.executable, "-B", __file__, "--private-wayland"])
    assert arguments in (["--private-display"], ["--private-wayland"], ["--private-zenity"], ["--private-zenity-wayland"])
    from hotkeys import X11, run, start_compositor, wait_for

    picker = "zenity" if arguments[0].startswith("--private-zenity") else "kdialog"
    wayland = arguments[0].endswith("-wayland")
    nested = wayland and picker == "zenity"
    assert shutil.which(picker), f"the smoke needs {picker} on PATH"
    assert picker != "kdialog" or not shutil.which("zenity"), "the KDialog smoke needs a PATH without zenity"
    with tempfile.TemporaryDirectory(prefix="hydra-desktop-native-picker-") as directory:
        root = Path(directory)
        workspace = root / "Native picker workspace"
        workspace.mkdir()
        options = {
            "GDK_BACKEND": "wayland" if wayland else "x11",
            "HYDRA_DESKTOP_PICKER_FIXTURE": str(workspace),
            "QT_QPA_PLATFORM": "wayland" if wayland else "xcb",
            "QT_LINUX_ACCESSIBILITY_ALWAYS_ON": "1",
            "SSH_CONNECTION": "",
            "SSH_TTY": "",
        }
        if not wayland or nested:
            runtime = root / "runtime"
            runtime.mkdir(mode=0o700)
            os.environ.update(XDG_RUNTIME_DIR=str(runtime), WAYLAND_DISPLAY="hydra-picker" if nested else "")
        pointer = X11() if picker == "zenity" else None
        compositor = None
        try:
            if nested:
                compositor = start_compositor()
                wait_for("nested KWin display", (runtime / "hydra-picker").is_socket)
            if pointer:
                options["GDK_DEBUG"] = "no-portals"
                options["GTK_IM_MODULE"] = "gtk-im-context-simple"
            title = "KDE Wayland Compositor" if nested else "Select Workspace Directory"
            def enter_location():
                pointer.press_in_window(("Control_L", "l"), title)
            run(root, "picker", lambda stage: interact(stage, workspace, picker, enter_location), ["cancel", "select"], options)
        finally:
            if pointer:
                pointer.close()
            if compositor:
                compositor.terminate()
                compositor.wait(timeout=10)
