"""Exercise installed WSL Host browser actions and file transfers through the Windows CEF bridge."""

from argparse import ArgumentParser
from base64 import b64decode
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from shutil import rmtree, which
from subprocess import CREATE_NO_WINDOW, PIPE, Popen, TimeoutExpired, run
from tempfile import mkdtemp
from threading import Event
import json
import os
import re
import secrets
import time

from approval_smoke import DOWNLOAD_BODY, Fixture as ApprovalFixture, answer, check_worker_tokens, event, mux
from bench import HERE, ROOT, Page
from context_smoke import check, origin, serving, turn
from drop_smoke import DropFixture
from hydra_driver import Hydra


CEF_BUILD = ROOT / ".hydra-build" / "cef-lab"
ROOT_PATTERN = r"/tmp/hydra-cef-transfer\.[A-Za-z0-9]{8}"
WSL_BYTES = b"Approved private Linux filesystem contents\n"
WINDOWS_BYTES = b"Approved mounted Windows filesystem contents\n"
MODEL = '''from http.server import ThreadingHTTPServer
import json
import os
import re
from smoke_agent import MockModel, control

class TransferModel(MockModel):
    def decide(self, body):
        tools = { tool['function']['name'] for tool in body.get('tools', []) }
        if not tools:
            return None, 'WSL transfer fixture'
        messages = body['messages']
        prompt = next(message['content'] for message in messages if message['role'] == 'user')
        results = [message['content'] for message in messages if message['role'] == 'tool']
        if tools == {'AgentOutput'}:
            if body['model'] != 'deepseek-v4-flash' or body.get('thinking', {}).get('type') != 'disabled':
                raise ValueError('WSL PageAgent lost its pinned model or reasoning effort')
            if '/installed-policy' in prompt:
                if 'Installed iframe permission confirmed' in prompt:
                    action = {'done': {'text': 'Verified the live WSL browsing update'}}
                else:
                    target = re.search(r'^\\s*\\[(\\d+)\\][^\\n]*(?:Open installed policy frame|Confirm installed iframe action)', prompt, re.M)
                    action = {'click_element_by_index': {'index': int(target[1])}} if target else {'wait': {'seconds': 1}}
                return ('AgentOutput', {'action': action}), None
            if 'Installed action registered' in prompt:
                action = {'done': {'text': 'Verified installed PageAgent action'}}
            else:
                target = re.search(r'\\[(\\d+)\\] Register installed action', prompt)
                if target is None:
                    raise ValueError('WSL PageAgent did not observe its assigned control')
                action = {'click_element_by_index': {'index': int(target[1])}}
            return ('AgentOutput', {'action': action}), None
        turns = [(index, message['content']) for index, message in enumerate(messages) if message['role'] == 'user'
                 and re.search(r'(Run|Read) installed CEF PageAgent', message['content'])]
        if turns:
            index, instruction = turns[-1]
            starting = 'Run installed CEF PageAgent' in instruction
            outcomes = [message['content'] for message in messages[index + 1:] if message['role'] == 'tool']
            if not outcomes:
                if starting:
                    goal = ('Verify the iframe after the browsing update.' if 'live browsing update' in instruction
                            else 'Register the installed action and verify its result.')
                    return ('browser_page_agent_run', {'task': goal}), None
                return ('browser_page_agent_status', {}), None
            if 'fixture diagnostics' in instruction:
                return None, 'Read fixture PageAgent status.'
            expected = 'Started the CEF PageAgent task.' if starting else 'PageAgent status: completed.'
            if expected not in outcomes[-1]:
                raise ValueError(f'Installed WSL PageAgent reported {outcomes[-1]}')
            return None, expected
        if 'browser_task' in tools:
            if not results:
                return ('browser_task', {'goal': prompt}), None
            result = json.loads(results[-1])
            return None, result['summary'] or result.get('blocker')
        if tools != {'browser_tab', 'structured_output'}:
            raise ValueError('The transfer child received unrelated tools')
        if prompt.startswith('Confirm an installed CEF delta ref'):
            return self.delta(results)
        if prompt.startswith('Download the WSL fixture'):
            return self.download(prompt, results)
        operation = 'upload' if prompt.startswith('Select the WSL fixture file') else 'drop'
        if not results:
            return ('browser_tab', {'operation':'observe'}), None
        if len(results) == 1:
            paths = json.loads(prompt.splitlines()[1].removeprefix('Approved fixture paths: '))
            page = json.loads(results[0])
            args = {'operation': operation, 'ref': control(page, 'Delivery document' if operation == 'upload' else 'Delivery drop slot')}
            args.update({'filePath':paths[0]} if operation == 'upload' else {
                'filePaths':paths, 'data':{'text/plain':'Hydra transfer', 'text/x-fixture':'drop-731'}})
            return ('browser_tab', args), None
        if results[-1].startswith('Error:'):
            return ('structured_output', {'status':'blocked', 'summary':results[-1], 'evidenceIds':[]}), None
        receipt = json.loads(results[-1])
        if not receipt['action']['success']:
            raise ValueError(str(receipt))
        expected = 'Fixture file received' if operation == 'upload' else 'Trusted drop with 2 files'
        if len(results) == 2:
            return ('browser_tab', {'operation':'wait_for', 'text':expected, 'seconds':4}), None
        if expected not in results[-1]:
            raise ValueError('The assigned page did not confirm the transfer')
        return ('structured_output', {'status':'completed', 'summary':f'Completed WSL {operation}', 'evidenceIds':[]}), None

    def delta(self, results):
        if not results:
            return ('browser_tab', {'operation':'observe'}), None
        initial = json.loads(results[0])
        if len(results) == 1:
            return ('browser_tab', {'operation':'click', 'ref':control(initial, 'Register installed action')}), None
        if len(results) == 2:
            original = control(initial, 'Confirm installed action')
            change = json.loads(results[-1])
            replacement = change.get('refUpdates', {}).get(original)
            if 'Installed action registered' not in results[-1] or not replacement or replacement == original:
                raise ValueError('The installed WSL Host did not renew the control ref after the status delta')
            return ('browser_tab', {'operation':'click', 'ref':replacement}), None
        if 'Installed action confirmed' not in results[-1]:
            raise ValueError('The renewed ref did not deliver the assigned click')
        return ('structured_output', {'status':'completed','summary':'Verified installed CEF delta ref','evidenceIds':[]}), None

    def download(self, prompt, results):
        if not results:
            return ('browser_tab', {'operation':'observe'}), None
        page = json.loads(results[0])
        if len(results) == 1:
            return ('browser_tab', {'operation':'download', 'ref':control(page, 'Save fixture report'), 'seconds':4}), None
        if results[-1].startswith('Error:'):
            return ('structured_output', {'status':'blocked','summary':results[-1],'evidenceIds':[]}), None
        reply = json.loads(results[-1])
        if reply['tabId'] != page['tabId'] or len(reply['downloads']) != 1:
            raise ValueError(f'The download receipt belongs to a different task: {reply}')
        download = reply['downloads'][0]
        state = download['state']
        if state == 'progressing' and len(results) < 4:
            return ('browser_tab', {'operation':'downloads','downloadId':download['id'],'seconds':5}), None
        if state == 'cancelled':
            if 'path' in download:
                raise ValueError(f'A cancelled download included a path: {download}')
            return ('structured_output', {'status':'completed','summary':'Cancelled WSL download','evidenceIds':[]}), None
        expected = prompt.splitlines()[1].removeprefix('Expected Linux receipt path: ')
        if state != 'completed' or download.get('path') != expected:
            raise ValueError(f'The agent expected {expected}, got {download}')
        return ('structured_output', {'status':'completed','summary':'Completed WSL download','evidenceIds':[]}), None

server = ThreadingHTTPServer(('127.0.0.1', 0), TransferModel)
server.errors, server.pause_action = [], False
print(f'{os.getpid()} http://127.0.0.1:{server.server_port}', flush=True)
server.serve_forever()
'''


class Fixture(ApprovalFixture, DropFixture):
    def do_GET(self):
        if self.path == "/installed-policy":
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(f'''<title>Installed browsing policy fixture</title><main>
              <p id="receipt" role="status">Waiting for Host browsing update</p></main>
              <script>
                  addEventListener('message', event => {{
                      if (event.origin === '{self.server.policy_origin}' && event.data === 'trusted-policy-click') {{
                          receipt.textContent = 'Installed iframe permission confirmed';
                          fetch('/policy-confirmed');
                      }}
                  }});
                  fetch('/await-policy-update').then(response => {{
                      if (!response.ok) return;
                      const button = document.createElement('button');
                      button.textContent = 'Open installed policy frame';
                      button.onclick = event => {{
                          if (!event.isTrusted) return;
                          const frame = document.createElement('iframe');
                          frame.src = '{self.server.policy_origin}/policy-iframe';
                          frame.title = 'Installed permission frame';
                          button.replaceWith(frame);
                      }};
                      receipt.after(button);
                  }});
              </script>'''.encode())
            return
        if self.path == "/await-policy-update":
            self.send_response(204 if self.server.policy_update.wait(25) else 408)
            self.end_headers()
            return
        if self.path == "/policy-confirmed":
            self.server.policy_confirmed.set()
            self.send_response(204)
            self.end_headers()
            return
        if self.path == "/policy-iframe":
            self.server.policy_visits += 1
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(b'''<title>Installed permission frame</title><main>
              <button onclick="if(event.isTrusted) top.postMessage('trusted-policy-click', '*')">Confirm installed iframe action</button></main>''')
            return
        if self.path.startswith("/installed-actions?"):
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(b'''<title>Installed browser actions</title><main>
              <button onclick="if(event.isTrusted) receipt.textContent='Installed action registered'">Register installed action</button>
              <button onclick="if(event.isTrusted) receipt.textContent='Installed action confirmed'">Confirm installed action</button>
              <p id="receipt" role="status">Waiting for installed agent</p>
              <script>addEventListener('mousedown', event => event.preventDefault())</script></main>''')
            return
        if self.path in ("/drop", "/user"):
            return DropFixture.do_GET(self)
        return ApprovalFixture.do_GET(self)

    def do_POST(self):
        if self.path == "/received":
            return DropFixture.do_POST(self)
        return ApprovalFixture.do_POST(self)


def wsl(distro, *args, data=None, timeout=25):
    result = run(["wsl.exe", "--distribution", distro, "--exec", *args], input=data, capture_output=True,
                 creationflags=CREATE_NO_WINDOW, timeout=timeout, check=True)
    return result.stdout.decode("utf-8").strip()


def linux_path(distro, path):
    converted = wsl(distro, "wslpath", "-a", "-u", str(path))
    check(converted.startswith("/"), "wslpath did not return a Linux path")
    return converted


@contextmanager
def windows_fixture_home():
    home = Path(mkdtemp(prefix="wsl-transfer-", dir=CEF_BUILD)).resolve()
    check(home.parent == CEF_BUILD.resolve(), "Unexpected Windows fixture directory")
    try:
        yield home
    finally:
        deadline = time.monotonic() + 6
        while home.exists():
            try:
                rmtree(home)
            except OSError as error:
                if getattr(error, "winerror", None) not in (5, 32, 145) or time.monotonic() >= deadline:
                    raise
                time.sleep(.2)


@contextmanager
def model(distro, root):
    script = f"{root}/model.py"
    wsl(distro, "tee", script, data=MODEL.encode())
    wsl(distro, "tee", f"{root}/smoke_agent.py", data=(HERE / "smoke_agent.py").read_bytes())
    with Popen(["wsl.exe", "--distribution", distro, "--exec", "/usr/bin/python3", script], stdout=PIPE, text=True,
               creationflags=CREATE_NO_WINDOW) as process:
        pid, url = process.stdout.readline().strip().split()
        check(pid.isdecimal() and url.startswith("http://127.0.0.1:"), "Unexpected WSL model endpoint")
        try:
            yield url
        finally:
            wsl(distro, "/usr/bin/python3", "-c", "import os,sys; from pathlib import Path; "
                "pid,script=sys.argv[1:]; assert Path(f'/proc/{pid}/cmdline').read_bytes().split(bytes([0]))[1].decode()==script; "
                "os.kill(int(pid),15)", pid, script)
            process.wait(timeout=8)


@contextmanager
def desktop(distro, root, home, node, windows_cli, cli, site, model_origin):
    bin_dir = home / "bin"
    bin_dir.mkdir()
    entry = f"{cli}/lib/bin.js"
    wsl(distro, "ln", "-s", entry, linux_path(distro, bin_dir) + "/hydra")
    chosen = {"value": f"wsl:{distro}", "node": "/usr/bin/node", "entry": entry, "home": f"{root}/host"}
    (home / "desktop-electron").mkdir()
    settings = home / "desktop-electron" / "environment.json"
    settings.write_text(json.dumps({"active": chosen, "requested": chosen, "clean": True}), encoding="utf-8")
    overlay = home / "cef-lab.patch.yml"
    plugin = (HERE.parent / "lib/index.js").resolve(strict=True)
    overlay.write_text(json.dumps([{"insert": [{"id": "browser-lab", "name": plugin.as_uri(), "config": {
        "database": str(home / "browser-memory.sqlite"), "observationMode": "delta", "memory": True,
    }}]}]), encoding="utf-8")
    pipe = r"\\.\pipe\hydra-browser-lab-" + secrets.token_hex(16)
    token = secrets.token_hex(32)
    env = {**os.environ, "HYDRA_HOME": str(home), "HYDRA_AGENTS_HOME": str(home / "agents"),
           "HYDRA_TELEMETRY_DISABLED": "1", "WSLENV": "HYDRA_TELEMETRY_DISABLED/u:DEEPSEEK_API_KEY/u:DEEPSEEK_BASE_URL/u",
           "DEEPSEEK_API_KEY": "local-cef-wsl-fixture", "DEEPSEEK_BASE_URL": model_origin,
           "HYDRA_DESKTOP_CEF_LAB_WORKER": str(CEF_BUILD / "debug/build/hydra_cef_worker.exe"),
           "HYDRA_DESKTOP_CEF_LAB_WSL_HOME": chosen["home"], "HYDRA_DESKTOP_CEF_LAB_PATCH": str(overlay),
           "HYDRA_CEF_LAB_BENCHMARK_DRIVER": str(HERE / "desktop-pipe.mjs"), "HYDRA_CEF_LAB_LIFECYCLE_SMOKE": "1",
           "HYDRA_CEF_LAB_FIXTURE_ORIGIN": site, "HYDRA_CEF_LAB_PIPE": pipe, "HYDRA_CEF_LAB_PIPE_TOKEN": token,
           "PATH": str(bin_dir) + os.pathsep + os.environ["PATH"]}
    windows_desktop = ROOT / "packages/experimental/browser-lab/cef-shell"
    shell = ROOT / ".hydra-build/cef-shell/release/hydra-cef-fixture.exe"
    with Popen([str(shell), "--node", node, "--entry", str(windows_cli / "lib/bin.js"),
                "--host", str(windows_desktop / "native-host.cjs")], cwd=home, env=env, creationflags=CREATE_NO_WINDOW) as app:
        page = Page(pipe, token)
        try:
            for _ in range(300):
                check(app.poll() is None, "The WSL Desktop exited during startup")
                try:
                    if page.request("host"):
                        break
                except FileNotFoundError:
                    pass
                time.sleep(.1)
            else:
                raise TimeoutError("The WSL Host did not serve the Desktop fixture")
            yield page
        finally:
            if app.poll() is None:
                try:
                    page.request("finish")
                    check(app.wait(timeout=20) == 0, "The WSL Desktop did not exit cleanly")
                except (OSError, RuntimeError, TimeoutExpired):
                    app.kill()
                    raise
            check(json.loads(settings.read_text(encoding="utf-8"))["clean"], "The WSL environment did not record clean shutdown")
            temporary = wsl(distro, "/usr/bin/find", chosen["home"], "-maxdepth", "1", "-name", ".cef-bootstrap-*")
            check(not temporary, "The WSL Host retained the staged Browser lab after shutdown")


def transfer(api, page, pool, site, operation, paths, expected):
    page.goto(origin(site) + ("/upload" if operation == "upload" else "/drop"))
    session = api.call("session.create", projectless=True)["sessionId"]
    api.call("session.selectModel", sessionId=session, model="deepseek-v4-flash", provider="deepseek-official")
    goal = "Select the WSL fixture file" if operation == "upload" else "Drop the WSL fixture files"
    with mux(api) as stream:
        task = pool.submit(turn, api, session, f"{goal}.\nApproved fixture paths: {json.dumps(paths)}", expected)
        for index, path in enumerate(paths):
            try:
                approval = event(stream, "approval/requested", session)
            except RuntimeError as error:
                history = api.load_events("session.history", sessionId=session)
                messages = [part.get("text") for entry in history if entry["type"] == "assistant/message"
                            for part in entry["data"]["message"]["content"] if "text" in part]
                raise RuntimeError(f"Expected approval for WSL {operation}: {messages[-3:]}") from error
            info = approval["payload"]
            assigned = page.request("status")["tabId"]
            check(path in info["reason"] and f"{origin(site)} in tab [{assigned}]" in info["reason"],
                  "The WSL approval lost the Linux path or the destination tab")
            check(not (site.uploads if operation == "upload" else site.received), "CEF received a file before approval")
            if index == 0:
                check(page.request("navigate", url=origin(site) + "/user")["tabId"] != assigned, "The user did not get a separate tab")
            answer(api, approval, session, "allowed-once")
        task.result()
    check(page.request("evaluate", url=origin(site) + "/user", source="document.querySelector('main').textContent") == "User data preserved",
          "The file transfer changed the user tab")
    check(not page.request("status")["running"], "The file transfer retained the assigned tab")


def installed_actions(api, page, site):
    def session():
        owner = api.call("session.create", projectless=True)["sessionId"]
        api.call("session.selectModel", sessionId=owner, model="deepseek-v4-flash",
                 provider="deepseek-official", reasoningEffort="off")
        return owner

    address = origin(site) + "/installed-actions?engine"
    tab = page.request("navigate", url=address)["tabId"]
    owner = session()
    turn(api, owner, "Run installed CEF PageAgent", "Started the CEF PageAgent task.")
    deadline = time.monotonic() + 15
    while page.request("status", url=address)["running"]:
        check(time.monotonic() < deadline, "The installed WSL PageAgent kept its tab")
        time.sleep(.1)
    turn(api, owner, "Read installed CEF PageAgent", "PageAgent status: completed.")
    calls = [row["data"] for row in api.load_events("session.history", sessionId=owner)
             if row["type"] == "browser/page-agent-request"]
    check(len(calls) == 2 and all(row["tabId"] == tab and row["provider"] == "deepseek-official"
                                 and row["model"] == "deepseek-v4-flash" and row.get("reasoningEffort") == "off" for row in calls),
          "The installed WSL Host did not log the pinned PageAgent route in its owning session")
    check(page.request("evaluate", url=address, source="document.querySelector('#receipt').textContent") == "Installed action registered",
          "The installed WSL PageAgent did not deliver trusted input")

    page.goto(origin(site) + "/installed-actions?delta")
    turn(api, session(), "Confirm an installed CEF delta ref", "Verified installed CEF delta ref")
    check(page.evaluate("document.querySelector('#receipt').textContent") == "Installed action confirmed",
          "The installed WSL browser child did not act on the renewed ref")
    check(not page.request("status")["running"], "The installed WSL browser child retained the tab")
    print("Verified installed WSL PageAgent model routing and scoped delta refs", flush=True)


def policy_transition(api, page, pool, site, frame_site):
    def settings(browsing):
        api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": browsing, "uploads": "ask"}})

    def model_requests():
        return [row["data"] for row in api.load_events("session.history", sessionId=owner)
                if row["type"] == "browser/page-agent-request"]

    settings("ask")
    owner = api.call("session.create", projectless=True)["sessionId"]
    api.call("session.selectModel", sessionId=owner, model="deepseek-v4-flash",
             provider="deepseek-official", reasoningEffort="off")
    address, user = origin(site) + "/installed-policy", origin(site) + "/user"
    tab = page.request("navigate", url=address)["tabId"]
    try:
        with mux(api) as stream:
            task = pool.submit(turn, api, owner, "Run installed CEF PageAgent through a live browsing update.", "Started the CEF PageAgent task.")
            approval = event(stream, "approval/requested", owner)
            check(approval["payload"]["toolName"] == "browser_page_agent_run", "The initial Ask policy did not apply")
            answer(api, approval, owner, "allowed-once")
            task.result()
        deadline = time.monotonic() + 12
        while not model_requests():
            check(time.monotonic() < deadline, "PageAgent did not observe the waiting page")
            time.sleep(.1)
        check(page.request("navigate", url=user)["tabId"] != tab and page.request("status", url=address)["tabId"] == tab,
              "The user tab changed the WSL PageAgent assignment")
        check(frame_site.policy_visits == 0, "The iframe loaded before the policy transition")
        settings("allow")
        site.policy_update.set()
        if not site.policy_confirmed.wait(12):
            recent = [message["content"] for row in model_requests()[-3:] for message in row["messages"] if message["role"] == "user"]
            status = page.request("status", url=address)
            if not status["running"]:
                turn(api, owner, "Read installed CEF PageAgent for fixture diagnostics.", "Read fixture PageAgent status.")
                status = next(row["data"] for row in reversed(api.load_events("session.history", sessionId=owner))
                              if row["type"] == "tool/result")
            raise ValueError(f"CEF did not deliver the iframe click after Allow (iframe requests: {frame_site.policy_visits}). "
                             f"Browser status: {status}. Recent fixture observations: {recent}")
        deadline = time.monotonic() + 12
        while page.request("status", url=address)["running"]:
            check(time.monotonic() < deadline, "PageAgent retained its tab after the iframe action")
            time.sleep(.1)
        turn(api, owner, "Read installed CEF PageAgent", "PageAgent status: completed.")
        trace = model_requests()
        check(all(row["tabId"] == tab for row in trace) and any("Installed iframe permission confirmed" in repr(row["messages"]) for row in trace),
              "The result was not logged for the owning WSL session and assigned tab")
        check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "User data preserved",
              "The iframe action touched the visible user tab")
    finally:
        site.policy_update.set()
    print("Verified the live Ask-to-Allow update and trusted cross-origin iframe click through the installed WSL Host", flush=True)


def volume_directory(home):
    volume = run(["mountvol.exe", home.anchor, "/L"], capture_output=True, text=True, check=True,
                 timeout=8, creationflags=CREATE_NO_WINDOW).stdout.strip()
    check(re.fullmatch(r"\\\\\?\\Volume\{[0-9a-fA-F-]+\}\\", volume), "The fixture requires a Windows volume name")
    return volume + str(home.relative_to(home.anchor) / "volume downloads")


def download_cases(api, page, pool, site, distro, linux, home):
    site_url = origin(site)
    mounted = linux_path(distro, home)
    for mode, directory, linux_directory in (
        ("denied", f"{linux}/denied downloads", f"{linux}/denied downloads"),
        ("linux", f"{linux}/linux downloads", f"{linux}/linux downloads"),
        ("mounted", f"{mounted}/mounted downloads", f"{mounted}/mounted downloads"),
        ("volume", volume_directory(home), f"{mounted}/volume downloads"),
    ):
        api.call("settings.update", ns="browser-electron", patch={"downloadDirectory": directory, "askWhereToSave": False,
                 "browserPermissions": {"browsing": "allow", "downloads": "ask"}})
        owner = api.call("session.create", projectless=True)["sessionId"]
        other = api.call("session.create", projectless=True)["sessionId"]
        api.call("session.selectModel", sessionId=owner, model="deepseek-v4-flash", provider="deepseek-official")
        page.goto(site_url + "/download")
        path = f"{linux_directory}/fixture-report.txt"
        expected = "Cancelled WSL download" if mode == "denied" else "Completed WSL download"
        with mux(api) as stream:
            task = pool.submit(turn, api, owner, f"Download the WSL fixture.\nExpected Linux receipt path: {path}", expected)
            try:
                approval = event(stream, "approval/requested", owner)
            except RuntimeError as error:
                history = api.load_events("session.history", sessionId=owner)
                messages = [part.get("text") for entry in history if entry["type"] == "assistant/message"
                            for part in entry["data"]["message"]["content"] if "text" in part]
                raise RuntimeError(f"Expected WSL download approval: {messages[-3:]}") from error
            info = approval["payload"]
            check(info["toolName"] == "browser_download" and f"fixture-report.txt from {site_url}" in info["reason"],
                  "The WSL download approval lost the filename or source origin")
            assigned = page.request("status")["tabId"]
            check(wsl(distro, "/usr/bin/python3", "-c", "import sys; from pathlib import Path; print(Path(sys.argv[1]).exists())", path) == "False",
                  "CEF created a file before the WSL session approved it")
            check(page.request("navigate", url=site_url + "/user")["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                  "The download changed the assigned tab")
            answer(api, approval, other, "allowed-once", accepted=False)
            answer(api, approval, owner, "rejected" if mode == "denied" else "allowed-once")
            try:
                task.result()
            except ValueError as error:
                saved = mode == "volume" and (home / "volume downloads" / "fixture-report.txt").is_file()
                raise ValueError(f"WSL download case {mode} missed its expected result (volume file saved: {saved})") from error
        if mode == "denied":
            check(wsl(distro, "/usr/bin/python3", "-c", "import sys; from pathlib import Path; print(Path(sys.argv[1]).exists())", path) == "False",
                  "A denied download saved a file")
        else:
            check(b64decode(wsl(distro, "base64", "-w", "0", path)) == DOWNLOAD_BODY, "The receipt did not identify the exact downloaded file")
        check(page.request("evaluate", url=site_url + "/user", source="document.querySelector('main').textContent") == "User data preserved",
              "The download touched the visible user tab")
        check(not page.request("status")["running"], "The download retained the assigned tab")
        if mode == "linux":
            check_worker_tokens(page.request("worker-pid"), role="Network Service")
            print("Verified the CEF Network Service AppContainer after the Linux download", flush=True)
        print(f"Verified WSL download case: {mode}", flush=True)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--distro", default="kali-linux")
    parser.add_argument("--archive", type=Path, required=True, help="Current bundled Hydra CLI tarball")
    parser.add_argument("--downloads-only", action="store_true")
    args = parser.parse_args()
    archive = args.archive.resolve(strict=True)
    node = which("node.exe")
    check(node, "Windows Node is unavailable")
    npm_cli = Path(node).parent / "node_modules/npm/bin/npm-cli.js"
    check(npm_cli.is_file(), "The Windows Node installation requires npm")
    root = wsl(args.distro, "mktemp", "-d", "/tmp/hydra-cef-transfer.XXXXXXXX")
    check(re.fullmatch(ROOT_PATTERN, root), "Not an isolated WSL transfer fixture root")
    prefix = f"{root}/consumer"
    cli = f"{prefix}/node_modules/@hydraharness/harness"
    linux_file = f"{root}/linux fixture.txt"
    try:
        install_args = ["--no-audit", "--no-fund", "--package-lock=false", "--fetch-retries=0"]
        wsl(args.distro, "/usr/bin/npm", "install", "--prefix", prefix, *install_args,
            linux_path(args.distro, archive), timeout=150)
        wsl(args.distro, "tee", linux_file, data=WSL_BYTES)
        with windows_fixture_home() as home, serving(Fixture) as site, serving(Fixture) as frame_site:
            consumer = home / "consumer"
            run([node, str(npm_cli), "install", "--prefix", str(consumer), *install_args, str(archive)],
                cwd=home, creationflags=CREATE_NO_WINDOW, timeout=150, check=True)
            windows_cli = consumer / "node_modules/@hydraharness/harness"
            windows_file = home / "mounted fixture.txt"
            windows_file.write_bytes(WINDOWS_BYTES)
            mounted = linux_path(args.distro, windows_file)
            site.uploads, site.received = [], []
            site.policy_origin = origin(frame_site)
            site.policy_update, site.policy_confirmed = Event(), Event()
            frame_site.policy_visits = 0
            with model(args.distro, root) as endpoint, desktop(args.distro, root, home, node, windows_cli, cli, origin(site), endpoint) as page:
                api = Hydra(page.request("host"))
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow", "uploads": "ask"}})
                with ThreadPoolExecutor(max_workers=1) as pool:
                    if not args.downloads_only:
                        policy_transition(api, page, pool, site, frame_site)
                        installed_actions(api, page, site)
                        wsl(args.distro, "/usr/bin/test", "-f", f"{root}/host/browser-memory.sqlite")
                        transfer(api, page, pool, site, "upload", [linux_file], "Completed WSL upload")
                        check(site.uploads == [WSL_BYTES], "The WSL single file did not reach CEF byte for byte")
                        print("CEF uploaded the WSL filesystem fixture via a Windows path", flush=True)
                        transfer(api, page, pool, site, "drop", [linux_file, mounted], "Completed WSL drop")
                        check(site.received == [("linux fixture.txt", WSL_BYTES), ("mounted fixture.txt", WINDOWS_BYTES)],
                              "The drop did not preserve both approved file contents")
                        print("CEF dropped both the Linux and mounted Windows files after WSL approvals", flush=True)
                    download_cases(api, page, pool, site, args.distro, root, home)
    finally:
        wsl(args.distro, "/usr/bin/python3", "-c", "import re,shutil,sys; path=sys.argv[1]; assert re.fullmatch(sys.argv[2],path); shutil.rmtree(path)",
            root, ROOT_PATTERN)


if __name__ == "__main__":
    main()
