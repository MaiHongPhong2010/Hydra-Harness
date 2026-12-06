"""Exercise scoped search, ref freshness and evidence on real Windows CEF tabs."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from threading import Event
from unittest.mock import patch
import json
import os
import re

from bench import desktop
from context_smoke import PARENT_MODEL, check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel, control


TARGET = "Finalize invoice ZX-518"
RECEIPT = "Invoice ZX-518 finalized by trusted click"
REVISED = "Invoice ZX-518 reopened"
REOPEN = "Reopen invoice ZX-518"
PASSAGE = "Invoice source passage"
REPLACE_PASSAGE = "Replace invoice source passage"
SECRET_TEXT = "fixture-selection-secret"
PASSWORD = "fixture-hidden-password"


class FindFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/replace":
            self.send_response(204 if self.server.replace.wait(15) else 408)
            self.end_headers()
            return
        if self.path in ("/long", "/embedded"):
            rows = "".join(f"<p>Unrelated fixture row {index}</p>" for index in range(1_250))
            content = f'''<!doctype html><title>Long invoice fixture</title><main>{rows}
              <section aria-label="Invoice actions"><button id="target">{TARGET}</button>
              <button id="reopen">{REOPEN}</button><output aria-label="Invoice result">Waiting</output></section></main>
              <script>
              document.querySelector('section').addEventListener('click', event => {{
                if (event.target.id === 'target') document.querySelector('output').textContent =
                  event.isTrusted ? '{RECEIPT}' : 'Unexpected synthetic click';
                if (event.target.id === 'reopen') document.querySelector('output').textContent = '{REVISED}';
              }});
              if (location.pathname === '/long') fetch('/replace').then(async response => {{
                if (!response.ok) return;
                const node = document.getElementById('target');
                node.replaceWith(node.cloneNode(true));
                await fetch('/replaced', {{method:'POST'}});
              }});
              </script>'''
        elif self.path == "/wrapper":
            content = f'''<!doctype html><title>Invoice wrapper</title><main>
              <p>Invoice ZX-518 belongs to the wrapper</p>
              <iframe title="Invoice frame" src="{self.server.frame_url}" width="440" height="360"></iframe></main>'''
        elif self.path == "/user-search":
            content = "<!doctype html><title>User search fixture</title><main><output>User tab untouched</output></main>"
        elif self.path in ("/selection-wrapper", "/selection-frame"):
            main = self.path == "/selection-wrapper"
            source = "Main passage" if main else "Frame passage"
            iframe = f'<iframe title="Selection source" src="{self.server.selection_url}"></iframe>' if main else ''
            content = f'''<!doctype html><title>{source}</title><main>
              <p id="passage">{PASSAGE}: {source}. api_key={SECRET_TEXT} {"Details follow. " * 20} Final receipt code 512. {"Extra line. " * 120}</p>
              <button onclick="const line = document.querySelector('#passage'); line.replaceWith(line.cloneNode(true))">{REPLACE_PASSAGE}</button>
              <input aria-label="Public reference" value="Edited example 510">
              <input aria-label="Protected field" type="password" value="{PASSWORD}">
              {iframe}</main>'''
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(content.encode())

    def do_POST(self):
        if self.path != "/replaced":
            self.send_error(404)
            return
        self.server.replaced.set()
        self.send_response(204)
        self.end_headers()

    def log_message(self, _format, *args):
        pass


class FindModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        users = [message["content"] for message in messages if message["role"] == "user"]
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if "browser_task" in tools:
            request = next((index, message["content"]) for index, message in reversed(list(enumerate(messages)))
                           if message["role"] == "user" and message["content"].startswith("Find case "))
            step, prompt = request
            mode, target = re.fullmatch(r"Find case (\w+) tab (\d+)", prompt).groups()
            results = [message["content"] for message in messages[step + 1:] if message["role"] == "tool"]
            if not results:
                args = {"goal": f"Search fixture mode {mode}"}
                if int(target):
                    args["tabId"] = int(target)
                return ("browser_task", args), None
            result = json.loads(results[-1])
            check(result["status"] == "completed", f"Find task did not complete: {result}")
            if mode in ("main", "recall"):
                check(any(RECEIPT in entry["excerpt"] for entry in result["evidence"]), "The parent did not get reverified search evidence")
            if mode == "stale":
                check(any(REVISED in entry["excerpt"] for entry in result["evidence"]), "The parent did not get refreshed evidence")
            return None, result["summary"]
        if not tools:
            return None, "Scoped search fixture"
        check(tools == {"browser_tab", "structured_output"}, "The child received unrelated tools")
        goal = next(match for text in users
                    if (match := re.fullmatch(r"Search fixture mode (\w+)\n\nAssigned Browser tab: \[(\d+)\]\.", text)))
        mode, tab = goal.groups()
        if mode == "main":
            check(body["model"] == PARENT_MODEL and body.get("reasoning_effort") == "max",
                  "The child request lost the initiating conversation's model or explicit effort")
        results = [message["content"] for message in messages if message["role"] == "tool"]
        if not results:
            if mode == "recall":
                return ("browser_tab", {"operation": "find", "query": "Unrelated fixture row 301"}), None
            if mode == "stale":
                return ("browser_tab", {"operation": "find", "query": "zx-518"}), None
            return ("browser_tab", {"operation": "observe"}), None
        try:
            if mode in ("recall", "stale"):
                return self.recall(results, int(tab), stale=mode == "stale")
            return {"main": self.main_document, "frame": self.iframe, "selection": self.selection}[mode](results, int(tab))
        except (KeyError, IndexError, StopIteration, ValueError) as error:
            raise ValueError(f"{mode} search step {len(results)}: {error}. Result: {results[-1][:430]}") from error

    def main_document(self, results, tab):
        step = len(results)
        search = ("browser_tab", {"operation": "find", "query": "zx-518"}), None
        if step == 1:
            check(json.loads(results[0])["truncated"] and TARGET not in results[0], "The target was present in the bounded default observation")
            return search
        if step == 2:
            page = json.loads(results[-1])
            check(page["tabId"] == tab and page["matches"] >= 1 and not page["truncated"], "Search missed the target beyond the observation limit")
            check("Unrelated fixture row" not in results[-1] and len(results[-1]) < len(results[0]) / 2,
                  "The search exposed the long unrelated page to the model")
            self.server.observation_sizes = (len(results[0]), len(results[1]))
            ref = control(page, TARGET)
            self.server.ready.set()
            check(self.server.release.wait(15), "The fixture did not replace the matched node")
            return ("browser_tab", {"operation": "click", "ref": ref}), None
        if step == 3:
            check("reference expired" in results[-1], "A matched node was replaced without invalidating its ref")
            return search
        if step == 4:
            ref = control(json.loads(results[-1]), TARGET)
            check(ref != control(json.loads(results[1]), TARGET), "The replacement reused the expired ref")
            return ("browser_tab", {"operation": "click", "ref": ref}), None
        if step == 5:
            page = json.loads(results[-1])
            check(RECEIPT in results[-1] and "Unrelated fixture row" not in results[-1],
                  "A fresh search ref did not click the offscreen target or retain the search projection")
            region = next(region["key"] for region in page["regions"] if any(RECEIPT in item["text"] for item in region["text"]))
            return ("browser_tab", {"operation": "evidence", "region": region}), None
        if step == 6:
            return ("browser_tab", {"operation": "observe"}), None
        check("matches" not in json.loads(results[-1]), "An ordinary observation did not leave the search scope")
        return ("structured_output", {"status": "completed", "summary": "Found and finalized the invoice",
                                     "evidenceIds": [json.loads(results[5])["id"]]}), None

    def iframe(self, results, tab):
        step = len(results)
        if step == 1:
            return ("browser_tab", {"operation": "find", "query": TARGET}), None
        if step == 2:
            check(json.loads(results[-1])["matches"] == 0, "A main-document search entered the iframe")
            return ("browser_tab", {"operation": "observe"}), None
        if step == 3:
            return ("browser_tab", {"operation": "inspect_frame", "ref": control(json.loads(results[-1]), "Invoice frame")}), None
        frame = json.loads(results[3])["frame"]
        if step == 4:
            return ("browser_tab", {"operation": "find", "frame": frame, "regex": "["}), None
        if step == 5:
            check("regular expression" in results[-1].lower(), "Invalid regex did not return a structured error")
            return ("browser_tab", {"operation": "find", "frame": frame, "regex": r"/invoice ZX-\d+/i"}), None
        if step == 6:
            page = json.loads(results[-1])
            check(page["tabId"] == tab and page["frame"] == frame and page["matches"] >= 1 and "belongs to the wrapper" not in results[-1],
                  "Iframe search reached another document")
            return ("browser_tab", {"operation": "click", "frame": frame, "ref": control(page, TARGET)}), None
        check(RECEIPT in results[-1], "The iframe search could not act on the discovered control")
        return ("structured_output", {"status": "completed", "summary": "Found the invoice inside the iframe", "evidenceIds": []}), None

    def recall(self, results, tab, stale):
        if len(results) == 1:
            page = json.loads(results[0])
            check(page["tabId"] == tab, "Recall searched the wrong tab")
            if stale:
                check(RECEIPT in results[0], "The original result was missing before editing")
                return ("browser_tab", {"operation": "click", "ref": control(page, REOPEN)}), None
            check("Unrelated fixture row 301" in results[0] and RECEIPT not in results[0],
                  "The current search did not exclude the saved result")
            return ("browser_tab", {"operation": "recall", "value": RECEIPT}), None
        if stale:
            if len(results) == 2:
                check(REVISED in results[-1], "The revision action did not change the scoped result")
                return ("browser_tab", {"operation": "find", "query": "Unrelated fixture row 301"}), None
            if len(results) == 3:
                return ("browser_tab", {"operation": "recall", "value": RECEIPT}), None
            recalled = json.loads(results[-1])
            check(len(recalled) == 1 and recalled[0].get("refreshed") is True and REVISED in recalled[0]["excerpt"],
                  "Recall did not return the revised result from the saved search")
            check(RECEIPT not in results[-1] and "steps" not in recalled[0] and "Unrelated fixture row" not in results[-1],
                  "Recall returned outdated evidence, old actions, or unrelated text")
            return ("structured_output", {"status": "completed", "summary": "Refreshed revised search evidence",
                                         "evidenceIds": [recalled[0]["id"]]}), None
        evidence = next(item for item in json.loads(results[-1]) if RECEIPT in item["excerpt"])
        return ("structured_output", {"status": "completed", "summary": "Recalled verified search evidence", "evidenceIds": [evidence["id"]]}), None

    def selection(self, results, tab):
        def ref(page):
            return next(item["selectionRef"] for region in page["regions"] for item in region["text"] if item.get("selectionRef"))

        def verify(raw, source, frame=None):
            selection = json.loads(raw)
            check(selection["tabId"] == tab and selection.get("frame") == frame and selection["action"]["success"],
                  "Selected text came from the wrong document")
            text = selection["selectedText"]
            check(text.startswith(f"{PASSAGE}: {source}.") and "Final receipt code 512" in text,
                  "Selection did not read past the accessibility preview")
            check(selection["truncated"] and len(text) == 1200 and "[redacted]" in text and SECRET_TEXT not in raw,
                  "The selection was not bounded and scrubbed")
            check("regions" not in selection, "Selection unnecessarily sent another page observation")

        step = len(results)
        if step == 1:
            check("selectionRef" not in results[0], "A general observation exposed non-actionable text refs")
            self.server.selection_ready.set()
            check(self.server.selection_release.wait(15), "The user did not open another tab")
            return ("browser_tab", {"operation": "find", "query": PASSAGE}), None
        search = json.loads(results[1])
        if step == 2:
            return ("browser_tab", {"operation": "click", "ref": ref(search)}), None
        if step == 3:
            check("Use this browser reference with select_text" in results[-1], "A text-only ref could click a page node")
            return ("browser_tab", {"operation": "select_text", "ref": ref(search)}), None
        if step == 4:
            verify(results[-1], "Main passage")
            return ("browser_tab", {"operation": "click", "ref": control(search, REPLACE_PASSAGE)}), None
        if step == 5:
            return ("browser_tab", {"operation": "select_text", "ref": ref(search)}), None
        if step == 6:
            check("reference expired" in results[-1], "The same-text replacement kept the old selection ref")
            return ("browser_tab", {"operation": "observe"}), None
        if step == 7:
            return ("browser_tab", {"operation": "inspect_frame", "ref": control(json.loads(results[-1]), "Selection source")}), None
        frame = json.loads(results[7])["frame"]
        if step == 8:
            return ("browser_tab", {"operation": "find", "frame": frame, "query": PASSAGE}), None
        if step == 9:
            return ("browser_tab", {"operation": "select_text", "frame": frame, "ref": ref(json.loads(results[-1]))}), None
        if step == 10:
            verify(results[-1], "Frame passage", frame)
            return ("browser_tab", {"operation": "observe", "frame": frame}), None
        if step == 11:
            return ("browser_tab", {"operation": "select_text", "frame": frame,
                                    "ref": control(json.loads(results[-1]), "Protected field")}), None
        if step == 12:
            protected = json.loads(results[-1])
            check(not protected["action"]["success"] and protected["selectedText"] == "" and PASSWORD not in results[-1],
                  "Selection read a password input")
            return ("browser_tab", {"operation": "select_text", "frame": frame,
                                    "ref": control(json.loads(results[10]), "Public reference")}), None
        check(json.loads(results[-1])["selectedText"] == "Edited example 510", "The editable control selection was incorrect")
        return ("structured_output", {"status": "completed", "summary": "Selected live passage and public field", "evidenceIds": []}), None


@patch.dict(os.environ, HYDRA_CEF_LAB_MODEL="")
def main():
    with serving(FindFixture) as site, serving(FindFixture, "127.0.0.2") as frame, serving(FindModel) as model:
        site.frame_url = origin(frame) + "/embedded"
        site.selection_url = origin(frame) + "/selection-frame"
        site.replace, site.replaced, model.ready, model.release = Event(), Event(), Event(), Event()
        model.selection_ready, model.selection_release = Event(), Event()
        model.errors, model.pause_action = [], False
        with desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            owner = session(api)
            api.call("session.selectModel", sessionId=owner, model=PARENT_MODEL, provider="deepseek-official", reasoningEffort="max")
            page.goto(origin(site) + "/long")
            pending = pool.submit(turn, api, owner, "Find case main tab 0", "Found and finalized the invoice", model.errors)
            try:
                check(model.ready.wait(15), f"The browser child did not find the target: {model.errors}")
                assigned = page.request("status")["tabId"]
                user_url = origin(site) + "/user-search"
                user_tab = page.request("navigate", url=user_url)
                check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                      "User navigation changed the search assignment")
                site.replace.set()
                check(site.replaced.wait(5), "The search target was not replaced")
            finally:
                model.release.set()
                site.replace.set()
            pending.result()
            turn(api, owner, f"Find case recall tab {assigned}", "Recalled verified search evidence", model.errors)
            turn(api, owner, f"Find case stale tab {assigned}", "Refreshed revised search evidence", model.errors)
            check(page.request("evaluate", url=user_url, source="document.querySelector('output').textContent") == "User tab untouched",
                  "The search action affected the visible user tab")
            page.goto(origin(site) + "/wrapper")
            turn(api, session(api), "Find case frame tab 0", "Found the invoice inside the iframe", model.errors)
            normal, focused = model.observation_sizes
            print(f"CEF scoped search, stale refs, iframe regex, and verified recall passed ({normal} default vs {focused} search characters)", flush=True)
            page.goto(origin(site) + "/selection-wrapper")
            pending = pool.submit(turn, api, owner, "Find case selection tab 0", "Selected live passage and public field", model.errors)
            try:
                check(model.selection_ready.wait(15), f"The child did not find the passage: {model.errors}")
                selected = page.request("status")["tabId"]
                check(page.request("navigate", url=user_url)["tabId"] != selected, "The user did not get a separate tab")
                page.request("evaluate", url=user_url, source="getSelection().selectAllChildren(document.querySelector('output'))")
            finally:
                model.selection_release.set()
            pending.result()
            check(page.request("evaluate", url=user_url, source="getSelection().toString()") == "User tab untouched",
                  "The child's selection affected the visible user tab")
            print("CEF scoped text selection, redaction, stale refs, and background iframe selection passed", flush=True)


if __name__ == "__main__":
    main()
