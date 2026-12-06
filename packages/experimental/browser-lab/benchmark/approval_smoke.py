"""Test browser subagent approvals through the Desktop Host with a scripted local provider."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from ctypes import POINTER, WinDLL, byref, cast, create_string_buffer, sizeof, c_ubyte
from ctypes.wintypes import BOOL, DWORD, HANDLE, LPVOID
from http.server import BaseHTTPRequestHandler
from io import BytesIO
from pathlib import Path
from subprocess import CREATE_NO_WINDOW, PIPE, Popen, run
from tempfile import TemporaryDirectory
from threading import Event
from unittest.mock import patch
from urllib.parse import quote_from_bytes
from urllib.request import Request, urlopen
from base64 import b64decode
import json
import os
import time

from PIL import Image

from bench import ROOT, desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel, control

UPLOAD_BODY = b"Hydra CEF scoped upload fixture\n"
DOWNLOAD_BODY = b"Hydra CEF scoped download fixture\n"


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/attachment":
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", 'attachment; filename="fixture-report.txt"')
            self.send_header("Content-Length", str(len(DOWNLOAD_BODY)))
            self.end_headers()
            self.wfile.write(DOWNLOAD_BODY)
            return
        if self.path == "/source":
            html = f'<title>Source</title><main><a href="{self.server.destination}">Follow fixture link</a></main>'
        elif self.path == "/parallel":
            html = "<title>Parallel user tab</title><main>User page retained</main>"
        elif self.path == "/screenshot":
            html = '''<!doctype html><title>Screenshot fixture</title>
                <style>html { background: #1b77aa; } main { margin: 96px; }</style><main>Assigned screenshot page</main>'''
        elif self.path == "/download":
            generated = quote_from_bytes(DOWNLOAD_BODY)
            html = f'''<title>Download fixture</title><main><a href="/attachment">Save fixture report</a>
                <a href="data:text/plain,{generated}" download="fixture-report.txt">Save generated report</a></main>'''
        elif self.path in ("/upload", "/upload?replace"):
            html = '''<title>Upload fixture</title><main>
                <label>Delivery document<input type="file" aria-label="Delivery document"></label>
                <button type="button">Not a file input</button><output>Upload waiting</output></main>
                <script>
                document.querySelector('main').addEventListener('change', async event => {
                  const response = await fetch('/upload-received', {method:'POST', body:event.target.files[0]});
                  document.querySelector('output').textContent = response.ok ? 'Fixture file received' : 'Fixture file rejected';
                });
                if (location.search === '?replace') {
                  fetch('/upload-replace').then(async response => {
                    if (!response.ok) return;
                    const input = document.querySelector('input');
                    input.replaceWith(input.cloneNode());
                    await fetch('/upload-replaced', {method:'POST'});
                  });
                }
                </script>'''
        elif self.path == "/upload-replace":
            self.send_response(204 if self.server.replace_upload.wait(15) else 408)
            self.end_headers()
            return
        elif self.path == "/embed":
            html = f'<title>Source</title><main><iframe title="Approval frame" src="{self.server.destination}"></iframe></main>'
        elif self.path == "/capture":
            html = '''<title>Camera approval</title><main><button>Request camera fixture</button><output></output></main>
                <script>document.querySelector('button').onclick = () => {
                  const report = text => document.querySelector('output').textContent = text;
                  navigator.mediaDevices.getUserMedia({audio:true,video:true}).then(stream => {
                    window.fixtureMedia = stream;
                    report('Camera fixture ' + stream.getTracks().map(track => track.kind).sort().join(' '));
                  }, error => report('Camera fixture ' + error.name));
                };</script>'''
        elif self.path == "/site-permissions":
            html = '''<title>Site permission fixture</title><main>
                <button id="location">Request fixture location</button>
                <button id="notification">Request fixture notifications</button><output></output>
                </main><script>
                const report = text => document.querySelector('output').textContent = text;
                document.querySelector('#location').onclick = () => navigator.geolocation.getCurrentPosition(position => {
                  report(position.coords.latitude === 12.5 && position.coords.longitude === 42.25
                    ? 'Fixture location received' : 'Incorrect fixture location');
                }, error => report('Fixture location error ' + error.code));
                document.querySelector('#notification').onclick = async () => {
                  report('Fixture notifications ' + await Notification.requestPermission());
                };
                </script>'''
        elif self.path == "/destination":
            self.server.visits += 1
            html = '''<title>Destination</title><main><h1>Approved destination</h1><p id="verify"></p></main>
                <script>addEventListener('hashchange', () => {
                  if (location.hash === '#verify') document.querySelector('p').textContent = 'Fixture section reached';
                });</script>'''
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(html.encode())

    def do_POST(self):
        if self.path == "/upload-replaced":
            self.server.upload_replaced.set()
        elif self.path == "/upload-received":
            length = int(self.headers["Content-Length"])
            self.server.uploads.append(self.rfile.read(length))
        else:
            self.send_error(404)
            return
        self.send_response(204)
        self.end_headers()

    def log_message(self, _format, *args):
        pass


class ApprovalModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        results = [message["content"] for message in messages if message["role"] == "tool"]
        frame = any("fixture iframe" in message["content"] for message in messages if message["role"] == "user")
        direct_url = next((message["content"].splitlines()[0].split()[-1] for message in messages
                           if message["role"] == "user" and "fixture URL " in message["content"]), None)
        upload_file = next((line.removeprefix("Fixture file: ") for message in messages if message["role"] == "user"
                            for line in message["content"].splitlines() if line.startswith("Fixture file: ")), None)
        download_mode = next((line.removeprefix("Fixture download mode: ") for message in messages if message["role"] == "user"
                              for line in message["content"].splitlines() if line.startswith("Fixture download mode: ")), None)
        screenshot = any("screenshot fixture" in message["content"] for message in messages if message["role"] == "user")
        if screenshot:
            check(all(isinstance(message["content"], str) for message in messages if message["role"] in ("user", "tool")),
                  "Screenshot pixels reached a model request")
        media = any("camera fixture" in message["content"] for message in messages if message["role"] == "user")
        site = next((kind for kind in ("location", "notifications") if any(
            f"fixture {kind}" in message["content"] for message in messages if message["role"] == "user"
        )), None)
        if not tools:
            return None, "Browser approval fixture"
        if "browser_task" in tools:
            if results:
                result = json.loads(results[-1])
                if screenshot and result["status"] == "completed":
                    receipt, = result["screenshots"]
                    check(receipt["mode"] == "clip" and "image" not in receipt and "attachmentId" not in receipt,
                          "The parent received screenshot data instead of a bounded receipt")
                return None, result["summary"] or f"Task {result['status']}"
            goal = "Inspect the fixture iframe and report the approved destination" if frame else "Follow the fixture link and report the approved destination"
            if direct_url:
                goal = f"Open the fixture URL {direct_url}"
            if upload_file:
                goal = f"Select the requested file in the upload fixture.\nFixture file: {upload_file}"
            if download_mode:
                goal = f"Verify receipt isolation or save the requested report.\nFixture download mode: {download_mode}"
            if screenshot:
                goal = "Capture a crop of the screenshot fixture and report the screenshot evidence"
            if media:
                goal = "Open the camera fixture and report the media permission result"
            if site:
                goal = f"Request fixture {site} and verify the result"
            return ("browser_task", {"goal": goal}), None
        check(tools == {"browser_tab", "structured_output"}, "Unexpected browser child tools")
        if not results:
            return ("browser_tab", {"operation": "observe"}), None
        if direct_url:
            return self.direct_navigation(results, direct_url)
        if upload_file:
            return self.upload(results, upload_file)
        if download_mode:
            return self.download(results, download_mode)
        if screenshot:
            if len(results) == 1:
                return ("browser_tab", {"operation": "screenshot", "includeImage": True}), None
            if len(results) == 2:
                check("does not accept images" in results[-1], "A text-only browser child was offered screenshot pixels")
                return ("browser_tab", {"operation": "screenshot", "clip": {"x": 4, "y": 4, "width": 24, "height": 24}}), None
            if "browsing was not approved" in results[-1]:
                return ("structured_output", {"status": "blocked", "summary": "Screenshot denied", "evidenceIds": []}), None
            try:
                receipt = json.loads(results[-1])
            except json.JSONDecodeError as error:
                raise ValueError(f"Screenshot failed: {results[-1][:600]}") from error
            initial = json.loads(results[0])
            check(receipt["tabId"] == initial["tabId"] and receipt["url"] == initial["url"] and receipt["mode"] == "clip"
                  and receipt["width"] > 0 and receipt["height"] > 0 and len(results[-1]) <= 1_024
                  and "data" not in receipt and "attachmentId" not in receipt,
                  "The child did not receive bounded screenshot provenance")
            return ("structured_output", {"status": "completed", "summary": "Captured the assigned tab", "evidenceIds": [],
                                         "screenshotIds": [receipt["id"]]}), None
        if site:
            if len(results) == 1:
                ref = control(json.loads(results[0]), f"Request fixture {site}")
                return ("browser_tab", {"operation": "click", "ref": ref}), None
            check(self.server.media_release.wait(18), "Site permission request did not resolve")
            if "Fixture location received" in results[-1]:
                return ("structured_output", {"status": "completed", "summary": "Read fixture location", "evidenceIds": []}), None
            check(len(results) < 15, "Approved site location did not arrive")
            return ("browser_tab", {"operation": "observe"}), None
        if media:
            if len(results) == 1:
                return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[0]), "Request camera fixture")}), None
            check(self.server.media_release.wait(18), "Camera request did not resolve")
            if "Camera fixture audio video" in results[-1]:
                return ("structured_output", {"status": "completed", "summary": "Read camera media", "evidenceIds": []}), None
            check(len(results) < 15, "Approved camera did not report two tracks")
            return ("browser_tab", {"operation": "observe"}), None
        if frame:
            if len(results) == 1:
                check("Approved destination" not in results[0], "The unapproved iframe leaked its content")
                return ("browser_tab", {"operation": "inspect_frame", "ref": control(json.loads(results[0]), "Approval frame")}), None
            if "blocked by Browser permissions" in results[-1]:
                return ("structured_output", {"status": "blocked", "summary": "Iframe not inspected", "evidenceIds": []}), None
            inspected = json.loads(results[-1])
            check(inspected["frame"] > 0 and "Approved destination" in results[-1], "The approved iframe was not read")
            return ("structured_output", {"status": "completed", "summary": "Read iframe destination", "evidenceIds": []}), None
        observation = json.loads(results[-1])
        if len(results) == 1:
            return ("browser_tab", {"operation": "click", "ref": control(observation, "Follow fixture link")}), None
        settled = observation.get("status") in ("full", "changed", "unchanged")
        if observation.get("title") == "Destination" and settled:
            return ("structured_output", {"status": "completed", "summary": "Read destination", "evidenceIds": []}), None
        if len(results) >= 5 and settled:
            return ("structured_output", {"status": "blocked", "summary": "Destination not visited", "evidenceIds": []}), None
        return ("browser_tab", {"operation": "observe"}), None

    def direct_navigation(self, results, url):
        if len(results) == 1:
            return ("browser_tab", {"operation": "navigate", "url": "file:///hydra-fixture"}), None
        if len(results) == 2:
            check("Expected an HTTP(S) page" in results[-1], "Navigation accepted a file URL")
            return ("browser_tab", {"operation": "navigate", "url": url}), None
        if len(results) == 3:
            if "Navigation was blocked by Browser permissions" in results[-1]:
                return ("browser_tab", {"operation": "observe"}), None
            receipt = json.loads(results[-1])
            check(receipt["tabId"] == json.loads(results[0])["tabId"] and receipt["action"]["success"]
                  and receipt["url"] == url, "Direct navigation did not confirm the assigned tab and destination")
            return ("browser_tab", {"operation": "navigate", "url": url + "#verify"}), None
        if "Navigation was blocked by Browser permissions" in results[2]:
            observation = json.loads(results[-1])
            check(observation["tabId"] == json.loads(results[0])["tabId"] and observation["title"] == "Source",
                  "Rejecting the URL changed the assigned tab")
            return ("structured_output", {"status": "blocked", "summary": "URL not opened", "evidenceIds": []}), None
        receipt = json.loads(results[-1])
        check(receipt["tabId"] == json.loads(results[0])["tabId"], "Fragment navigation changed the assigned tab")
        if len(results) == 4:
            check(receipt["action"]["success"], "Fragment navigation did not succeed")
            return ("browser_tab", {"operation": "wait_for", "text": "Fixture section reached", "seconds": 3}), None
        check(receipt["action"]["success"], "The assigned tab did not reach the requested section")
        return ("structured_output", {"status": "completed", "summary": "Opened the assigned URL", "evidenceIds": []}), None

    def upload(self, results, path):
        initial = json.loads(results[0])
        if len(results) == 1:
            return ("browser_tab", {"operation": "upload", "filePath": path, "ref": control(initial, "Not a file input")}), None
        if "uploads is blocked by Browser permissions" in results[-1]:
            return ("structured_output", {"status": "blocked", "summary": "Uploads blocked", "evidenceIds": []}), None
        if len(results) == 2:
            check("not an available file input" in results[-1], f"Unexpected non-file result {results[-1]}")
            return ("browser_tab", {"operation": "upload", "filePath": path, "ref": control(initial, "Delivery document")}), None
        if "uploads was not approved" in results[-1]:
            return ("structured_output", {"status": "blocked", "summary": "Upload denied", "evidenceIds": []}), None
        if "approved file input or document changed" in results[-1] or "approved file input was replaced" in results[-1]:
            return ("structured_output", {"status": "blocked", "summary": "Upload target expired", "evidenceIds": []}), None
        receipt = json.loads(results[-1])
        check(receipt["tabId"] == initial["tabId"] and receipt["action"]["success"], "The assigned tab did not confirm the upload")
        if len(results) == 3:
            return ("browser_tab", {"operation": "wait_for", "text": "Fixture file received", "seconds": 4}), None
        return ("structured_output", {"status": "completed", "summary": "Uploaded the requested file", "evidenceIds": []}), None

    def download(self, results, mode):
        initial = json.loads(results[0])
        if len(results) == 1:
            return ("browser_tab", {"operation": "downloads"}), None
        try:
            reply = json.loads(results[-1])
        except json.JSONDecodeError as error:
            raise ValueError(f"Download {mode} step {len(results)}: {results[-1][:500]}") from error
        check(reply["tabId"] == initial["tabId"], "Received a download receipt for another tab")
        if mode == "allow" and len(results) == 5:
            return ("browser_tab", {"operation": "download", "ref": control(reply, "Save fixture report")}), None
        if len(results) == 2:
            check(reply["downloads"] == [], "A previous assignment's download receipt leaked into the task")
            if mode == "inspect":
                return ("structured_output", {"status": "completed", "summary": "No prior download receipts", "evidenceIds": []}), None
            label = "Save generated report" if mode == "generated" else "Save fixture report"
            args = {"operation": "download", "ref": control(initial, label)}
            if mode == "approve":
                args["seconds"] = 0.5
            return ("browser_tab", args), None
        receipt, = reply["downloads"]
        check(receipt["filename"] == "fixture-report.txt" and receipt["origin"] == initial["url"].removesuffix("/download"),
              "The download receipt had the wrong filename or origin")
        if len(results) == 3 and mode == "approve":
            check(reply.get("timedOut") and receipt["state"] == "progressing" and "path" not in receipt,
                  "Waiting on approval did not return a pending receipt without a path")
            self.server.download_waiting.set()
            return ("browser_tab", {"operation": "downloads", "downloadId": receipt["id"], "seconds": 10}), None
        check(not reply.get("timedOut"), f"The download did not settle: {reply}")
        if len(results) == 3:
            return ("browser_tab", {"operation": "downloads", "downloadId": receipt["id"]}), None
        first = json.loads(results[2])["downloads"][0]
        if mode == "approve":
            check(receipt["id"] == first["id"], "Waiting on approval returned another download")
        elif len(results) == 4:
            check(reply == json.loads(results[-2]), "Reading a receipt by ID did not return the same result")
        else:
            check(receipt["id"] != first["id"] and receipt["path"] != first["path"], "A later download reused the earlier receipt or file")
        if mode in ("block", "deny"):
            check(receipt["state"] == "cancelled" and "path" not in receipt, f"An unapproved download had a path: {receipt}")
            return ("structured_output", {"status": "blocked", "summary": "Download cancelled", "evidenceIds": []}), None
        check(receipt["state"] == "completed" and Path(receipt["path"]).read_bytes() == DOWNLOAD_BODY,
              "The download receipt did not point to the completed file with the expected bytes")
        if mode == "allow" and len(results) == 4:
            ref = control(initial, "Save fixture report")
            key = next(region["key"] for region in initial["regions"] if any(item.get("ref") == ref for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": key}), None
        return ("structured_output", {"status": "completed", "summary": "Saved the requested report", "evidenceIds": []}), None


def event(stream, kind, session_id):
    for line in stream:
        frame = json.loads(line)
        payload = frame["payload"]
        if payload["type"] == kind:
            check(payload["sessionId"] == session_id, "Approval reached the wrong Hydra session")
            return frame
    raise RuntimeError(f"Approval stream closed before {kind}")


def answer(api, frame, session_id, outcome, accepted=True):
    respond(api, frame, {"sessionId": session_id, "approvalId": frame["payload"]["approvalId"], "outcome": outcome}, accepted)


def respond(api, frame, value, accepted):
    body = {"type": "client-response", "rpcId": frame["rpcId"], "result": {"ok": True, "value": value}}
    request = Request(f"{api.origin}/api/respond", method="POST", headers={"Content-Type": "application/json", "Origin": api.origin},
                      data=json.dumps(body).encode())
    with urlopen(request, timeout=8) as response:
        check(json.load(response)["accepted"] == accepted, "Unexpected approval reply receipt")


@contextmanager
def mux(api):
    relay = """
      const WebSocket = require('./packages/client/connection/node_modules/ws')
      const origin = process.argv[1]
      const socket = new WebSocket(origin.replace('http:', 'ws:') + '/api/events.mux', { origin })
      socket.once('open', () => process.stdout.write('ready\\n'))
      socket.on('message', frame => process.stdout.write(`${frame}\\n`))
      setTimeout(() => socket.terminate(), 25_000).unref()
    """
    with Popen(["node", "-e", relay, api.origin], cwd=ROOT, stdout=PIPE, text=True) as process:
        try:
            check(process.stdout.readline().strip() == "ready", "Desktop approval stream did not open")
            yield process.stdout
        finally:
            process.terminate()


def worker_children(pid, *, role=None):
    check(type(pid) is int and pid > 0, "Expected an owned CEF worker PID")
    command = f'Get-CimInstance Win32_Process -Filter "Name = \'hydra_cef_worker.exe\' AND ParentProcessId = {pid}"'
    if role is not None:
        pattern = {
            "renderer": r"(?:^|\s)--type=renderer(?:\s|$)",
            "Network Service": r"(?:^|\s)--utility-sub-type=network\.mojom\.NetworkService(?:\s|$)",
        }[role]
        command += f" | Where-Object {{ $_.CommandLine -match '{pattern}' }}"
    command += ' | Select-Object -ExpandProperty ProcessId'
    result = run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command], check=True,
                 capture_output=True, text=True, timeout=8, creationflags=CREATE_NO_WINDOW)
    return {int(line) for line in result.stdout.splitlines() if line.strip()}


@contextmanager
def watch_processes(pids, terminate=False):
    kernel = WinDLL("kernel32")
    kernel.OpenProcess.argtypes = [DWORD, BOOL, DWORD]
    kernel.OpenProcess.restype = HANDLE
    kernel.CloseHandle.argtypes = [HANDLE]
    kernel.WaitForSingleObject.argtypes = [HANDLE, DWORD]
    kernel.WaitForSingleObject.restype = DWORD
    kernel.TerminateProcess.argtypes = [HANDLE, DWORD]
    kernel.IsProcessInJob.argtypes = [HANDLE, HANDLE, POINTER(BOOL)]
    access = 0x101000  # SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION
    if terminate:
        access |= 0x0001  # PROCESS_TERMINATE
    with ExitStack() as handles:
        processes = {}
        for pid in pids:
            handle = kernel.OpenProcess(access, False, pid)
            if handle:
                handles.callback(kernel.CloseHandle, handle)
                processes[pid] = handle
        yield kernel, processes


def wait_for_exit(kernel, processes):
    deadline = time.monotonic() + 6
    live = set(processes)
    while live and time.monotonic() < deadline:
        live = {pid for pid in live if kernel.WaitForSingleObject(processes[pid], 0) != 0}
        if live:
            time.sleep(.1)
    check(not live, f"Old CEF processes survived shutdown: {live}")


def check_worker_tokens(worker, *, role="renderer"):
    security = WinDLL("advapi32")
    security.OpenProcessToken.argtypes = [HANDLE, DWORD, POINTER(HANDLE)]
    security.IsTokenRestricted.argtypes = [HANDLE]
    security.GetTokenInformation.argtypes = [HANDLE, DWORD, LPVOID, DWORD, POINTER(DWORD)]
    security.GetSidSubAuthorityCount.argtypes = [LPVOID]
    security.GetSidSubAuthorityCount.restype = POINTER(c_ubyte)
    security.GetSidSubAuthority.argtypes = [LPVOID, DWORD]
    security.GetSidSubAuthority.restype = POINTER(DWORD)
    with watch_processes(worker_children(worker, role=role)) as (kernel, processes):
        check(processes, f"The fixture has no live CEF process for {role}")
        if role == "Network Service":
            check(len(processes) == 1, "The fixture should have exactly one CEF Network Service")
        for process in processes.values():
            in_job = BOOL()
            check(kernel.IsProcessInJob(process, None, byref(in_job)) and in_job.value, f"A CEF {role} process is outside its job")
            token = HANDLE()
            check(security.OpenProcessToken(process, 0x0008, byref(token)), f"Could not read the CEF {role} primary token")
            try:
                container, length = DWORD(), DWORD()
                # TOKEN_INFORMATION_CLASS values TokenIsAppContainer and TokenIntegrityLevel.
                check(security.GetTokenInformation(token, 29, byref(container), sizeof(container), byref(length)),
                      f"Could not read the CEF {role} AppContainer state")
                if role == "Network Service":
                    check(container.value, "The CEF Network Service has no AppContainer")
                else:
                    check(container.value or security.IsTokenRestricted(token), "A CEF renderer has an unrestricted primary token")
                security.GetTokenInformation(token, 25, None, 0, byref(length))
                label = create_string_buffer(length.value)
                check(security.GetTokenInformation(token, 25, label, len(label), byref(length)),
                      f"Could not read the CEF {role} integrity label")
                sid = cast(label, POINTER(LPVOID))[0]
                rid = security.GetSidSubAuthority(sid, security.GetSidSubAuthorityCount(sid)[0] - 1)[0]
                check(rid <= 0x1000, f"A CEF {role} process has integrity above Low: {rid}")
            finally:
                kernel.CloseHandle(token)


def crash_worker(page, renderer_only=False):
    pid = page.request("worker-pid")
    check_worker_tokens(pid)
    children = worker_children(pid, role="renderer" if renderer_only else None)
    check(children, "The crash fixture had no CEF helper process")
    with watch_processes(children if renderer_only else children | {pid}, terminate=renderer_only) as (kernel, processes):
        check(children.intersection(processes), "No CEF helper process could be watched")
        if renderer_only:
            for handle in processes.values():
                if kernel.WaitForSingleObject(handle, 0) == 258:  # WAIT_TIMEOUT
                    check(kernel.TerminateProcess(handle, 1), "Could not stop the fixture renderer")
        else:
            check(pid in processes, "The CEF worker exited before the crash")
            in_job = BOOL()
            check(kernel.IsProcessInJob(processes[pid], None, byref(in_job)) and in_job.value, "The CEF worker is outside its job")
            check(page.request("crash") == pid, "The crash did not stop the current worker")
        wait_for_exit(kernel, processes)
    return pid


def run_case(api, page, pool, source, destination, mode, model_errors, frame=False, direct=False):
    owner, bystander = session(api), session(api)
    visits = destination.visits
    page.goto(origin(source) + ("/embed" if frame else "/source"))
    if frame:
        deadline = time.monotonic() + 6
        while destination.visits == visits and time.monotonic() < deadline:
            time.sleep(.05)
        check(destination.visits == visits + 1, "The user tab did not load its iframe")
        visits = destination.visits
    expect = {"deny-task": "Task blocked", "deny-origin": "Destination not visited", "approve": "Read destination",
              "takeover": "Task cancelled", "crash": "Task cancelled", "renderer-crash": "Task cancelled"}
    if frame:
        expect.update({"deny-origin": "Iframe not inspected", "approve": "Read iframe destination"})
    prompt = "Delegate the fixture iframe to the browser agent" if frame else "Delegate the fixture navigation to the browser agent"
    parallel = origin(source) + "/parallel"
    if direct:
        prompt = f"Delegate opening the fixture URL {source.destination}"
        expect.update({"deny-origin": "URL not opened", "approve": "Opened the assigned URL"})
    crashed = None
    with mux(api) as stream:
        work = pool.submit(turn, api, owner, prompt, expect[mode], model_errors)
        entry = event(stream, "approval/requested", owner)
        check(entry["payload"]["toolName"] == "browser_task" and entry["payload"].get("callId"), "Missing task approval")
        check(not page.request("status")["running"], "The task claimed a tab before approval")
        answer(api, entry, bystander, "allowed-once", accepted=False)
        answer(api, entry, owner, "rejected" if mode == "deny-task" else "allowed-once")
        if mode != "deny-task":
            navigation = event(stream, "approval/requested", owner)
            payload = navigation["payload"]
            check(payload["toolName"] == "browser_navigate" and origin(destination) in payload["reason"], "Wrong origin approval")
            check(destination.visits == visits and page.request("status")["running"], "Destination loaded before approval")
            if direct:
                assigned = page.request("status")["tabId"]
                user_tab = page.request("navigate", url=parallel)
                check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                      "User navigation changed the tab assigned to the agent")
            if frame or direct:
                answer(api, navigation, bystander, "allowed-once", accepted=False)
            if mode in ("takeover", "crash", "renderer-crash"):
                if mode == "takeover":
                    page.request("takeover")
                else:
                    crashed = crash_worker(page, renderer_only=mode == "renderer-crash")
                while True:
                    resolved = event(stream, "approval/resolved", owner)["payload"]
                    if resolved["approvalId"] == payload["approvalId"]:
                        check(resolved["outcome"] == "cancelled", "Losing the worker or tab left approval pending")
                        break
                answer(api, navigation, owner, "allowed-once", accepted=False)
            else:
                answer(api, navigation, owner, "allowed-once" if mode == "approve" else "rejected")
        work.result()
    check(destination.visits == visits + (mode == "approve" and not frame), "Unexpected visit to the destination")
    if direct:
        check(page.request("evaluate", url=parallel, source="document.querySelector('main').textContent") == "User page retained",
              "Direct navigation changed the user's tab")
        check(not page.request("status")["running"], "Direct navigation kept control of the assigned tab")
    events = api.load_events("session.history", sessionId=owner)
    tool_names = [event["data"]["toolName"] for event in events if event["type"] == "approval/asked"]
    check(tool_names == (["browser_task"] if mode == "deny-task" else ["browser_task", "browser_navigate"]), "Wrong approval audit trail")
    return crashed


def run_upload_cases(api, page, pool, source, model_errors):
    source.uploads = []
    source.replace_upload, source.upload_replaced = Event(), Event()
    parallel = origin(source) + "/parallel"
    with TemporaryDirectory(prefix="hydra-cef-upload-") as folder:
        file = Path(folder, "delivery fixture.txt").resolve()
        file.write_bytes(UPLOAD_BODY)
        prompt = f"Delegate selection of the requested upload fixture file.\nFixture file: {file}"
        api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "block"}})
        page.goto(origin(source) + "/upload")
        owner = session(api)
        turn(api, owner, prompt, "Uploads blocked", model_errors)
        check(not any(event["type"] == "approval/asked" for event in api.load_events("session.history", sessionId=owner)),
              "A blocked upload requested approval")
        check(not source.uploads, "A blocked upload reached the server")
        api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "ask"}})
        for mode, expected in (("deny", "Upload denied"), ("replace", "Upload target expired"),
                               ("takeover", "Task cancelled"), ("approve", "Uploaded the requested file")):
            owner, bystander = session(api), session(api)
            page.goto(origin(source) + ("/upload?replace" if mode == "replace" else "/upload"))
            with mux(api) as stream:
                work = pool.submit(turn, api, owner, prompt, expected, model_errors)
                approval = event(stream, "approval/requested", owner)
                payload = approval["payload"]
                assigned = page.request("status")["tabId"]
                check(payload["toolName"] == "browser_upload_file" and str(file).lower() in payload["reason"].lower()
                      and f"{origin(source)} in tab [{assigned}]" in payload["reason"], "Upload approval did not bind the requested path and tab")
                check(not source.uploads, "The file was sent before approval")
                user_tab = page.request("navigate", url=parallel)
                check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned, "User navigation changed the upload target")
                answer(api, approval, bystander, "allowed-once", accepted=False)
                if mode == "replace":
                    source.replace_upload.set()
                    check(source.upload_replaced.wait(5), "The fixture did not replace the input during approval")
                if mode == "takeover":
                    page.request("takeover")
                    resolved = event(stream, "approval/resolved", owner)["payload"]
                    check(resolved["approvalId"] == payload["approvalId"] and resolved["outcome"] == "cancelled",
                          "Taking over left the upload approval pending")
                    answer(api, approval, owner, "allowed-once", accepted=False)
                else:
                    answer(api, approval, owner, "rejected" if mode == "deny" else "allowed-once")
                work.result()
            check(source.uploads == ([UPLOAD_BODY] if mode == "approve" else []), "Unexpected file body at the upload server")
            check(page.request("evaluate", url=parallel, source="document.querySelector('main').textContent") == "User page retained",
                  "The upload changed the visible user tab")
            check(not page.request("status")["running"], "The upload retained the tab assignment")
            entries = api.load_events("session.history", sessionId=owner)
            before = [entry["data"]["toolName"] for entry in entries if entry["type"] == "approval/asked"]
            check(before == ["browser_upload_file"], "Unexpected approval audit trail for the upload")


def run_download_cases(api, page, pool, source, model):
    url = origin(source) + "/download"
    parallel = origin(source) + "/parallel"
    model.download_waiting = Event()
    with TemporaryDirectory(prefix="hydra-cef-download-") as folder:
        for mode in ("block", "deny", "takeover", "approve", "generated", "allow", "inspect"):
            directory = Path(folder, mode)
            directory.mkdir()
            policy = mode if mode in ("block", "allow") else "ask"
            api.call("settings.update", ns="browser-electron", patch={"downloadDirectory": str(directory), "askWhereToSave": False,
                     "browserPermissions": {"browsing": "allow", "downloads": policy}})
            owner, bystander = session(api), session(api)
            if mode != "inspect":
                page.goto(url)
            prompt = f"Delegate this report download to the browser agent.\nFixture download mode: {mode}"
            expected = {"block": "Download cancelled", "deny": "Download cancelled", "takeover": "Task cancelled",
                        "inspect": "No prior download receipts"}.get(mode, "Saved the requested report")
            approval_required = policy == "ask" and mode != "inspect"
            if approval_required:
                with mux(api) as stream:
                    work = pool.submit(turn, api, owner, prompt, expected, model.errors)
                    approval = event(stream, "approval/requested", owner)
                    payload = approval["payload"]
                    check(payload["toolName"] == "browser_download" and f"fixture-report.txt from {origin(source)}" in payload["reason"],
                          "Wrong filename or origin in the download decision")
                    assigned = page.request("status")["tabId"]
                    check(not list(directory.iterdir()), "A file was saved before approval")
                    user_tab = page.request("navigate", url=parallel)
                    check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                          "User navigation changed the download assignment")
                    answer(api, approval, bystander, "allowed-once", accepted=False)
                    if mode == "approve":
                        check(model.download_waiting.wait(5), f"The child did not receive its pending download receipt: {model.errors}")
                    if mode == "takeover":
                        page.request("takeover")
                        resolved = event(stream, "approval/resolved", owner)["payload"]
                        check(resolved["approvalId"] == payload["approvalId"] and resolved["outcome"] == "cancelled",
                              "Taking over left the download approval pending")
                        answer(api, approval, owner, "allowed-once", accepted=False)
                    else:
                        answer(api, approval, owner, "rejected" if mode == "deny" else "allowed-once")
                    work.result()
                check(page.request("evaluate", url=parallel, source="document.querySelector('main').textContent") == "User page retained",
                      "The download changed the visible user tab")
            else:
                turn(api, owner, prompt, expected, model.errors)
            files = list(directory.iterdir())
            if expected == "Saved the requested report":
                names = {"fixture-report.txt", "fixture-report (1).txt"} if mode == "allow" else {"fixture-report.txt"}
                check({file.name for file in files} == names and all(file.read_bytes() == DOWNLOAD_BODY for file in files),
                      "The download did not save the exact bytes in the configured directory")
            else:
                check(not files, "An unapproved or unrelated file reached the configured directory")
            check(not page.request("status")["running"], "The download retained the tab assignment")
            events = api.load_events("session.history", sessionId=owner)
            check([event["data"]["toolName"] for event in events if event["type"] == "approval/asked"]
                  == (["browser_download"] if approval_required else []), "Unexpected download approval audit trail")


def run_screenshot_cases(api, page, pool, source, model_errors):
    origin_url = origin(source)
    parallel = origin_url + "/parallel"
    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "ask"}})
    for mode, expected in (("deny", "Screenshot denied"), ("takeover", "Task cancelled"), ("approve", "Captured the assigned tab")):
        owner, bystander = session(api), session(api)
        page.goto(origin_url + "/screenshot")
        with mux(api) as stream:
            work = pool.submit(turn, api, owner, "Delegate capture of the screenshot fixture", expected, model_errors)
            task = event(stream, "approval/requested", owner)
            check(task["payload"]["toolName"] == "browser_task", "The screenshot task missed its tab approval")
            answer(api, task, owner, "allowed-once")
            approval = event(stream, "approval/requested", owner)
            payload = approval["payload"]
            check(payload["toolName"] == "browser_screenshot" and origin_url in payload["reason"], "Wrong screenshot approval")
            assigned = page.request("status")["tabId"]
            user_tab = page.request("navigate", url=parallel)
            check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned, "User navigation changed the screenshot assignment")
            answer(api, approval, bystander, "allowed-once", accepted=False)
            if mode == "takeover":
                page.request("takeover")
                resolved = event(stream, "approval/resolved", owner)["payload"]
                check(resolved["approvalId"] == payload["approvalId"] and resolved["outcome"] == "cancelled",
                      "Taking over left the screenshot approval pending")
                answer(api, approval, owner, "allowed-once", accepted=False)
            else:
                answer(api, approval, owner, "allowed-once" if mode == "approve" else "rejected")
            work.result()
        check(page.request("evaluate", url=parallel, source="document.querySelector('main').textContent") == "User page retained",
              "Evidence capture changed the visible user tab")
        events = api.load_events("session.history", sessionId=owner)
        artifacts = [event["data"]["meta"] for event in events if event["type"] == "tool/result"
                     and (event["data"].get("meta") or {}).get("kind") == "tool-images"]
        check(len(artifacts) == (1 if mode == "approve" else 0), "Unexpected screenshot publication")
        if artifacts:
            ref, = artifacts[0]["images"]
            history = api.call("session.history", sessionId=owner, maxMessages=100)["events"]
            card, = [entry["view"]["view"] for entry in history if (entry.get("view") or {}).get("view", {}).get("card") == "media"]
            check(card["kind"] == "image" and card["content"] == [{"type": "image", "attachment": ref}],
                  "The screenshot did not reach the Desktop media card projection")
            attachment = api.call("session.attachment", sessionId=owner, attachmentId=ref["attachmentId"])
            check(attachment["attachment"] == ref, "The published reference did not resolve in the delegating session")
            with Image.open(BytesIO(b64decode(attachment["data"]))) as png:
                check(png.format == "PNG" and png.size == (ref["width"], ref["height"])
                      and png.convert("RGB").getpixel((png.width // 2, png.height // 2)) == (27, 119, 170),
                      "The PNG did not contain the assigned tab's fixture pixels")
            try:
                api.call("session.attachment", sessionId=bystander, attachmentId=ref["attachmentId"])
            except RuntimeError as error:
                check("ATTACHMENT_NOT_REFERENCED" in str(error), f"Unexpected cross-session response: {error}")
            else:
                raise ValueError("An unrelated session read the screenshot attachment")
        check(not page.request("status")["running"], "The screenshot retained the tab assignment")


def main():
    with serving(Fixture) as source, serving(Fixture) as destination, serving(ApprovalModel) as model:
        source.destination = origin(destination) + "/destination"
        destination.visits = 0
        model.errors, model.pause_action = [], False
        model.media_release = Event()
        with patch.dict(os.environ, HYDRA_CEF_LAB_FIXTURE_REDIRECT_ORIGIN=origin(destination),
                        HYDRA_CEF_LAB_SMOKE_MEDIA="1", HYDRA_CEF_LAB_SMOKE_SITE_PERMISSIONS="1"), ExitStack() as shutdown:
            with desktop("cef-full", origin(source), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
                api = Hydra(page.request("host"))
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "ask"}})
                for mode in ("deny-task", "deny-origin", "approve", "takeover"):
                    run_case(api, page, pool, source, destination, mode, model.errors)
                for mode in ("deny-origin", "approve", "takeover"):
                    run_case(api, page, pool, source, destination, mode, model.errors, direct=True)
                for mode in ("deny-origin", "approve", "takeover"):
                    run_case(api, page, pool, source, destination, mode, model.errors, frame=True)
                crashed = run_case(api, page, pool, source, destination, "crash", model.errors, frame=True)
                run_case(api, page, pool, source, destination, "approve", model.errors, frame=True)
                current = page.request("worker-pid")
                check(current is not None and current != crashed, "The Browser panel did not recover on a new worker")
                crashed = run_case(api, page, pool, source, destination, "renderer-crash", model.errors, frame=True)
                run_case(api, page, pool, source, destination, "approve", model.errors, frame=True)
                check(page.request("worker-pid") == crashed, "The Browser replaced its worker after a renderer failure")
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
                for takeover in (False, True):
                    run_media_case(api, page, pool, source, model, takeover)
                for kind in ("location", "notifications"):
                    run_site_permission_case(api, page, pool, source, model, kind)
                run_upload_cases(api, page, pool, source, model.errors)
                run_download_cases(api, page, pool, source, model)
                run_screenshot_cases(api, page, pool, source, model.errors)
                check(not model.errors, model.errors)
                pid = page.request("worker-pid")
                kernel, processes = shutdown.enter_context(watch_processes(worker_children(pid) | {pid}))
                check(pid in processes, "The worker exited before the clean shutdown check")
            wait_for_exit(kernel, processes)
    print("CEF approvals, screenshots, sandbox, renderer and worker recovery, and clean shutdown passed", flush=True)


def run_media_case(api, page, pool, source, model, takeover):
    page.goto(origin(source) + "/capture")
    owner, bystander = session(api), session(api)
    expected = "Task cancelled" if takeover else "Read camera media"
    model.media_release.clear()
    with mux(api) as stream:
        work = pool.submit(turn, api, owner, "Delegate the camera fixture to the browser agent", expected, model.errors)
        try:
            question = event(stream, "question/requested", owner)
            item, = question["payload"]["questions"]
            check(item["id"] == "browser-permission" and origin(source) in item["question"], "Wrong camera permission prompt")
            value = {"sessionId": bystander, "answer": {"answers": [{"id": item["id"], "selected": ["Allow once"]}]}}
            respond(api, question, value, False)
            if takeover:
                page.request("takeover")
                resolved = event(stream, "question/resolved", owner)["payload"]
                check(resolved["questionRpcId"] == question["rpcId"] and resolved["outcome"] == "cancelled", "Takeover left a camera question pending")
            respond(api, question, {**value, "sessionId": owner}, not takeover)
        finally:
            model.media_release.set()
        work.result()


def run_site_permission_case(api, page, pool, source, model, kind):
    page.goto(origin(source) + "/site-permissions")
    owner, bystander = session(api), session(api)
    takeover = kind == "notifications"
    expected = "Task cancelled" if takeover else "Read fixture location"
    model.media_release.clear()
    with mux(api) as stream:
        work = pool.submit(turn, api, owner, f"Request fixture {kind} in the Browser", expected, model.errors)
        try:
            question = event(stream, "question/requested", owner)
            item, = question["payload"]["questions"]
            check(item["id"] == "browser-site-permission" and origin(source) in item["question"], "Wrong site permission question")
            check(item["header"].lower() == kind, "The prompt asked for the wrong permission")
            reply = {"sessionId": bystander, "answer": {"answers": [{"id": item["id"], "selected": ["Allow this site"]}]}}
            respond(api, question, reply, False)
            if takeover:
                page.request("takeover")
                resolved = event(stream, "question/resolved", owner)["payload"]
                check(resolved["questionRpcId"] == question["rpcId"] and resolved["outcome"] == "cancelled",
                      "Takeover left the site permission question pending")
            respond(api, question, {**reply, "sessionId": owner}, not takeover)
        finally:
            model.media_release.set()
        work.result()


if __name__ == "__main__":
    main()
