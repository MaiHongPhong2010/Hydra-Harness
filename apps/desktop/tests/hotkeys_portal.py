"""A private GlobalShortcuts portal for the Wayland desktop smoke."""
from threading import Thread

from gi.repository import Gio, GLib


DESKTOP = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"
SHORTCUTS = "org.freedesktop.portal.GlobalShortcuts"
REQUEST = "org.freedesktop.portal.Request"
SESSION = "org.freedesktop.portal.Session"
PORTAL = Gio.DBusNodeInfo.new_for_xml(f"""
<node><interface name="{SHORTCUTS}">
  <property name="version" type="u" access="read"/>
  <method name="CreateSession"><arg type="a{{sv}}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="BindShortcuts">
    <arg type="o" direction="in"/><arg type="a(sa{{sv}})" direction="in"/>
    <arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="o" direction="out"/>
  </method>
  <signal name="Activated"><arg type="o"/><arg type="s"/><arg type="t"/><arg type="a{{sv}}"/></signal>
</interface></node>
""").interfaces[0]
SESSION_INFO = Gio.DBusNodeInfo.new_for_xml(f"""
<node><interface name="{SESSION}"><method name="Close"/></interface></node>
""").interfaces[0]


class Portal:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.loop = GLib.MainLoop()
        self.opened = []
        self.closed = []
        self.requested = []
        self.active = None
        self.bus.register_object(PATH, PORTAL, self.method, lambda *args: GLib.Variant("u", 1), None)
        (result,) = self.bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus",
                                      "org.freedesktop.DBus", "RequestName", GLib.Variant("(su)", (DESKTOP, 4)),
                                      None, Gio.DBusCallFlags.NONE, 5000, None).unpack()
        assert result == 1, "the fixture did not own the private portal"
        self.thread = Thread(target=self.loop.run, daemon=True)
        self.thread.start()

    def method(self, connection, sender, path, interface, name, arguments, invocation):
        target = sender.removeprefix(":").replace(".", "_")
        if name == "CreateSession":
            (options,) = arguments.unpack()
            session = f"{PATH}/session/{target}/{options['session_handle_token']}"
            self.opened.append(session)
            connection.register_object(session, SESSION_INFO, self.method, None, None)
            result = {"session_handle": GLib.Variant("s", session)}
            response = 0
        elif name == "BindShortcuts":
            session, shortcuts, _parent, options = arguments.unpack()
            [(key, fields)] = shortcuts
            requested = fields["preferred_trigger"]
            self.requested.append(requested)
            response = 1
            result = {}
            if requested == "CTRL+ALT+j":
                self.active = (sender, session, key)
                result = {"shortcuts": GLib.Variant("a(sa{sv})", [
                    (key, {"description": GLib.Variant("s", fields["description"]),
                           "trigger_description": GLib.Variant("s", "Alt+Shift+F8")}),
                ])}
                response = 0
        elif name == "Close":
            self.closed.append(path)
            invocation.return_value(None)
            return
        else:
            invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", name)
            return
        request = f"{PATH}/request/{target}/{options['handle_token']}"
        invocation.return_value(GLib.Variant("(o)", (request,)))

        def complete():
            connection.emit_signal(sender, request, REQUEST, "Response", GLib.Variant("(ua{sv})", (response, result)))
            return GLib.SOURCE_REMOVE

        GLib.idle_add(complete)

    def pulse(self, stage):
        assert self.active is not None, stage
        sender, session, key = self.active
        for handle, shortcut in [(self.opened[1], key), (session, "wrong-id"), (session, key)]:
            self.bus.emit_signal(sender, PATH, SHORTCUTS, "Activated", GLib.Variant("(osta{sv})",
                                 (handle, shortcut, 1, {})))

    def close(self):
        self.loop.quit()
        self.thread.join(timeout=5)

    def verify(self):
        assert self.requested == ["CTRL+ALT+j", "CTRL+ALT+k", "CTRL+ALT+j", "CTRL+ALT+j"], self.requested
        assert self.closed == list(reversed(self.opened[:2])), self.closed
