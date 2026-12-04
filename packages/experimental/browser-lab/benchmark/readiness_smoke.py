"""Exercise CEF readiness through Hydra Browser tools on local changing pages."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from os import environ
import re
from threading import Event
from time import monotonic, sleep
from unittest.mock import patch

from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path in ("/payload", "/change"):
            callback = self.server.initial if self.path == "/payload" else self.server.updated
            requested = self.server.initial_request if self.path == "/payload" else self.server.change_request
            requested.set()
            self.send_response(204 if callback.wait(12) else 408)
            self.end_headers()
            return
        fixture = {
            "/shell": b'''<title>Readiness title alone</title><main id="app"></main>
                <script>fetch('/payload').then(response => {
                  if (response.ok) app.innerHTML = '<button onclick="change()">Calculate availability</button><p id="status">Stock calculation idle</p>';
                });
                function change() {
                  const status = document.getElementById('status');
                  app.setAttribute('aria-busy', 'true');
                  status.textContent = 'Stock calculation in progress';
                  fetch('/change').then(response => { if (response.ok) {
                    status.textContent = 'Availability confirmed';
                    app.removeAttribute('aria-busy');
                  }});
                }</script>''',
            "/empty": b"<title>Never settled shell</title><main></main>",
            "/user": b"<title>Other tab</title><main>User tab evidence only</main>",
        }.get(self.path)
        if fixture is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(fixture)

    def log_message(self, _format, *args):
        pass


class ReadinessModel(MockModel):
    def decide(self, body):
        if not body.get("tools"):
            return None, "CEF readiness fixture"
        messages = body["messages"]
        turns = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                 if (match := re.search(r"Readiness fixture (shell|update|timeout|takeover) (\d+)", message["content"]))]
        check(turns, "Missing readiness fixture prompt")
        start, (step, tab) = turns[-1]
        output = next((message["content"] for message in messages[start + 1:] if message["role"] == "tool"), None)
        if output is None:
            self.server.requested.set()
            args = {"tab_id": int(tab)}
            if step == "update":
                prior = next(message["content"] for message in reversed(messages[:start]) if message["role"] == "tool")
                control = re.search(r"\[(\d+)\] Calculate availability", prior)
                check(control, "The settled shell did not expose its control")
                return ("browser_click", {**args, "index": int(control[1])}), None
            return ("browser_state", args), None

        if step == "takeover":
            check("did not settle" not in output and re.search(r"released|exited|no longer owns", output, re.I),
                  f"Takeover did not interrupt readiness: {output}")
        else:
            check(f"Snapshot tab: [{tab}]" in output, f"Readiness switched to another tab: {output}")
            if step == "timeout":
                check("Page readiness timed out" in output and "did not settle" in output,
                      f"The empty page was reported as settled: {output}")
            else:
                expected = "Stock calculation idle" if step == "shell" else "Availability confirmed"
                check(expected in output and "Page readiness timed out" not in output
                      and "Stock calculation in progress" not in output and "User tab evidence only" not in output,
                      f"The model received an unfinished or unrelated page: {output}")
        return None, f"Verified readiness {step}."


def assigned(page, address, tab):
    deadline = monotonic() + 4
    while monotonic() < deadline:
        if page.request("status", url=address).get("tabId") == tab:
            return
        sleep(0.05)
    raise TimeoutError("The readiness probe did not claim its Browser tab")


def main():
    with serving(Fixture) as site, serving(ReadinessModel) as model:
        site.initial, site.updated = Event(), Event()
        site.initial_request, site.change_request = Event(), Event()
        model.requested, model.errors, model.pause_action = Event(), [], False
        address, user, empty = [origin(site) + path for path in ("/shell", "/user", "/empty")]
        with patch.dict(environ, HYDRA_CEF_LAB_READINESS_TIMEOUT_MS="3500"), \
                desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            owner = session(api)
            tab = page.request("navigate", url=address)["tabId"]
            check(site.initial_request.wait(5), "The fixture did not start loading its content")
            initial = pool.submit(turn, api, owner, f"Readiness fixture shell {tab}", "Verified readiness shell.", model.errors)
            try:
                check(model.requested.wait(5), "The agent did not request the loading shell")
                assigned(page, address, tab)
                user_tab = page.request("navigate", url=user)["tabId"]
                check(user_tab != tab and not initial.done(), "The read did not wait on the assigned shell")
            finally:
                site.initial.set()
            initial.result()

            transition = pool.submit(turn, api, owner, f"Readiness fixture update {tab}", "Verified readiness update.", model.errors)
            try:
                check(site.change_request.wait(5), "The browser did not request the updated stock")
                sleep(0.8)
                check(not transition.done(), "The action treated its busy placeholder as final evidence")
            finally:
                site.updated.set()
            transition.result()
            check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User tab evidence only",
                  "The user's separate tab changed")

            page.request("takeover", url=address)
            tab = page.request("navigate", url=empty)["tabId"]
            turn(api, owner, f"Readiness fixture timeout {tab}", "Verified readiness timeout.", model.errors)
            page.request("takeover", url=empty)
            model.requested.clear()
            cancelled = pool.submit(turn, api, owner, f"Readiness fixture takeover {tab}", "Verified readiness takeover.", model.errors)
            check(model.requested.wait(5), "The agent did not begin the cancellable read")
            assigned(page, empty, tab)
            page.request("takeover", url=empty)
            cancelled.result()
    print("CEF readiness waited for delayed content and semantic updates, reported an unsettled deadline, and cancelled on takeover")


if __name__ == "__main__":
    main()
