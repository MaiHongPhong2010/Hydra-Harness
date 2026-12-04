"""Verify scoped MIME and approved file drops on a Windows CEF tab."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
import json

from approval_smoke import answer, event, mux
from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel, control


DATA = {"text/plain": "Hydra transfer", "text/x-fixture": "drop-731"}
FILES = {"delivery fixture.txt": b"Hydra approved drop file\n", "dispatch details.txt": b"The second approved file\n"}


class DropFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/replace":
            self.send_response(204 if self.server.replace.wait(15) else 408)
            self.end_headers()
            return
        if self.path == "/user":
            content = "<title>User tab</title><main>User data preserved</main>"
        elif self.path == "/wrapper":
            content = f'<title>Drop wrapper</title><main><iframe title="Drop document" src="{self.server.frame_url}"></iframe></main>'
        elif self.path in ("/drop", "/drop?replace"):
            content = '''<!doctype html><title>Delivery slot</title><main>
              <button id="slot" style="width:200px;height:50px">Delivery drop slot</button><output>Drop waiting</output></main>
              <script>
              const main = document.querySelector('main');
              main.addEventListener('dragover', event => {
                if (event.target.id === 'slot') event.preventDefault();
              });
              main.addEventListener('drop', async event => {
                if (event.target.id !== 'slot') return;
                event.preventDefault();
                const payload = event.dataTransfer;
                const files = [...payload.files];
                const valid = event.isTrusted && payload.getData('text/plain') === 'Hydra transfer' &&
                  payload.getData('text/x-fixture') === 'drop-731';
                const report = document.querySelector('output');
                if (!valid) { report.textContent = 'Unexpected drop'; return; }
                for (const file of files) {
                  const response = await fetch('/received', {method:'POST', body:file, headers:{'x-fixture-name':file.name}});
                  if (!response.ok) { report.textContent = 'File drop rejected'; return; }
                }
                report.textContent = files.length ? `Trusted drop with ${files.length} files` : 'Trusted MIME drop';
              });
              if (location.search === '?replace') fetch('/replace').then(async response => {
                if (!response.ok) return;
                const original = document.querySelector('#slot');
                original.replaceWith(original.cloneNode(true));
                await fetch('/replaced', {method:'POST'});
              });
              </script>'''
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(content.encode())

    def do_POST(self):
        if self.path == "/received":
            self.server.received.append((self.headers["x-fixture-name"], self.rfile.read(int(self.headers["Content-Length"]))))
        elif self.path == "/replaced":
            self.server.replaced.set()
        else:
            self.send_error(404)
            return
        self.send_response(204)
        self.end_headers()

    def log_message(self, _format, *args):
        pass


def report(status, summary):
    return ("structured_output", {"status": status, "summary": summary, "evidenceIds": []}), None


class DropModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if not tools:
            return None, "Drop fixture"
        prompt = next(message["content"] for message in messages if message["role"] == "user")
        results = [message["content"] for message in messages if message["role"] == "tool"]
        if "browser_task" in tools:
            if not results:
                return ("browser_task", {"goal": prompt}), None
            outcome = json.loads(results[-1])
            return None, outcome["summary"] or f"Task {outcome['status']}"
        check(tools == {"browser_tab", "structured_output"}, "The drop received unrelated tools")
        if not results:
            if prompt.startswith("Drop fixture MIME in iframe"):
                self.server.mime_ready.set()
                check(self.server.mime_release.wait(15), "The user did not open another tab")
            return ("browser_tab", {"operation": "observe"}), None
        initial = json.loads(results[0])
        if prompt.startswith("Drop fixture MIME in iframe"):
            return self.mime(results, initial)
        paths = json.loads(prompt.splitlines()[1].removeprefix("Files: "))
        if len(results) == 1:
            return ("browser_tab", {"operation": "drop", "ref": control(initial, "Delivery drop slot"),
                                    "data": DATA, "filePaths": paths}), None
        if "uploads is blocked" in results[-1]:
            return report("blocked", "File drops blocked")
        if "uploads was not approved" in results[-1]:
            return report("blocked", "File drop denied")
        if "gesture target" in results[-1].lower():
            return report("blocked", "Drop target expired")
        receipt = json.loads(results[-1])
        check(receipt["tabId"] == initial["tabId"] and receipt["action"]["success"], f"File drop failed: {receipt}")
        if len(results) == 2:
            return ("browser_tab", {"operation": "wait_for", "text": "Trusted drop with 2 files", "seconds": 4}), None
        check("Trusted drop with 2 files" in results[-1], "The fixture did not receive the authorized drop")
        return report("completed", "Dropped the approved files")

    def mime(self, results, initial):
        if len(results) == 1:
            return ("browser_tab", {"operation": "inspect_frame", "ref": control(initial, "Drop document")}), None
        view = json.loads(results[1])
        args = {"operation": "drop", "frame": view["frame"], "ref": control(view, "Delivery drop slot")}
        if len(results) == 2:
            return ("browser_tab", {**args, "data": {"text/plain": 731}}), None
        if len(results) == 3:
            check("MIME types to text" in results[-1], "The lab accepted a non-string MIME value")
            return ("browser_tab", {**args, "data": DATA}), None
        receipt = json.loads(results[-1])
        check(receipt["tabId"] == initial["tabId"] and receipt["frame"] == view["frame"] and receipt["action"]["success"],
              f"MIME drop came from another document: {receipt}")
        check("Trusted MIME drop" in results[-1], "The cross-origin iframe did not receive trusted MIME data")
        return report("completed", "Dropped MIME in the iframe")


def visible_user(page, url, assigned):
    opened = page.request("navigate", url=url)
    check(opened["tabId"] != assigned and page.request("status")["tabId"] == assigned, "User navigation changed the drop assignment")


def file_cases(api, page, pool, site, model, paths):
    prompt = f"Drop fixture files on the selected delivery slot.\nFiles: {json.dumps([str(path) for path in paths])}"
    user = origin(site) + "/user"
    page.goto(origin(site) + "/drop")
    blocked = session(api)
    turn(api, blocked, prompt, "File drops blocked", model.errors)
    check(not any(entry["type"] == "approval/asked" for entry in api.load_events("session.history", sessionId=blocked)),
          "A blocked file drop requested approval")
    check(not site.received, "A blocked file drop reached the fixture")
    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "ask"}})
    for mode, expected in (("partial", "File drop denied"), ("replace", "Drop target expired"), ("takeover", "Task cancelled"),
                           ("approve", "Dropped the approved files")):
        site.received.clear()
        page.goto(origin(site) + ("/drop?replace" if mode == "replace" else "/drop"))
        owner, bystander = session(api), session(api)
        with mux(api) as stream:
            pending = pool.submit(turn, api, owner, prompt, expected, model.errors)
            for index, path in enumerate(paths):
                approval = event(stream, "approval/requested", owner)
                payload = approval["payload"]
                assigned = page.request("status")["tabId"]
                check(payload["toolName"] == "browser_upload_file" and f"Drop {path}".lower() in payload["reason"].lower()
                      and f"{origin(site)} in tab [{assigned}] at control [" in payload["reason"], "Approval did not identify the file and exact drop destination")
                check(not site.received, "Files reached the page before all approvals")
                if index == 0:
                    visible_user(page, user, assigned)
                    answer(api, approval, bystander, "allowed-once", accepted=False)
                if mode == "takeover":
                    page.request("takeover")
                    resolved = event(stream, "approval/resolved", owner)["payload"]
                    check(resolved["approvalId"] == payload["approvalId"] and resolved["outcome"] == "cancelled", "Takeover retained a file drop approval")
                    answer(api, approval, owner, "allowed-once", accepted=False)
                    break
                if mode == "replace" and index == 1:
                    site.replace.set()
                    check(site.replaced.wait(5), "The fixture did not replace the target during approval")
                answer(api, approval, owner, "rejected" if mode == "partial" and index == 1 else "allowed-once")
            pending.result()
        check(site.received == (list(FILES.items()) if mode == "approve" else []), f"Incorrect bytes received for {mode}")
        check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User data preserved",
              "The drop reached the visible user tab")
        check(not page.request("status")["running"], "The file drop retained the tab assignment")


def main():
    with serving(DropFixture) as site, serving(DropFixture, "127.0.0.2") as frame, serving(DropModel) as model:
        site.frame_url = origin(frame) + "/drop"
        site.received, frame.received = [], []
        site.replace, site.replaced = Event(), Event()
        model.mime_ready, model.mime_release = Event(), Event()
        model.errors, model.pause_action = [], False
        with desktop("cef-full", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "block"}})
            page.goto(origin(site) + "/wrapper")
            owner = session(api)
            pending = pool.submit(turn, api, owner, "Drop fixture MIME in iframe", "Dropped MIME in the iframe", model.errors)
            try:
                check(model.mime_ready.wait(15), f"The child did not open the drop iframe: {model.errors}")
                visible_user(page, origin(site) + "/user", page.request("status")["tabId"])
            finally:
                model.mime_release.set()
            pending.result()
            check(not frame.received, "The MIME drop transferred a local file")
            with TemporaryDirectory(prefix="hydra-cef-drop-") as folder:
                paths = [Path(folder, name).resolve() for name in FILES]
                for path in paths:
                    path.write_bytes(FILES[path.name])
                file_cases(api, page, pool, site, model, paths)
    print("CEF scoped MIME and file drops, per-path approval, stale targets, and takeover passed", flush=True)


if __name__ == "__main__":
    main()
