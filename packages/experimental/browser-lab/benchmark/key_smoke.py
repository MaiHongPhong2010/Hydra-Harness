"""Verify that scoped keys follow their observed control on Windows CEF."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from threading import Event
import json

from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel, control


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/keys":
            content = f'''<!doctype html><title>Assigned keyboard fixture</title><main>
              <input id="other" aria-label="Other input" autofocus>
              <input id="target" aria-label="Main target">
              <button id="redirect">Redirect focus</button><button id="replace">Replace keyboard target</button>
              <output id="receipt">Keys waiting</output><output id="unexpected">Other input untouched</output>
              <iframe title="Frame keyboard" src="{self.server.frame_url}"></iframe></main>
              <script>
              let count = 0;
              const other = document.getElementById('other');
              document.getElementById('redirect').addEventListener('focus', () => other.focus());
              document.getElementById('replace').onclick = () => {{
                const target = document.getElementById('target');
                target.replaceWith(target.cloneNode());
              }};
              other.addEventListener('keydown', () => document.getElementById('unexpected').textContent = 'Other input received a key');
              document.addEventListener('keydown', event => {{
                if (event.target.id === 'target' && event.isTrusted && event.key === 'Enter') count++;
              }});
              document.addEventListener('keyup', event => {{
                if (event.target.id === 'target' && event.isTrusted && event.key === 'Enter') {{
                  document.getElementById('receipt').textContent = `Main target keys ${{count}}`;
                }}
              }});
              </script>'''
        elif self.path == "/frame":
            content = '''<!doctype html><title>Embedded keyboard fixture</title><main>
              <input id="field" aria-label="Embedded target"><output>Frame waiting</output></main>
              <script>document.getElementById('field').addEventListener('keyup', event => {
                if (event.isTrusted && event.key === 'Enter') document.querySelector('output').textContent = 'Frame target key received';
              });</script>'''
        elif self.path == "/user":
            content = '''<!doctype html><title>Visible user page</title><main><input autofocus><output>User input untouched</output></main>
              <script>document.addEventListener('keydown', () => document.querySelector('output').textContent = 'User input changed');</script>'''
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(content.encode())

    def log_message(self, _format, *args):
        pass


def call(operation, **args):
    return ("browser_tab", {"operation": operation, **args}), None


class KeyModel(MockModel):
    def decide(self, body):
        tools = {item["function"]["name"] for item in body.get("tools", [])}
        results = [item["content"] for item in body["messages"] if item["role"] == "tool"]
        if not tools:
            return None, "Keyboard fixture"
        if "browser_task" in tools:
            if not results:
                return ("browser_task", {"goal": "Send keys to the observed keyboard controls on the assigned tab"}), None
            result = json.loads(results[-1])
            check(result["status"] == "completed", f"Keyboard task failed: {result}")
            return None, result["summary"]
        check(tools == {"browser_tab", "structured_output"}, "The keyboard child received unrelated tools")
        step = len(results)
        try:
            return self.exercise(step, results)
        except (KeyError, IndexError, StopIteration, ValueError) as error:
            raise ValueError(f"Keyboard step {step}: {error}. Result: {results[-1][:470] if results else ''}") from error

    def exercise(self, step, results):
        if step in (0, 2, 4, 7, 11):
            if step == 0:
                self.server.ready.set()
                check(self.server.release.wait(15), "The user did not open a separate tab")
                return call("observe")
            if step == 2:
                check("Main target keys 1" in results[-1], "The first explicit ref did not get both trusted events")
            if step == 4:
                check("keyboard target could not receive focus" in results[-1], "A focus redirect did not cancel the key")
            if step == 7:
                check("reference expired" in results[-1], "A replaced control's old ref could send a key")
            if step == 11:
                check("focused iframe" in results[-1], "An untargeted main press escaped into the focused iframe")
            initial = json.loads(results[0])
            region = next(group["key"] for group in initial["regions"]
                          if any(item["text"].split(" · ")[0] == "Main target" for item in group["text"]))
            return call("observe", region=region)
        if step in (1, 3, 6, 12):
            page = json.loads(results[4] if step == 6 else results[-1])
            label = "Redirect focus" if step == 3 else "Main target"
            return call("press", value="Enter", ref=control(page, label))
        if step == 5:
            return call("click", ref=control(json.loads(results[-1]), "Replace keyboard target"))
        if step == 8:
            return call("inspect_frame", ref=control(json.loads(results[-1]), "Frame keyboard"))
        if step == 9:
            page = json.loads(results[-1])
            return call("press", frame=page["frame"], ref=control(page, "Embedded target"), value="Enter")
        if step == 10:
            check("Frame target key received" in results[-1], "The iframe target did not receive its key")
            return call("press", value="Enter")
        if step == 13:
            check("Main target keys 2" in results[-1], "The explicit main ref did not redirect keyboard focus out of the iframe")
            return call("press", value="Enter")
        check("Main target keys 3" in results[-1], "The focused main-document key no longer worked")
        check(all("Other input received a key" not in result for result in results), "The other control received unintended input")
        return ("structured_output", {"status": "completed", "summary": "Verified tab-local keyboard targets", "evidenceIds": []}), None


def main():
    with serving(Fixture) as site, serving(Fixture, "127.0.0.2") as frame, serving(KeyModel) as model:
        site.frame_url = origin(frame) + "/frame"
        model.ready, model.release = Event(), Event()
        model.errors, model.pause_action = [], False
        with desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            page.goto(origin(site) + "/keys")
            owner, user = session(api), origin(site) + "/user"
            pending = pool.submit(turn, api, owner, "Exercise the keyboard fixture", "Verified tab-local keyboard targets", model.errors)
            try:
                check(model.ready.wait(15), f"The child did not start: {model.errors}")
                assigned = page.request("status")["tabId"]
                check(page.request("navigate", url=user)["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                      "The task lost its assigned tab on user navigation")
            finally:
                model.release.set()
            pending.result()
            check(page.request("evaluate", url=user, source="document.querySelector('output').textContent") == "User input untouched",
                  "Keyboard input reached the visible user tab")
            check(not page.request("status")["running"], "The keyboard child did not release control")
    print("CEF keyboard ref routing, focus redirect, stale ref, and iframe scope passed", flush=True)


if __name__ == "__main__":
    main()
