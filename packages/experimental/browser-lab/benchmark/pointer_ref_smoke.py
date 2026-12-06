"""Verify reference-based mouse clicks through the Windows CEF browser child."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
import json
import re
from threading import Event
from time import monotonic, sleep

from bench import desktop
from context_smoke import check, control, cursor_position, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


CONTROLS = b'''<title>Pointer targets</title><main>
  <button id="pointer"><span style="display:block;padding:2px 8px">Test mouse buttons</span></button><button id="moving">Move on hover</button>
  <p role="status" id="receipt">Waiting for input</p><p id="bad"></p>
  <script>
  const pointer = document.getElementById('pointer');
  const receipt = document.getElementById('receipt');
  const moving = document.getElementById('moving');
  pointer.addEventListener('mousedown', event => event.preventDefault());
  for (const [type, button, detail, text] of [
    ['contextmenu', 2, null, 'Trusted right click'], ['auxclick', 1, 1, 'Trusted middle click'],
    ['dblclick', 0, 2, 'Trusted double click'],
  ]) pointer.addEventListener(type, event => {
    event.preventDefault();
    if (event.isTrusted && event.button === button && (detail === null || event.detail === detail)) receipt.textContent = text;
  });
  moving.addEventListener('mouseenter', event => {
    if (!event.isTrusted) return;
    const replacement = moving.cloneNode();
    replacement.textContent = 'Target replaced on hover';
    replacement.addEventListener('mousedown', () => document.getElementById('bad').textContent = 'Unexpected press');
    moving.replaceWith(replacement);
  }, {once:true});
  moving.addEventListener('mousedown', () => document.getElementById('bad').textContent = 'Unexpected press');
  </script></main>'''


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/targets":
            body = CONTROLS
        elif self.path == "/outer":
            body = f'''<title>Pointer host</title><main><iframe title="Pointer frame" src="{self.server.embedded}"
              onload="document.body.dataset.ready='yes'"></iframe></main>'''.encode()
        elif self.path == "/user":
            body = b"<title>User tab</title><main>Untouched user tab</main>"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format, *args):
        pass


class Model(MockModel):
    def decide(self, body):
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if not tools:
            return None, "Reference pointer fixture"
        messages = body["messages"]
        start, (kind, tab) = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                              if (match := re.search(r"Test pointer (main|iframe) (\d+)", message["content"]))][-1]
        results = [message["content"] for message in messages[start + 1:] if message["role"] == "tool"]
        if "browser_task" in tools:
            if not results:
                return ("browser_task", {"tabId": int(tab), "goal": f"Test pointer {kind} {tab}"}), None
            result = json.loads(results[-1])
            check(result["status"] == "completed" and result["summary"] == "Verified reference clicks", f"Pointer task failed: {result}")
            return None, f"Verified {kind} pointer"
        check(tools == {"browser_tab", "structured_output"}, f"Unexpected child tools: {tools}")

        def browser(operation, **args):
            return ("browser_tab", {"operation": operation, **args}), None

        if not results:
            return browser("observe")
        if kind == "iframe" and len(results) == 1:
            return browser("inspect_frame", ref=control(json.loads(results[0]), "Pointer frame"))
        view = results if kind == "main" else results[1:]
        initial = json.loads(view[0])
        frame = {} if kind == "main" else {"frame": initial["frame"]}
        original = control(initial, "Test mouse buttons")
        step = len(view)
        if step == 1:
            self.server.ready.set()
            check(self.server.release.wait(12), "The user fixture did not open its own tab")
            return browser("click", ref=original, button="right", **frame)
        if step == 2:
            self.server.refs = {"pointer": original, "moving": control(initial, "Move on hover")}
        receipt = {2: "Trusted right click", 4: "Trusted middle click", 5: "Trusted double click"}.get(step)
        if receipt is not None:
            observation = json.loads(view[-1])
            check(receipt in view[-1], f"Wrong click receipt: {view[-1][:800]}")
            check("Test mouse buttons" not in view[-1] and "Move on hover" not in view[-1], "The status delta repeated the unchanged control region")
            updates = observation.get("refUpdates", {})
            check(all(ref in updates and updates[ref] != ref for ref in self.server.refs.values()),
                  "The changed status did not renew previously issued refs")
            self.server.refs = {name: updates[ref] for name, ref in self.server.refs.items()}
        if step == 2:
            return browser("click", ref=original, **frame)
        if step == 3:
            check("Browser reference expired" in view[-1], "An earlier revision still accepted a click")
            return browser("click", ref=self.server.refs["pointer"], button="middle", **frame)
        if step == 4:
            return browser("click", ref=self.server.refs["pointer"], clickCount=2, **frame)
        if step == 5:
            return browser("click", ref=self.server.refs["moving"], **frame)
        if step == 6:
            check("Browser control is stale" in view[-1] or "expired" in view[-1].lower(), f"The replaced control still accepted a click: {view[-1][:800]}")
            return browser("observe", **frame)
        check("Target replaced on hover" in view[-1] and "Unexpected press" not in view[-1], "The action pressed the replaced control")
        return ("structured_output", {"status": "completed", "summary": "Verified reference clicks", "evidenceIds": []}), None


def main():
    with serving(Fixture) as site, serving(Fixture, "127.0.0.2") as frame, serving(Model) as model:
        site.embedded = origin(frame) + "/targets"
        model.errors, model.pause_action = [], False
        user = origin(site) + "/user"
        with desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            for kind, path in (("main", "/targets"), ("iframe", "/outer")):
                address = origin(site) + path
                tab = page.request("navigate", url=address)["tabId"]
                if kind == "iframe":
                    deadline = monotonic() + 5
                    while not page.request("evaluate", url=address, source="document.body.dataset.ready === 'yes'"):
                        check(monotonic() < deadline, "The cross-origin iframe did not load")
                        sleep(0.05)
                model.ready, model.release = Event(), Event()
                parent = session(api)
                pending = pool.submit(turn, api, parent, f"Test pointer {kind} {tab}", f"Verified {kind} pointer", model.errors)
                try:
                    check(model.ready.wait(10), f"The child did not observe its targets: {model.errors}")
                    user_tab = page.request("navigate", url=user)["tabId"]
                    check(user_tab != tab and page.request("status", url=address)["tabId"] == tab, "The visible tab changed the pointer assignment")
                    pointer = cursor_position()
                finally:
                    model.release.set()
                pending.result()
                check(cursor_position() == pointer, "Reference clicks moved the Windows pointer")
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                      "Reference clicks changed the visible user tab")
    print("CEF reference clicks reused the unchanged control region through status deltas and expired old refs in both document views")


if __name__ == "__main__":
    main()
