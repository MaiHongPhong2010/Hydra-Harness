"""Exercise pending observations through the real browser subagent on Windows."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
import json
import re
from threading import Event
from time import monotonic, sleep

from bench import desktop
from context_smoke import check, control, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


ROWS = b"".join(f"<p>Fixture row {index:03}</p>".encode() for index in range(180))


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/complete-update":
            self.server.requested.set()
            self.send_response(204 if self.server.release.wait(9) else 408)
            self.end_headers()
            return
        fixtures = {
            "/main": b'''<title>Scoped readiness</title><main id="panel">
              <button onclick="updatePage()">Start update</button>
              <button onclick="if (event.isTrusted) document.getElementById('receipt').textContent = 'Applied after update'">Apply result</button>
              <p id="receipt"></p><aside hidden><div role="status" aria-busy="true">Hidden background activity</div></aside>
              ''' + ROWS + b'''<p>Ready row</p><p id="old-row">Pending archived row</p>
              <script>function updatePage() {
                const panel = document.getElementById('panel');
                panel.setAttribute('aria-busy', 'true');
                fetch('/complete-update').then(response => {
                  if (response.ok) { document.getElementById('old-row').remove(); panel.removeAttribute('aria-busy'); }
                });
              }</script></main>''',
            "/user": b"<title>User tab</title><main>User tab unchanged</main>",
        }
        page = fixtures.get(self.path)
        if self.path == "/outer":
            page = f'''<title>Readiness host</title><main><iframe title="Readiness frame" src="{self.server.embedded}"
              onload="document.body.dataset.innerReady='yes'"></iframe></main>'''.encode()
        if page is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(page)

    def log_message(self, _format, *args):
        pass


class ScopedModel(MockModel):
    def decide(self, body):
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        messages = body["messages"]
        if not tools:
            return None, "Scoped readiness fixture"
        standard = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                    if (match := re.search(r"Standard wait (present|gone) (\d+)", message["content"]))]
        if standard:
            start, (condition, tab) = standard[-1]
            results = [message["content"] for message in messages[start + 1:] if message["role"] == "tool"]
            if not results:
                args = {"text": "Ready row"} if condition == "present" else {"text_gone": "Pending archived row"}
                return ("browser_wait_for", {"tab_id": int(tab), "time": 0.8, **args}), None
            expected = ("The requested text condition is met." if condition == "present"
                        else "Action failed: Timed out waiting for the requested text condition.")
            receipt, *_ = results[-1].splitlines()
            check(receipt == expected, f"Standard wait {condition}: {receipt}")
            return None, f"Verified standard wait {condition}."
        turns = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                 if (match := re.search(r"Scoped readiness (main|iframe) (\d+)", message["content"]))]
        check(turns, "Missing scoped readiness prompt")
        start, (kind, tab) = turns[-1]
        results = [message["content"] for message in messages[start + 1:] if message["role"] == "tool"]
        if "browser_task" in tools:
            if not results:
                return ("browser_task", {"tabId": int(tab), "goal": f"Scoped readiness {kind} {tab}. Wait for the update and apply its result."}), None
            outcome = json.loads(results[-1])
            check(outcome["status"] == "completed" and outcome["summary"] == "Applied while ready", f"Scoped child failed: {outcome}")
            return None, f"Verified scoped readiness {kind}."
        check(tools == {"browser_tab", "structured_output"}, f"Unexpected scoped readiness tools: {tools}")

        def browser(operation, **args):
            return ("browser_tab", {"operation": operation, **args}), None

        if not results:
            return browser("observe")
        if kind == "iframe" and len(results) == 1:
            return browser("inspect_frame", ref=control(json.loads(results[0]), "Readiness frame"))
        view = results[1:] if kind == "iframe" else results
        first = json.loads(view[0])
        frame = {"frame": first["frame"]} if kind == "iframe" else {}
        old_ref = control(first, "Apply result")
        if len(view) == 1:
            return browser("click", ref=control(first, "Start update"), **frame)
        if len(view) in (2, 3):
            observation = json.loads(view[-1])
            check(observation["tabId"] == int(tab) and observation.get("frame") == frame.get("frame"), "Pending observation switched document view")
            check(observation["status"] == "pending" and observation["regions"] == [] and "matches" not in observation,
                  f"Busy content reached the model: {observation}")
            if len(view) == 2:
                return browser("find", query="Ready row", **frame)
            self.server.waiting.set()
            return browser("wait_for", text="Ready row", textGone="Pending archived row", seconds=5, **frame)
        ready = json.loads(view[3])
        check(self.server.fixture.release.is_set() and ready["action"]["success"] and ready["status"] == "full",
            f"Conditional wait did not verify the updated rows: {ready}")
        fresh_ref = control(ready, "Apply result")
        check(fresh_ref != old_ref, "A ref from before the busy observation was reissued")
        if len(view) == 4:
            return browser("click", ref=old_ref, **frame)
        check("Browser reference expired" in view[4], f"An expired ref dispatched input: {view[4]}")
        if len(view) == 5:
            return browser("click", ref=fresh_ref, **frame)
        check("Applied after update" in view[-1], "The current ref did not deliver trusted browser input")
        return ("structured_output", {"status": "completed", "summary": "Applied while ready", "evidenceIds": []}), None


def main():
    with serving(Fixture) as main_site, serving(Fixture, "127.0.0.2") as frame_site, serving(ScopedModel) as model:
        main_site.embedded = origin(frame_site) + "/main"
        model.errors, model.pause_action, model.waiting = [], False, Event()
        user = origin(main_site) + "/user"
        with desktop("cef-memory", origin(main_site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            tab = page.request("navigate", url=origin(main_site) + "/main")["tabId"]
            standard = session(api)
            for condition in ("gone", "present"):
                turn(api, standard, f"Standard wait {condition} {tab}", f"Verified standard wait {condition}.", model.errors)
            page.request("takeover", url=origin(main_site) + "/main")
            for path, kind, fixture in (("/main", "main", main_site), ("/outer", "iframe", frame_site)):
                address = origin(main_site) + path
                tab = page.request("navigate", url=address)["tabId"]
                if kind == "iframe":
                    deadline = monotonic() + 5
                    while page.request("evaluate", url=address, source="document.body.dataset.innerReady === 'yes'") is not True:
                        check(monotonic() < deadline, "The cross-origin iframe did not load")
                        sleep(0.05)
                fixture.requested, fixture.release = Event(), Event()
                model.fixture = fixture
                model.waiting.clear()
                parent = session(api)
                run = pool.submit(turn, api, parent, f"Scoped readiness {kind} {tab}", f"Verified scoped readiness {kind}.", model.errors)
                try:
                    check(fixture.requested.wait(8), f"The {kind} action did not begin its update: {model.errors}")
                    user_tab = page.request("navigate", url=user)["tabId"]
                    check(user_tab != tab and page.request("status", url=address)["tabId"] == tab, "Opening a user tab changed the child assignment")
                    check(model.waiting.wait(6), f"The {kind} pending state did not reach the child: {model.errors}")
                    sleep(0.65)
                    check(not model.errors and not run.done(), f"The pending wait completed too soon: {model.errors}")
                finally:
                    fixture.release.set()
                run.result()
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User tab unchanged",
                      "The scoped child changed the user's separate tab")
    print("CEF waits matched full accessible labels beyond the preview and held pending reads in the assigned page and cross-origin iframe")


if __name__ == "__main__":
    main()
