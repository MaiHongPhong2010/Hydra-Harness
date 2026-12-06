"""Run Rust PageAgent through the CEF Browser tools and Hydra model route."""

from http.server import BaseHTTPRequestHandler
from concurrent.futures import ThreadPoolExecutor
import argparse
import json
from os import environ
import re
from threading import Event
import time
from unittest.mock import patch

from approval_smoke import answer, event, mux, respond
from bench import desktop
from context_smoke import PARENT_MODEL, check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


class Fixture(BaseHTTPRequestHandler):
    def redirect_form(self, body):
        self.server.submissions.append(body)
        self.send_response(303)
        self.send_header("Location", self.server.form_destination)
        self.end_headers()

    def do_POST(self):
        if self.path != "/form-submit":
            self.send_error(404)
            return
        self.redirect_form(self.rfile.read(int(self.headers["Content-Length"])))

    def do_GET(self):
        if self.path.startswith("/form-submit?"):
            self.redirect_form(self.path.partition("?")[2].encode("ascii"))
            return
        if self.path == "/follow-redirect":
            self.send_response(302)
            self.send_header("Location", self.server.follow_destination)
            self.end_headers()
            return
        if self.path == "/click-redirect":
            self.server.clicks += 1
            self.send_response(302)
            self.send_header("Location", self.server.click_destination)
            self.end_headers()
            return
        if self.path == "/replace-document":
            self.send_response(204 if self.server.replace_document.wait(25) else 408)
            self.end_headers()
            return
        if self.path == "/trigger-dialog":
            if self.server.trigger_dialog.wait(25):
                self.send_response(204)
                self.end_headers()
            else:
                self.send_error(408)
            return
        if self.path == "/replace-frame":
            self.send_response(204 if self.server.replace_frame.wait(25) else 408)
            self.end_headers()
            return
        if self.path == "/frame-replaced":
            self.server.frame_replaced.set()
            self.send_response(204)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        if self.path == "/work?replace":
            self.wfile.write(b'''<title>PageAgent work</title><main>
                <button>Confirm PageAgent fixture</button></main>
                <script>fetch('/replace-document').then(response => {
                  if (response.ok) location.assign('/destination');
                });</script>''')
        elif self.path == "/destination":
            self.wfile.write(b"<title>PageAgent destination</title><main>New document loaded</main>")
        elif self.path == "/follow":
            self.wfile.write(b'''<title>PageAgent link fixture</title><main>
                <a href="/follow-redirect">Open next fixture page</a></main>''')
        elif self.path in ("/form-work", "/form-work?get"):
            overrides = 'formmethod="get" formaction="/form-submit?replace=1"' if self.path.endswith("?get") else ""
            self.wfile.write(f'''<title>PageAgent form fixture</title><main><form method="post" action="/form-submit">
                <label>Item name <input name="item" required oninput="entered.textContent = 'Item entered'"></label>
                <p id="entered"></p><button type="submit" {overrides}>Submit fixture request</button></form></main>'''.encode())
        elif self.path == "/form-destination":
            self.server.visits += 1
            self.wfile.write(b'<title>PageAgent form destination</title><main>Confirmation code ZG-8242</main>')
        elif self.path == "/follow-destination":
            self.server.visits += 1
            self.wfile.write(b'''<title>PageAgent link destination</title><main>
                <button onclick="if (event.isTrusted) result.textContent = 'Destination action verified'">Complete on destination</button>
                <output id="result">Waiting for destination action</output></main>''')
        elif self.path == "/click-start":
            self.wfile.write(b'''<title>PageAgent script fixture</title><main>
                <button onclick="if(event.isTrusted) location.assign('/click-redirect')">Open report</button></main>''')
        elif self.path == "/click-destination":
            self.server.visits += 1
            self.wfile.write(b'<title>Report ready</title><main>Report code JT-4316</main>')
        elif self.path == "/frame-work":
            self.wfile.write(f'''<title>PageAgent iframe work</title><main>
                <iframe id="work_frame" src="/frame-controls" width="500" height="360"></iframe>
                <output id="result"></output></main>
                <script>addEventListener('message', event => {{
                    if (event.origin !== '{self.server.frame_origin}') return;
                    if (event.data === 'nested-delivery-ready') fetch('/frame-replaced');
                    if (event.data === 'trusted-deep-click') result.textContent = 'Trusted iframe action confirmed';
                }});
                fetch('/replace-frame').then(response => {{
                    if (!response.ok) return;
                    const prior = document.querySelector('#work_frame');
                    const next = prior.cloneNode(false);
                    next.src = '/frame-controls?replacement';
                    prior.replaceWith(next);
                }});</script>'''.encode())
        elif self.path.startswith("/frame-controls"):
            if self.path == "/frame-controls":
                self.wfile.write(b'''<title>Original shipping form</title><main>
                    <button>Original shipping action</button></main>''')
            else:
                self.wfile.write(f'''<title>Replacement shipping form</title><main>
                    <label>Frame recipient <input oninput="typed.textContent = this.value === 'Hydra' ? 'Frame name entered' : ''"></label>
                    <label>Frame method <select onchange="chosen.textContent = this.value === 'express' ? 'Frame method selected' : ''">
                      <option value="">Choose</option><option value="express">Express</option></select></label>
                    <p id="typed"></p><p id="chosen"></p>
                    <iframe title="Nested delivery step" src="{self.server.frame_origin}/frame-deep" width="420" height="150"></iframe>
                    </main>'''.encode())
        elif self.path == "/frame-deep":
            self.server.frame_visits += 1
            self.wfile.write(b'''<title>Nested delivery</title><main>
                <div role="region" aria-label="Nested delivery scroll area" style="overflow:auto; height:85px"
                     onscroll="if (this.scrollTop >= 80) scrolled.textContent = 'Nested delivery area scrolled'">
                  <div style="height:150px"></div>
                  <button onclick="if (event.isTrusted) top.postMessage('trusted-deep-click', '*')">Confirm nested delivery</button>
                </div><p id="scrolled"></p>
                </main><script>top.postMessage('nested-delivery-ready', '*')</script>''')
        elif self.path == "/actions":
            self.wfile.write(b'''<title>PageAgent action sequence</title>
              <body style="min-width:2200px; min-height:2200px"><main>
              <label>Fixture name <input oninput="if (this.value === 'Hydra') typed.textContent = 'Name entered'"></label>
              <label>Fixture choice <select>
                <option value="">Choose</option><option value="ready">Ready</option></select></label>
              <button onclick="if (prompt('PageAgent fixture prompt') === 'Approved' && !confirm('PageAgent fixture confirmation')) result.textContent = 'Action sequence verified'">Open fixture dialog</button>
              <p id="typed"></p><p id="result"></p><p id="vertical"></p><p id="horizontal"></p>
              <script>addEventListener('scroll', () => {
                if (scrollY >= 75) vertical.textContent = 'Scrolled vertically';
                if (scrollX >= 75) horizontal.textContent = 'Scrolled horizontally';
              });</script></main>''')
        elif self.path == "/interrupt":
            self.wfile.write(b'''<title>PageAgent interrupted plan</title><main>
              <button onclick="stale.textContent = 'Stale action executed'">Confirm PageAgent fixture</button>
              <p id="stale">Stale action untouched</p><p id="interrupted"></p>
              <script>fetch('/trigger-dialog').then(response => {
                if (response.ok && prompt('Interrupt PageAgent planning') === 'Resume') interrupted.textContent = 'Interrupted dialog handled';
              });</script></main>''')
        elif self.path.split("?", 1)[0] == "/work":
            self.wfile.write(b"""<title>PageAgent work</title><main>
                <button onclick="if (event.isTrusted) receipt.textContent = 'Fixture action confirmed. Trusted clicks: ' + (++receipt.dataset.clicks)">Confirm PageAgent fixture</button>
                <output id="receipt" data-clicks="0">Waiting for PageAgent</output></main>""")
        else:
            self.wfile.write(b"<title>User's other tab</title><main>Untouched user tab</main>")

    def log_message(self, _format, *args):
        pass


class PageAgentModel(MockModel):
    def form_action(self, page):
        if "Confirmation code ZG-8242" in page:
            check("Submitted the observed form." in page, "PageAgent lost the native submission receipt")
            return {"done": {"text": "Verified form confirmation ZG-8242"}}
        if "Navigation was blocked by Browser permissions" in page:
            check("The Browser started the form submission." in page, "PageAgent did not distinguish the sent form from the denied redirect")
            return {"done": {"success": False, "text": "The confirmation destination was denied"}}
        if "Item entered" in page:
            button = re.search(r"\[(\d+)\] Submit fixture request", page)
            check(button, f"The PageAgent observation omitted the observed submit control: {page}")
            return {"click_element_by_index": {"index": int(button[1])}}
        field = re.search(r"\[(\d+)\] Item name", page)
        check(field, f"The PageAgent observation omitted the form field: {page}")
        self.server.planning.set()
        check(self.server.continue_planning.wait(25), "The form fixture did not release its model response")
        return {"input_text": {"index": int(field[1]), "text": "blue planner"}}

    def iframe_action(self, page):
        def index(label):
            found = re.search(rf'^\s*\[(\d+)\][^\n]*{re.escape(label)}', page, re.M)
            check(found, f"The PageAgent observation omitted {label}: {page}")
            return int(found[1])

        if "Trusted iframe action confirmed" in page:
            check("Frame name entered" in page and "Frame method selected" in page, "The replacement form did not receive input")
            return {"done": {"text": "Completed the iframe form and trusted click"}}
        if "Original shipping action" in page:
            self.server.old_frame_index = index("Original shipping action")
            self.server.planning.set()
            check(self.server.continue_planning.wait(25), "The iframe fixture did not release its model response")
            return {"click_element_by_index": {"index": self.server.old_frame_index}}
        check("reference expired" in page.lower() or "browser index expired" in page.lower(),
              f"The replaced iframe control did not expire: {page}")
        if "Frame name entered" not in page:
            return {"input_text": {"index": index("Frame recipient"), "text": "Hydra"}}
        if "Frame method selected" not in page:
            return {"select_dropdown_option": {"index": index("Frame method"), "text": "Express"}}
        if "Nested delivery area scrolled" not in page:
            return {"scroll": {"index": index("Nested delivery scroll area"), "pixels": 100}}
        return {"click_element_by_index": {"index": index("Confirm nested delivery")}}

    def follow_action(self, page):
        if "Destination action verified" in page:
            return {"done": {"success": True, "text": "Opened the link and completed the destination"}}
        if "Navigation was blocked by Browser permissions" in page:
            return {"done": {"success": False, "text": "The destination was denied"}}
        link = re.search(r"\[(\d+)\] Open next fixture page", page)
        if link:
            check("Opened the observed link." not in page, f"PageAgent did not leave the source page: {page}")
            self.server.old_index = int(link[1])
            self.server.planning.set()
            check(self.server.continue_planning.wait(25), "The link fixture did not release its model response")
            return {"open_link_by_index": {"index": self.server.old_index}}
        check("Opened the observed link." in page, f"The navigation result was lost: {page}")
        if not self.server.checked_old_index:
            self.server.checked_old_index = True
            return {"click_element_by_index": {"index": self.server.old_index}}
        check("The Browser index expired." in page, f"The source ref did not expire: {page}")
        button = re.search(r"\[(\d+)\] Complete on destination", page)
        check(button, f"No destination control was observed: {page}")
        return {"click_element_by_index": {"index": int(button[1])}}

    def script_click_action(self, page):
        if "Report code JT-4316" in page:
            check("The click opened a new document." in page, "PageAgent lost the click navigation result")
            return {"done": {"text": "Verified report JT-4316"}}
        if "Navigation was blocked by Browser permissions" in page:
            return {"done": {"success": False, "text": "The report destination was denied"}}
        button = re.search(r"\[(\d+)\] Open report", page)
        check(button, f"PageAgent did not observe the report button: {page}")
        self.server.planning.set()
        check(self.server.continue_planning.wait(25), "The script-click fixture did not release its response")
        return {"click_element_by_index": {"index": int(button[1])}}

    def sequence_action(self, page, schema):
        def control(label):
            target = re.search(rf"\[(\d+)\]\s+{label}", page)
            check(target, f"The CEF observation did not expose {label}: {page}")
            return int(target[1])

        if "JavaScript prompt dialog" in page:
            check(schema == {"done", "handle_dialog"}, f"The prompt exposed unexpected actions: {schema}")
            check("PageAgent fixture prompt" in page, "The model did not receive the prompt message")
            return {"handle_dialog": {"accept": True, "prompt_text": "Approved"}}
        if "JavaScript confirm dialog" in page:
            check(schema == {"done", "handle_dialog"}, f"The confirmation exposed unexpected actions: {schema}")
            check("PageAgent fixture confirmation" in page, "The model did not receive the confirmation message")
            return {"handle_dialog": {"accept": False}}
        check("handle_dialog" not in schema, "The model could respond to a dialog that was not open")
        if "Action sequence verified" in page:
            return {"done": {"success": True, "text": "CEF PageAgent verified the action sequence"}}
        if "Waited for the Browser." not in page:
            check("Expected a Browser wait duration" not in page, "CEF rejected the PageAgent's fractional wait")
            time.sleep(2.7)
            self.server.wait_reply_at = time.monotonic()
            return {"wait": {"seconds": 2.5}}
        if self.server.wait_reply_at is not None:
            elapsed = time.monotonic() - self.server.wait_reply_at
            self.server.wait_reply_at = None
            check(elapsed < 1.9, f"PageAgent repeated the elapsed wait ({elapsed:.2f}s)")
            print(f"PageAgent resumed {elapsed:.2f}s after its delayed model reply", flush=True)
        if "Scrolled vertically" not in page:
            return {"scroll": {"pixels": 120}}
        if "Scrolled horizontally" not in page:
            return {"scroll_horizontally": {"pixels": 120}}
        if "Name entered" not in page:
            return {"input_text": {"index": control("Fixture name"), "text": "Hydra"}}
        if "Ready [selected]" not in page:
            return {"select_dropdown_option": {"index": control("Fixture choice"), "text": "Ready"}}
        self.server.planning.set()
        check(self.server.continue_planning.wait(25), "The dialog fixture did not release its model response")
        return {"click_element_by_index": {"index": control("Open fixture dialog")}}

    def decide(self, body):
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        messages = body["messages"]
        if not tools:
            return None, "PageAgent fixture"
        if tools == {"AgentOutput"}:
            self.server.model_calls.append((body["model"], body.get("reasoning_effort"), body.get("thinking", {}).get("type")))
            page = "\n".join(message["content"] for message in messages if message["role"] == "user")
            if "/work?provider-json" in page and "Fixture action confirmed" in page:
                args = {"action": {"done": {"text": "CEF PageAgent verified the JSON response"}}}
                return None, json.dumps({"name": "AgentOutput", "arguments": args})
            if ("/work?provider-correction" in page and "Fixture action confirmed" in page
                    and "Your last reply was rejected" not in page):
                return None, "The fixture action succeeded."
            if "/follow" in page:
                return ("AgentOutput", {"action": self.follow_action(page)}), None
            if "/click-start" in page or "/click-destination" in page:
                return ("AgentOutput", {"action": self.script_click_action(page)}), None
            if "/form-work" in page or "/form-destination" in page:
                return ("AgentOutput", {"action": self.form_action(page)}), None
            if "/frame-work" in page:
                return ("AgentOutput", {"action": self.iframe_action(page)}), None
            if "/actions" in page:
                variants = body["tools"][0]["function"]["parameters"]["properties"]["action"]["oneOf"]
                schema = {name for variant in variants for name in variant["required"]}
                return ("AgentOutput", {"action": self.sequence_action(page, schema)}), None
            if "/interrupt" in page:
                if "JavaScript prompt dialog" in page:
                    check("Interrupt PageAgent planning" in page, "The in-flight plan received an unrelated prompt")
                    return ("AgentOutput", {"action": {"handle_dialog": {"accept": True, "prompt_text": "Resume"}}}), None
                if "Interrupted dialog handled" in page:
                    check("Stale action untouched" in page, "The superseded plan clicked the page")
                    return ("AgentOutput", {"action": {"done": {"success": True, "text": "Verified the interrupting dialog"}}}), None
            if "Fixture action confirmed" in page:
                return ("AgentOutput", {"action": {"done": {"success": True, "text": "CEF PageAgent verified the click"}}}), None
            target = re.search(r"\[(\d+)\]\s+Confirm PageAgent fixture", page)
            check(target, f"The upstream model did not receive an observed button: {page[-1800:]}")
            self.server.planning.set()
            check(self.server.continue_planning.wait(25), "The PageAgent fixture did not release its model response")
            if "/interrupt" in page:
                self.server.stale_reply.set()
            action = {"click_element_by_index": {"index": int(target[1])}}
            if "/work?provider-json" in page:
                return None, "```json\n" + json.dumps({"action": action}) + "\n```"
            if "/work?provider-correction" in page:
                return ("AgentOutput", {"action": {"click_element_by_index": int(target[1])}}), None
            if "/work?provider-ambiguous" in page:
                return None, json.dumps({"action": {**action, "done": {"text": "Ambiguous response"}}})
            return ("AgentOutput", {"action": action}), None

        turns = [(index, match.groups()) for index, message in enumerate(messages) if message["role"] == "user"
                 if (match := re.search(r"PageAgent fixture (start|status|latest|stop|verify) (\d+)(?: (completed|stopped|replaced|idle|sequence|interrupt|denied|error|follow|frames|form-denied|form|script-denied|script))?", message["content"]))]
        check(turns, "Couldn't find the Hydra request for PageAgent")
        index, (action, tab_id, status) = turns[-1]
        results = [message["content"] for message in messages[index + 1:] if message["role"] == "tool"]
        if not results:
            args = {} if action == "latest" else {"tab_id": int(tab_id)}
            if action == "start":
                goals = {"sequence": "Complete the fixture actions and respond to its two dialogs.",
                         "follow": "Follow the observed link and complete the action on the destination.",
                         "form": "Submit the office form once and verify its confirmation code.",
                         "script": "Click Open report once and verify the report code on the destination.",
                         "frames": "Fill and confirm the delivery form in its nested browser frames."}
                args["task"] = goals.get(status, "Click the button Confirm PageAgent fixture and verify its response.")
            if action == "verify":
                return ("browser_state", args), None
            method = {"start": "run", "latest": "status"}.get(action, action)
            return (f"browser_page_agent_{method}", args), None
        if action == "status" and status is None:
            self.server.status_reply = results[-1]
            return None, "Read PageAgent status."
        if action == "verify":
            expected = {"completed": "Fixture action confirmed", "stopped": "Waiting for PageAgent",
                        "replaced": "New document loaded", "sequence": "Action sequence verified",
                        "interrupt": "Interrupted dialog handled", "follow": "Destination action verified",
                        "denied": "Open next fixture page", "frames": "Trusted iframe action confirmed",
                        "form": "Confirmation code ZG-8242", "form-denied": "Submit fixture request",
                        "script": "Report code JT-4316", "script-denied": "Open report"}[status]
            check(expected in results[-1], f"The target Browser page did not contain {expected}: {results[-1]}")
            if status == "completed":
                check("Trusted clicks: 1" in results[-1], "PageAgent repeated the trusted click")
            if status == "interrupt":
                check("Stale action untouched" in results[-1], "The late model response still clicked")
            return None, "Verified the assigned Browser page."
        expected = {"start": "Started the CEF PageAgent task.", "stop": "Stopped the CEF PageAgent task."}.get(
            action, f"PageAgent status: {status}."
        )
        check(expected in results[-1], f"The PageAgent {action} tool reported {results[-1]}")
        if status == "idle":
            check(results[-1] == expected, f"The idle report attached a different task or tab: {results[-1]}")
        else:
            check(results[-1].endswith(f"\nPageAgent tab: [{tab_id}]") and "Snapshot tab:" not in results[-1]
                  and "readiness timed out" not in results[-1], f"The PageAgent report used unrelated page state: {results[-1]}")
        return None, expected


def await_release(page, address):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if not page.request("status", url=address)["running"]:
            return
        time.sleep(.1)
    raise TimeoutError("PageAgent retained the CEF tab")


def main(frames_only=False):
    with serving(Fixture) as site, serving(Fixture) as redirect, serving(PageAgentModel) as model:
        model.errors, model.pause_action = [], False
        model.wait_reply_at = None
        model.model_calls = []
        model.checked_old_index = False
        redirect.visits = 0
        redirect.frame_visits = 0
        site.follow_destination = origin(redirect) + "/follow-destination"
        site.form_destination = origin(redirect) + "/form-destination"
        site.click_destination = origin(redirect) + "/click-destination"
        site.clicks = 0
        site.replace_document = Event()
        site.submissions = []
        site.frame_origin = origin(redirect)
        site.replace_frame, site.frame_replaced = Event(), Event()
        model.planning, model.continue_planning = Event(), Event()
        site.trigger_dialog, model.stale_reply = Event(), Event()
        address, user = origin(site) + "/work", origin(site) + "/user"
        with patch.dict(environ, HYDRA_CEF_LAB_FIXTURE_REDIRECT_ORIGIN=origin(redirect)), \
                desktop("cef-memory", origin(site), False, origin(model)) as page:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            parent = session(api)
            api.call("session.selectModel", sessionId=parent, model=PARENT_MODEL,
                     provider="deepseek-official", reasoningEffort="off")
            tab_id = page.request("navigate", url=address)["tabId"]

            def start(mode=""):
                model.planning.clear()
                model.continue_planning.clear()
                turn(api, parent, f"PageAgent fixture start {tab_id}{mode}", "Started the CEF PageAgent task.", model.errors)
                if not model.planning.wait(10):
                    turn(api, parent, f"PageAgent fixture status {tab_id}", "Read PageAgent status.", model.errors)
                    raise ValueError(f"The Rust PageAgent did not start planning: {model.status_reply}")

            def exercise_frames():
                nonlocal address, tab_id
                address = origin(site) + "/frame-work"
                tab_id = page.request("navigate", url=address)["tabId"]
                start(" frames")
                selected = page.request("navigate", url=user)["tabId"]
                check(selected != tab_id, "The user did not open a separate tab")
                site.replace_frame.set()
                check(site.frame_replaced.wait(8),
                      f"The cross-origin iframe did not become ready (document requests: {redirect.frame_visits})")
                model.continue_planning.set()
                await_release(page, address)
                turn(api, parent, f"PageAgent fixture status {tab_id} completed", "PageAgent status: completed.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} frames", "Verified the assigned Browser page.", model.errors)
                trace = [entry["data"] for entry in api.load_events("session.history", sessionId=parent)
                         if entry["type"] == "browser/page-agent-request" and "/frame-work" in repr(entry["data"]["messages"])]
                check(trace and all(entry["tabId"] == tab_id for entry in trace)
                      and any("Trusted iframe action confirmed" in repr(entry["messages"]) for entry in trace),
                      "The owning session did not log the iframe observations")
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                      "Iframe operations changed the user's page")

            try:
                if frames_only:
                    exercise_frames()
                    print("CEF PageAgent verified iframe input, stale indexes, a nested click, and tab isolation")
                    return
                start()
                user_id = page.request("navigate", url=user)["tabId"]
                check(user_id != tab_id and page.request("status", url=address)["tabId"] == tab_id,
                      "Opening a user tab changed the PageAgent assignment")
                next_model = "deepseek-v4-pro"
                api.call("session.selectModel", sessionId=parent, model=next_model,
                         provider="deepseek-official", reasoningEffort="high")
                turn(api, parent, f"PageAgent fixture status {tab_id}", "Read PageAgent status.", model.errors)
                check(model.status_reply == f"PageAgent status: running.\nPageAgent tab: [{tab_id}]", model.status_reply)
                model.continue_planning.set()
                await_release(page, address)
                turn(api, parent, f"PageAgent fixture status {tab_id} completed", "PageAgent status: completed.", model.errors)
                turn(api, parent, f"PageAgent fixture latest {tab_id} completed", "PageAgent status: completed.", model.errors)
                turn(api, parent, f"PageAgent fixture status {user_id} idle", "PageAgent status: idle.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} completed", "Verified the assigned Browser page.", model.errors)
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                      "PageAgent changed the visible user tab")
                trace = [event["data"] for event in api.load_events("session.history", sessionId=parent)
                         if event["type"] == "browser/page-agent-request"]
                check(len(trace) == 2 and all(entry["tabId"] == tab_id for entry in trace), "Missing scoped model input log")
                check(any("Fixture action confirmed" in repr(entry["messages"]) for entry in trace), "The observed result was not logged")
                check(all((entry["provider"], entry["model"], entry.get("reasoningEffort")) ==
                          ("deepseek-official", PARENT_MODEL, "off") for entry in trace), "PageAgent routing changed during the task")
                check(model.model_calls == [(PARENT_MODEL, None, "disabled")] * 2,
                      f"The provider received a changed route or effort: {model.model_calls}")

                for case, status, verified in (("json", "completed", "completed"),
                                               ("correction", "completed", "completed"),
                                               ("ambiguous", "error", "stopped")):
                    address = origin(site) + f"/work?provider-{case}"
                    tab_id = page.request("navigate", url=address)["tabId"]
                    start()
                    user_id = page.request("navigate", url=user)["tabId"]
                    check(user_id != tab_id, "The user's page replaced the assigned provider fixture")
                    model.continue_planning.set()
                    await_release(page, address)
                    turn(api, parent, f"PageAgent fixture status {tab_id} {status}", f"PageAgent status: {status}.", model.errors)
                    turn(api, parent, f"PageAgent fixture verify {tab_id} {verified}", "Verified the assigned Browser page.", model.errors)
                    check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                          "The provider response changed the visible user tab")
                check(model.model_calls[2:] == [(next_model, "high", "enabled")] * 7,
                      f"New runs did not use the newly selected model and effort: {model.model_calls[2:]}")

                address = origin(site) + "/work?stop"
                tab_id = page.request("navigate", url=address)["tabId"]
                start()
                turn(api, parent, f"PageAgent fixture stop {tab_id}", "Stopped the CEF PageAgent task.", model.errors)
                await_release(page, address)
                model.continue_planning.set()
                turn(api, parent, f"PageAgent fixture status {tab_id} stopped", "PageAgent status: stopped.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} stopped", "Verified the assigned Browser page.", model.errors)

                start()
                page.request("takeover", url=address)
                await_release(page, address)
                model.continue_planning.set()
                turn(api, parent, f"PageAgent fixture status {tab_id} stopped", "PageAgent status: stopped.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} stopped", "Verified the assigned Browser page.", model.errors)

                address = origin(site) + "/work?replace"
                tab_id = page.request("navigate", url=address)["tabId"]
                start()
                site.replace_document.set()
                await_release(page, address)
                model.continue_planning.set()
                turn(api, parent, f"PageAgent fixture status {tab_id} stopped", "PageAgent status: stopped.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} replaced", "Verified the assigned Browser page.", model.errors)
                page.request("takeover", url=origin(site) + "/destination")
                other = session(api)
                turn(api, other, f"PageAgent fixture status {tab_id} idle", "PageAgent status: idle.", model.errors)
                check(not any(event["type"] == "browser/page-agent-request"
                              for event in api.load_events("session.history", sessionId=other)),
                      "Another Hydra session received PageAgent model inputs")

                address = origin(site) + "/actions"
                tab_id = page.request("navigate", url=address)["tabId"]
                start(" sequence")
                user_id = page.request("navigate", url=user)["tabId"]
                check(user_id != tab_id, "The user's page replaced the assigned action sequence")
                model.continue_planning.set()
                await_release(page, address)
                turn(api, parent, f"PageAgent fixture status {tab_id} completed", "PageAgent status: completed.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} sequence", "Verified the assigned Browser page.", model.errors)
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                      "The PageAgent dialog task changed the user's page")

                address = origin(site) + "/interrupt"
                tab_id = page.request("navigate", url=address)["tabId"]
                start()
                site.trigger_dialog.set()
                await_release(page, address)
                turn(api, parent, f"PageAgent fixture status {tab_id} completed", "PageAgent status: completed.", model.errors)
                model.continue_planning.set()
                check(model.stale_reply.wait(4), "The fixture did not return the superseded response")
                turn(api, parent, f"PageAgent fixture verify {tab_id} interrupt", "Verified the assigned Browser page.", model.errors)

                address = origin(site) + "/follow"
                tab_id = page.request("navigate", url=address)["tabId"]
                start(" follow")
                user_id = page.request("navigate", url=user)["tabId"]
                check(user_id != tab_id, "The user page replaced the assigned link page")
                model.continue_planning.set()
                await_release(page, address)
                turn(api, parent, f"PageAgent fixture status {tab_id} completed", "PageAgent status: completed.", model.errors)
                turn(api, parent, f"PageAgent fixture verify {tab_id} follow", "Verified the assigned Browser page.", model.errors)
                check(page.request("evaluate", url=user, source="document.querySelector('main').textContent") == "Untouched user tab",
                      "Following a link changed the user's separate tab")

                for mode, selected, outcome, status, verified in (
                    ("follow", "Cancel", "denied", "error", "denied"),
                    ("follow", "Allow once", "allowed-once", "completed", "follow"),
                    ("form", "Cancel", "denied", "error", "form-denied"),
                    ("form", "Allow once", "allowed-once", "completed", "form"),
                    ("form-get", "Allow once", "allowed-once", "completed", "form"),
                    ("script", "Cancel", "denied", "error", "script-denied"),
                    ("script", "Allow once", "allowed-once", "completed", "script"),
                ):
                    page.request("takeover", url=address)
                    address = origin(site) + {"follow": "/follow", "form": "/form-work",
                                              "form-get": "/form-work?get", "script": "/click-start"}[mode]
                    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "ask"}})
                    tab_id = page.request("navigate", url=address)["tabId"]
                    visits = redirect.visits
                    submissions = len(site.submissions)
                    clicks = site.clicks
                    model.checked_old_index = False
                    with mux(api) as approvals, ThreadPoolExecutor(max_workers=1) as pool:
                        pending = pool.submit(start, " form" if mode == "form-get" else f" {mode}")
                        request = event(approvals, "approval/requested", parent)
                        check(request["payload"]["toolName"] == "browser_page_agent_run", "Unexpected PageAgent approval")
                        answer(api, request, parent, "allowed-once")
                        pending.result()
                        if mode == "script":
                            check(page.request("navigate", url=user)["tabId"] != tab_id,
                                  "Opening a user tab replaced the PageAgent script fixture")
                        model.continue_planning.set()
                        permission = event(approvals, "question/requested", parent)
                        item, = permission["payload"]["questions"]
                        check(item["id"] == "page-agent-navigation" and origin(redirect) in item["question"]
                              and f"tab {tab_id}" in item["question"], "Wrong redirect approval")
                        check(redirect.visits == visits, "The redirect loaded before approval")
                        respond(api, permission, {"sessionId": other, "answer": {"answers": [
                            {"id": item["id"], "selected": ["Allow once"]}]}}, False)
                        respond(api, permission, {"sessionId": parent, "answer": {"answers": [
                            {"id": item["id"], "selected": [selected]}]}}, True)
                    await_release(page, address)
                    check(redirect.visits == visits + (outcome == "allowed-once"), "Unexpected destination visit")
                    if mode in ("form", "form-get"):
                        check(site.submissions[submissions:] == [b"item=blue+planner"],
                              f"PageAgent sent a duplicate or altered form submission: {site.submissions[submissions:]}")
                    if mode == "script":
                        check(site.clicks == clicks + 1, "PageAgent retried the scripted navigation")
                    decisions = [e["data"] for e in api.load_events("session.history", sessionId=parent)
                                 if e["type"] == "browser/page-agent-navigation"]
                    check(decisions[-1:] == [{"tabId": tab_id, "origin": origin(redirect), "outcome": outcome}],
                          "The owning session did not record its decision")
                    api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
                    turn(api, parent, f"PageAgent fixture status {tab_id} {status}", f"PageAgent status: {status}.", model.errors)
                    turn(api, parent, f"PageAgent fixture verify {tab_id} {verified}", "Verified the assigned Browser page.", model.errors)
                exercise_frames()
            finally:
                site.trigger_dialog.set()
                site.replace_document.set()
                site.replace_frame.set()
                model.continue_planning.set()
    print("CEF PageAgent verified pinned model and effort, structured and JSON-only replies, input, dialogs, and navigation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frames-only", action="store_true")
    main(parser.parse_args().frames_only)
