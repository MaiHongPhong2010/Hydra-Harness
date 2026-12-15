"""Exercise the built desktop against a private freedesktop notification daemon."""
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile

from gi.repository import Gio, GLib


SERVICE = "org.freedesktop.Notifications"
OBJECT = "/org/freedesktop/Notifications"
INTERFACE = Gio.DBusNodeInfo.new_for_xml(f"""
<node><interface name="{SERVICE}">
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{{sv}}" direction="in"/><arg type="i" direction="in"/>
    <arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
  <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
  <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>
""").interfaces[0]


def run():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    deliveries = []
    closes = []
    loop = GLib.MainLoop()

    def method(connection, sender, path, interface, name, arguments, invocation):
        if name == "GetCapabilities":
            invocation.return_value(GLib.Variant("(as)", (["actions", "body", "body-markup", "sound"],)))
        elif name == "Notify":
            app, replace, icon, title, body, actions, hints, timeout = arguments.unpack()
            deliveries.append((app, replace, title, body, actions, hints, timeout))
            notification_id = len(deliveries)
            invocation.return_value(GLib.Variant("(u)", (notification_id,)))
            if body == "Your turn has finished.":
                def activate():
                    connection.emit_signal(sender, OBJECT, SERVICE, "ActionInvoked",
                                           GLib.Variant("(us)", (notification_id, "default")))
                    connection.emit_signal(sender, OBJECT, SERVICE, "NotificationClosed",
                                           GLib.Variant("(uu)", (notification_id, 2)))
                    return GLib.SOURCE_REMOVE
                GLib.timeout_add(400, activate)
        elif name == "CloseNotification":
            closes.append(arguments.unpack()[0])
            invocation.return_value(None)

    registration = bus.register_object(OBJECT, INTERFACE, method, None, None)
    (name_status,) = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                 "org.freedesktop.DBus", "RequestName",
                                 GLib.Variant("(su)", (SERVICE, 4)), None,
                                 Gio.DBusCallFlags.NONE, 5000, None).unpack()
    assert name_status == 1, "the notification fixture did not own the private daemon name"
    repo = Path(__file__).resolve().parents[3]
    provider_entry = repo / "packages/test-support/llm-mock-server/src/bin.ts"
    with (tempfile.TemporaryDirectory(prefix="hydra-desktop-notifications-") as directory,
          subprocess.Popen(["node", "--import", "tsx/esm", str(provider_entry), "--sequence",
                            "success", "--port", "0", "--api-key", "fixture-key",
                            "--success-text", "The notification fixture is complete."],
                           cwd=repo, stdout=subprocess.PIPE, text=True) as provider):
        try:
            run_desktop(repo, Path(directory), provider, loop, deliveries, closes)
        finally:
            provider.terminate()
            bus.unregister_object(registration)


def run_desktop(repo, root, provider, loop, deliveries, closes):
    assert select.select([provider.stdout], [], [], 10)[0], "mock provider was not ready"
    ready = json.loads(provider.stdout.readline())
    assert ready["type"] == "ready", ready
    environment = {
        **os.environ,
        "HOME": str(root),
        "HYDRA_HOME": str(root / "home"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_DATA_HOME": str(root / "data"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "HYDRA_TELEMETRY_DISABLED": "1",
        "DEEPSEEK_API_KEY": "fixture-key",
        "DEEPSEEK_BASE_URL": ready["baseURL"],
    }
    invocation = subprocess.Popen(
        ["node", str(repo / "apps/cli/lib/bin.js"), "desktop", "--smoke-notifications"],
        cwd=root, env=environment, start_new_session=True)

    def done():
        if invocation.poll() is None:
            return GLib.SOURCE_CONTINUE
        loop.quit()
        return GLib.SOURCE_REMOVE

    def timeout():
        loop.quit()
        return GLib.SOURCE_REMOVE

    GLib.timeout_add(100, done)
    GLib.timeout_add_seconds(90, timeout)
    try:
        loop.run()
        assert invocation.returncode == 0, f"desktop notification smoke exited with {invocation.returncode}"
        assert deliveries == [
            ("Hydra Harness", 0, "Hydra fixture", "&lt;project&gt; &amp; result",
             ["default", "Open chat"], {"suppress-sound": True}, -1),
            ("Hydra Harness", 0, "Hydra fixture", "Open this chat?",
             ["default", "Open chat"], {"suppress-sound": False}, -1),
            ("Hydra Harness", 0, "Hydra", "Your turn has finished.",
             ["default", "Open chat"], {"suppress-sound": False}, -1),
        ], deliveries
        assert closes == [1, 2], f"expected only the remaining notices to close: {closes}"
    finally:
        if invocation.poll() is None:
            os.killpg(invocation.pid, signal.SIGTERM)
            invocation.wait(timeout=10)
    print("Notification daemon received the expected payloads and shutdown cleanup.")


if __name__ == "__main__":
    if sys.argv[1:] != ["--private-bus"]:
        os.execvp("dbus-run-session", ["dbus-run-session", "--", sys.executable, __file__, "--private-bus"])
    run()
