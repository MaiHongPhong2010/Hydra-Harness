"""Verify CEF file selection in pinned iframes on Windows."""

from concurrent.futures import ThreadPoolExecutor
from html import escape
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


CONTENTS = b"Hydra CEF iframe upload fixture\n"
INPUT_HTML = '''<!doctype html><title>Frame file field</title><main>
  <input type="file" aria-label="Embedded document" id="upload"><button>Not a file input</button><output>Frame upload waiting</output></main>
  <script>
  document.querySelector('main').addEventListener('change', async event => {
    const receipt = await fetch('/received', {method:'POST', body:event.target.files[0]});
    document.querySelector('output').textContent = receipt.ok ? 'Frame file received' : 'Frame file rejected';
  });
  if (location.search === '?replace-input') fetch('/replace').then(async response => {
    if (!response.ok) return;
    const field = document.querySelector('#upload');
    field.replaceWith(field.cloneNode());
    await fetch('/replaced', {method:'POST'});
  });
  </script>'''


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/replace":
            self.send_response(204 if self.server.replace.wait(18) else 408)
            self.end_headers()
            return
        if self.path in ("/field", "/field?replace-input"):
            content = INPUT_HTML
        elif self.path == "/user":
            content = "<title>User's own page</title><main>User upload tab retained</main>"
        elif self.path == "/inherited":
            content = f'<title>Same-origin inline upload</title><main><iframe title="Upload document" srcdoc="{escape(INPUT_HTML, quote=True)}"></iframe></main>'
        elif self.path in ("/outer", "/outer?replace-input", "/outer?replace-frame"):
            suffix = "?replace-input" if self.path.endswith("replace-input") else ""
            content = f'''<!doctype html><title>Upload wrapper</title><main>
              <iframe title="Upload document" src="{self.server.frame_url}{suffix}"></iframe></main>
              <script>
              if (location.search === '?replace-frame') fetch('/replace').then(response => {{
                if (!response.ok) return;
                const before = document.querySelector('iframe');
                const replacement = before.cloneNode();
                replacement.addEventListener('load', () => fetch('/replaced', {{method:'POST'}}), {{once:true}});
                before.replaceWith(replacement);
              }});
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
            self.server.received.append(self.rfile.read(int(self.headers["Content-Length"])))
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


class UploadModel(MockModel):
    def decide(self, body):
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if not tools:
            return None, "Embedded file fixture"
        messages = body["messages"]
        prompt = next(message["content"] for message in messages if message["role"] == "user")
        results = [message["content"] for message in messages if message["role"] == "tool"]
        if "browser_task" in tools:
            if not results:
                return ("browser_task", {"goal": prompt}), None
            outcome = json.loads(results[-1])
            return None, outcome["summary"] or f"Task {outcome['status']}"
        check(tools == {"browser_tab", "structured_output"}, "The upload child received unrelated tools")
        try:
            return self.upload(prompt, results)
        except (ValueError, KeyError, IndexError, StopIteration) as error:
            raise ValueError(f"Iframe upload step {len(results)}: {error}. Result: {results[-1][:520] if results else ''}") from error

    def upload(self, prompt, results):
        step = len(results)
        if step == 0:
            return ("browser_tab", {"operation": "observe"}), None
        page = json.loads(results[0])
        if step == 1:
            return ("browser_tab", {"operation": "inspect_frame", "ref": control(page, "Upload document")}), None
        view = json.loads(results[1])
        path = prompt.splitlines()[1].removeprefix("Requested file: ")
        args = {"operation": "upload", "frame": view["frame"], "filePath": path}
        if step == 2:
            return ("browser_tab", {**args, "ref": control(view, "Not a file input")}), None
        last = results[-1]
        if "uploads is blocked" in last:
            return report("blocked", "Iframe uploads blocked")
        if step == 3:
            check("not an available file input" in last, "An ordinary iframe button passed upload preflight")
            return ("browser_tab", {**args, "ref": control(view, "Embedded document")}), None
        if "uploads was not approved" in last:
            return report("blocked", "Iframe upload denied")
        if "approved file input or document changed" in last or "file input approval expired" in last:
            return report("blocked", "Iframe upload target expired")
        receipt = json.loads(last)
        check(receipt["tabId"] == page["tabId"] and receipt["frame"] == view["frame"] and receipt["action"]["success"],
              f"Upload receipt was not from the assigned frame: {receipt}")
        if step == 4:
            return ("browser_tab", {"operation": "wait_for", "frame": view["frame"], "text": "Frame file received", "seconds": 5}), None
        check("Frame file received" in last, "The iframe did not confirm the file contents")
        return report("completed", "Uploaded to the observed iframe")


def exercise(api, page, pool, source, frame, model, file):
    prompt = f"Upload the requested file in the observed iframe input.\nRequested file: {file}"
    user = origin(source) + "/user"
    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "block"}})
    blocked = session(api)
    page.goto(origin(source) + "/outer")
    turn(api, blocked, prompt, "Iframe uploads blocked", model.errors)
    check(not any(entry["type"] == "approval/asked" for entry in api.load_events("session.history", sessionId=blocked)),
          "A blocked iframe upload requested approval")
    check(not source.received and not frame.received, "A blocked iframe upload delivered a file")
    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "ask"}})
    for mode, expected in (("deny", "Iframe upload denied"), ("replace-input", "Iframe upload target expired"),
                           ("replace-frame", "Iframe upload target expired"), ("takeover", "Task cancelled"),
                           ("approve", "Uploaded to the observed iframe"), ("inherited", "Uploaded to the observed iframe")):
        owner, bystander = session(api), session(api)
        source.received.clear()
        frame.received.clear()
        target_path = ("/inherited" if mode == "inherited" else "/outer?" + mode if mode.startswith("replace-") else "/outer")
        page.goto(origin(source) + target_path)
        with mux(api) as stream:
            pending = pool.submit(turn, api, owner, prompt, expected, model.errors)
            approval = event(stream, "approval/requested", owner)
            payload = approval["payload"]
            assigned = page.request("status")["tabId"]
            approved_origin = origin(source if mode == "inherited" else frame)
            check(payload["toolName"] == "browser_upload_file" and str(file).lower() in payload["reason"].lower()
                  and f"to {approved_origin} in tab [{assigned}] iframe [" in payload["reason"],
                  f"Approval did not identify the observed iframe and its actual origin: {payload['reason']}")
            check(not source.received and not frame.received, "A file reached a page before approval")
            check(page.request("navigate", url=user)["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                  "The user navigation changed the upload assignment")
            answer(api, approval, bystander, "allowed-once", accepted=False)
            if mode.startswith("replace-"):
                changing = source if mode == "replace-frame" else frame
                changing.replace.set()
                check(changing.replaced.wait(6), f"The fixture did not complete {mode}")
            if mode == "takeover":
                page.request("takeover")
                resolved = event(stream, "approval/resolved", owner)["payload"]
                check(resolved["approvalId"] == payload["approvalId"] and resolved["outcome"] == "cancelled", "The iframe approval survived takeover")
                answer(api, approval, owner, "allowed-once", accepted=False)
            else:
                answer(api, approval, owner, "rejected" if mode == "deny" else "allowed-once")
            pending.result()
        check(frame.received == ([CONTENTS] if mode == "approve" else []), f"Unexpected file delivery to the remote origin for {mode}")
        check(source.received == ([CONTENTS] if mode == "inherited" else []), f"Unexpected file delivery to the wrapper origin for {mode}")
        check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User upload tab retained",
              "The iframe upload affected the visible user tab")
        check(not page.request("status")["running"], "The iframe upload retained the tab assignment")


def main():
    with serving(Fixture) as source, serving(Fixture, "127.0.0.2") as frame, serving(UploadModel) as model:
        source.frame_url = origin(frame) + "/field"
        for server in (source, frame):
            server.received, server.replace, server.replaced = [], Event(), Event()
        model.errors, model.pause_action = [], False
        with TemporaryDirectory(prefix="hydra-iframe-upload-") as folder:
            file = Path(folder, "iframe delivery.txt").resolve()
            file.write_bytes(CONTENTS)
            with desktop("cef-full", origin(source), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
                exercise(Hydra(page.request("host")), page, pool, source, frame, model, file)
    print("CEF scoped iframe upload, actual and inherited origins, replacement, and takeover passed", flush=True)


if __name__ == "__main__":
    main()
