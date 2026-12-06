"""Verify ordinary CEF Browser snapshot changes and same-address reloads through Hydra."""

from http.server import BaseHTTPRequestHandler
import re
from threading import Event

from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/reload-trigger":
            self.send_response(204 if self.server.reload_allowed.wait(30) else 408)
            self.end_headers()
            return
        if self.path not in ("/filters", "/user"):
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if self.path == "/user":
            self.wfile.write(b"<title>User tab</title><main>User tab unchanged</main>")
            return
        reloaded = self.server.first_page.is_set()
        trigger_reload = b"" if reloaded else b"""<script>
            fetch('/reload-trigger', {cache:'no-store'}).then(response => { if (response.ok) location.reload(); });
          </script>"""
        self.wfile.write(b"""<title>Order filters</title><main>
          <button type="button" aria-expanded="false" aria-label="Open filters" onclick="toggleFilters(this)">Filters</button>
          <div id="details" hidden><label>Filter term <input id="term"></label></div>
          <script>
          function toggleFilters(button) {
            const opening = details.hidden;
            details.hidden = !opening;
            button.setAttribute('aria-label', opening ? 'Close filters' : 'Open filters');
            button.setAttribute('aria-expanded', String(opening));
            if (opening) term.focus();
          }
          </script>""" + b"\n".join(
            f"<p>Order reference {i} has a shipping address and an estimated delivery window.</p>".encode()
            for i in range(12)
        ) + trigger_reload + b"</main>")
        (self.server.reloaded if reloaded else self.server.first_page).set()

    def log_message(self, _format, *args):
        pass


class SnapshotModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        turns = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                 if (match := re.search(r"Compact fixture (baseline|expand|collapse|reload) (\d+)", message["content"]))]
        check(turns, "Missing compact state request")
        start, (step, tab_id) = turns[-1]
        result = next((message["content"] for message in messages[start + 1:] if message["role"] == "tool"), None)
        args = {"tab_id": int(tab_id)}
        if result is None:
            if step == "baseline":
                return ("browser_state", args), None
            elif step == "reload":
                return ("browser_wait", {**args, "seconds": 1}), None
            prior = next(message["content"] for message in reversed(messages[:start]) if message["role"] == "tool")
            label = "Open filters" if step == "expand" else "Close filters"
            control = re.search(rf"\[(\d+)\] {label}", prior)
            check(control, f"Missing current filter control: {prior}")
            self.server.control_id = int(control[1])
            return ("browser_click", {**args, "index": int(control[1])}), None

        check(f"Snapshot tab: [{tab_id}]" in result, "The snapshot targeted a different tab")
        if step in ("baseline", "reload"):
            check(re.search(r"\[\d+\] Open filters", result), f"Expected a full control listing: {result}")
            check("Snapshot revision:" not in result and "UI changes since" not in result
                  and "Page content unchanged" not in result, f"The full snapshot reused an earlier document: {result}")
        else:
            check("Snapshot revision:" in result, f"The compact action did not return a diff: {result}")
            label = "Close filters" if step == "expand" else "Open filters"
            section = "Expanded" if step == "expand" else "Collapsed"
            control = f"[{self.server.control_id}] {label}"
            check(f"{section}:\n{control}" in result, f"Missing disclosure state: {result}")
            check(f"\nChanged:\n{control}\nRemoved:" in result, f"The ref was not treated as a changed control: {result}")
            visibility = "Shown" if step == "expand" else "Hidden"
            check(re.search(rf"{visibility}:\n\[\d+\] Filter term", result), f"Missing control visibility change: {result}")
            if step == "expand":
                check(re.search(r"Focused:\n\[\d+\] Filter term", result), f"Missing focused control: {result}")
        return None, f"Verified compact {step}."


def main():
    with serving(Fixture) as site, serving(SnapshotModel) as model:
        site.reload_allowed, site.first_page, site.reloaded = Event(), Event(), Event()
        model.errors, model.pause_action = [], False
        address, user = origin(site) + "/filters", origin(site) + "/user"
        with desktop("cef-memory", origin(site), False, origin(model)) as page:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            parent = session(api)
            tab_id = page.request("navigate", url=address)["tabId"]
            try:
                for step in ("baseline", "expand", "collapse"):
                    turn(api, parent, f"Compact fixture {step} {tab_id}", f"Verified compact {step}.", model.errors)
                    if step == "baseline":
                        user_id = page.request("navigate", url=user)["tabId"]
                        check(user_id != tab_id, "The user page replaced the assigned tab")
                site.reload_allowed.set()
                check(site.reloaded.wait(8), "The fixture did not reload the same address")
                turn(api, parent, f"Compact fixture reload {tab_id}", "Verified compact reload.", model.errors)
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User tab unchanged",
                      "The compact action changed the user's separate tab")
            finally:
                site.reload_allowed.set()
    print("CEF compact Browser snapshots reported visibility, disclosure, and focus and reset on a same-address reload")


if __name__ == "__main__":
    main()
