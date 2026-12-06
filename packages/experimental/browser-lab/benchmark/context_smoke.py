"""Exercise session and tool isolation through the Windows Desktop Host and CEF."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from ctypes import byref, wintypes, windll
from http.server import BaseHTTPRequestHandler
from threading import Event, Thread
from unittest.mock import patch
from urllib.parse import urljoin
import json
import os
import re
import time

from bench import HERE, LoopbackServer, desktop
from hydra_driver import Hydra
from smoke_agent import MockModel, control


PARENT_MODEL = "deepseek-v4-flash"
CHILD_MODEL = "deepseek-v4-pro"
LITERAL_SUFFIX = " using the label hydra-session:fixture-id"
DRAG_FIXTURE = """<section aria-label="Drag fixture">
    <div style="display:flex;gap:40px;padding:12px">
        <button draggable="true" id="drag-source">Packing crate</button>
        <button id="drag-destination">Delivery slot</button>
    </div>
    <button id="replace-delivery-slot">Replace delivery slot</button>
    <button id="replace-on-drag-enter">Replace delivery slot on drag enter</button>
    <output id="drag-receipt">Drag not started</output>
    </section><script>
    const dragReceipt = document.getElementById('drag-receipt');
    const replaceSlot = () => {
        const slot = document.getElementById('drag-destination');
        slot.replaceWith(slot.cloneNode(true));
    };
    document.getElementById('replace-delivery-slot').onclick = replaceSlot;
    document.getElementById('replace-on-drag-enter').onclick = () => {
        document.getElementById('drag-destination').addEventListener('dragenter', () => {
            replaceSlot();
            dragReceipt.textContent = 'Delivery slot replaced during drag';
        }, { once: true });
    };
    document.addEventListener('dragstart', event => {
        if (event.target.id !== 'drag-source') return;
        event.dataTransfer.setData('text/plain', 'packing-crate');
        dragReceipt.textContent = 'Drag started';
    });
    document.addEventListener('dragover', event => {
        if (event.target.id === 'drag-destination') event.preventDefault();
    });
    document.addEventListener('drop', event => {
        if (event.target.id !== 'drag-destination') return;
        event.preventDefault();
        if (event.isTrusted && event.dataTransfer.getData('text/plain') === 'packing-crate') {
            dragReceipt.textContent = 'Trusted drag reached delivery slot';
        }
    });
    </script>"""
WAIT_FIXTURE = """<section aria-label="Wait fixture">
    <button onclick="setTimeout(() => document.getElementById('wait-receipt').textContent = 'Assigned document ready', 900)">Start status update</button>
    <button onclick="setTimeout(() => alert('Wait interrupted by fixture dialog'), 900)">Schedule wait dialog</button>
    <output id="wait-receipt">Waiting for fixture update</output>
    </section>"""
SCROLL_FIXTURE = """<section aria-label="Scroll fixture">
    <div id="scroll-fixture" style="width:140px;height:60px;overflow:auto">
        <div style="width:500px;height:240px"><button id="scroll-target">Scrollable item</button></div>
    </div>
    <button id="replace-scroll-target">Replace scroll item</button>
    <output id="scroll-offset">Fixture scroll x0 y0</output>
    </section><script>
    const area = document.getElementById('scroll-fixture');
    let pointerMoved = false;
    document.addEventListener('pointermove', () => { pointerMoved = true; });
    area.addEventListener('scroll', () => {
        const input = pointerMoved ? 'with pointer input' : 'without pointer input';
        document.getElementById('scroll-offset').textContent = `Fixture scroll x${area.scrollLeft} y${area.scrollTop} ${input}`;
    });
    document.getElementById('replace-scroll-target').onclick = () => {
        const target = document.getElementById('scroll-target');
        target.replaceWith(target.cloneNode(true));
    };
    </script>"""


def check(condition, message):
    if not condition:
        raise ValueError(message)


def cursor_position():
    point = wintypes.POINT()
    check(windll.user32.GetCursorPos(byref(point)), "Could not read the Windows pointer")
    return point.x, point.y


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path in ("/scroll", "/scroll-outer", "/scroll-frame"):
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            content = {
                "/scroll": SCROLL_FIXTURE,
                "/scroll-outer": '<iframe title="Scroll wrapper" src="/scroll-frame"></iframe>',
                "/scroll-frame": f'<iframe title="Scroll document" src="{self.server.scroll_url}"></iframe>',
            }[self.path]
            self.wfile.write(f"<title>Scroll test</title><main>{content}</main>".encode())
            return
        if self.path == "/order-frame":
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(f'''<title>Order wrapper</title>
                <iframe title="Embedded order" src="{self.server.order_url}"
                  style="margin:4px 12px;border:3px solid;transform:rotate(1deg)"></iframe>'''.encode())
            return
        if self.path == "/amber-data":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.end_headers()
            self.wfile.write(b"CEF child fixture body")
            return
        label = {"/a": "Amber fixture", "/b": "Cobalt fixture", "/managed": "Managed fixture tab"}.get(self.path)
        if not label:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        actions = DRAG_FIXTURE + WAIT_FIXTURE if self.path == "/a" else ""
        form = """<form id="order">
            <label>Order name<input id="customer" value="Original name"></label>
            <label>Order size<select id="size"><option>Small</option><option>Large</option></select></label>
            <label>Order materials<select id="materials" multiple><option>Copper</option><option>Tin</option><option>Steel</option></select></label>
            <label>Order confirmed<input id="confirmed" type="checkbox"></label>
            <output id="receipt">Order is untouched</output>
            </form><script>
            document.querySelector('#order').oninput = () => {
                const selected = Array.from(materials.selectedOptions, option => option.label).join(',');
                if (customer.value === 'Cobalt customer' && size.value === 'Large' && selected === 'Copper,Tin' && confirmed.checked) {
                    document.querySelector('#receipt').textContent = 'Scoped order verified';
                } else document.querySelector('#receipt').textContent = 'Order partially edited';
            };
            </script>
            <button onclick="document.getElementById('order-frame-status').textContent = 'Order frame loading';
              const old = document.querySelector('#wrapper'); old.replaceWith(old.cloneNode())">Replace order iframe</button>
            <button onclick="document.body.insertAdjacentHTML('beforeend', '<div style=&quot;position:fixed;inset:0;z-index:10&quot;></div>')">Cover order iframe</button>
            <output id="order-frame-status">Order frame loading</output>
            <iframe id="wrapper" title="Order wrapper" src="/order-frame"
              onload="document.getElementById('order-frame-status').textContent = 'Order frame ready'"></iframe>""" if self.path == "/b" else ""
        self.wfile.write(f"""<title>{label}</title><main><h1>{label}</h1>
            <button onclick="this.closest('main').style.minHeight = '1400px';
              console.warn('Amber diagnostic'); fetch('/amber-data').then(response => response.text())">Fixture action</button>
            {form}{actions}</main>""".encode())

    def log_message(self, _format, *args):
        pass


class EmbeddedFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/scroll":
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(f"<title>Embedded scrollbar</title><main>{SCROLL_FIXTURE}</main>".encode())
            return
        if self.path != "/order":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(b"""<title>Embedded order</title><style>body {min-height:850px}</style><main><form>
            <button type="button" id="pointer">Pointer target</button><output id="pointerReceipt">Pointer waiting</output>
            <label>Keyboard target<input id="keyboard"></label><output id="keyReceipt">Keyboard waiting</output>
            <label>Embedded name<input id="name" value="Original recipient"></label>
            <label>Embedded parcel<select id="parcel"><option>Small</option><option>Large</option></select></label>
            <label>Embedded materials<select id="materials" multiple><option>Copper</option><option>Tin</option><option>Steel</option></select></label>
            <label>Embedded dialog<select onchange="alert('Review this order')"><option>Skip</option><option>Review</option></select></label>
            <output id="receipt">Embedded form is untouched</output>
            <output id="scrollReceipt">Scroll waiting</output>
            </form>""" + (DRAG_FIXTURE + WAIT_FIXTURE).encode() + b"""</main><script>
            window.addEventListener('scroll', () => {
                document.getElementById('scrollReceipt').textContent = window.scrollY > 0 ? 'Frame scrolled' : 'Scroll waiting';
            });
            const pointer = document.getElementById('pointer');
            const pointerReceipt = document.getElementById('pointerReceipt');
            pointer.addEventListener('pointermove', e => {
                if (pointerReceipt.textContent === 'Pointer waiting')
                    pointerReceipt.textContent = e.isTrusted ? 'Trusted pointer hovered' : 'Synthetic pointer hovered';
            });
            pointer.addEventListener('click', e => {
                pointerReceipt.textContent = e.isTrusted ? 'Trusted pointer clicked' : 'Synthetic pointer clicked';
            });
            const keyboard = document.getElementById('keyboard');
            keyboard.addEventListener('keydown', e => {
                if (e.key === 'Enter') {
                    e.preventDefault();
                    document.getElementById('keyReceipt').textContent = e.isTrusted && keyboard.value === 'Assigned frame input'
                        ? 'Trusted key received' : 'Incorrect key or value';
                }
            });
            keyboard.addEventListener('keyup', e => {
                if (e.isTrusted && e.key === '7' && e.code === 'Numpad7' && e.location === 3 && keyboard.value === 'Assigned frame input7') {
                    document.getElementById('keyReceipt').textContent = 'Trusted keypad key received';
                }
            });
            document.querySelector('form').oninput = () => {
                const name = document.querySelector('#name').value;
                const parcel = document.querySelector('#parcel').value;
                const selected = Array.from(document.querySelector('#materials').selectedOptions, option => option.label).join(',');
                document.querySelector('#receipt').textContent = name === 'Cobalt recipient' && parcel === 'Large' && selected === 'Copper,Tin'
                  ? 'Frame order verified' : 'Embedded form partially edited';
            };
        </script>""")

    def log_message(self, _format, *args):
        pass


class ContextModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        users = [message["content"] for message in messages if message["role"] == "user"]
        results = [message["content"] for message in messages if message["role"] == "tool"]
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if not tools:
            return None, "CEF session isolation"
        if "browser_task" in tools:
            check(body["model"] == PARENT_MODEL and "browser_tab" not in tools, "Wrong parent model or tools")
            check("CEF child fixture body" not in json.dumps(messages), "The parent received a browser child's raw tool result")
            tabs = [(index, match[1]) for index, message in enumerate(messages) if message["role"] == "user"
                    if (match := re.search(r"Manage fixture tabs at (http://\S+/managed)\b", message["content"]))]
            if tabs:
                index, address = tabs[-1]
                return self.manage_tabs(address, [message["content"] for message in messages[index + 1:] if message["role"] == "tool"])
            delegated = [(index, match) for index, message in enumerate(messages) if message["role"] == "user"
                         if (match := re.search(r"Private-\w+ (\w+) ([0-9]+)\b", message["content"]))]
            check(delegated, "Fixture task is missing from the parent request")
            task_index, task = delegated[-1]
            goal, target = task.groups()
            results = [message["content"] for message in messages[task_index + 1:] if message["role"] == "tool"]
            if goal == "Generic":
                if results:
                    check("Ordinary child denied" in results[-1], "Missing ordinary child result")
                    return None, "Ordinary child denied"
                return ("subagent", {"description": "Verify ordinary child", "prompt": "Ordinary child check",
                                     "run_in_background": False}), None
            if not results:
                suffix = LITERAL_SUFFIX if goal == "AmberAgain" else ""
                args = {"goal": f"Inspect {goal}{suffix}"}
                if int(target):
                    args["tabId"] = int(target)
                return ("browser_task", args), None
            result = json.loads(results[-1])
            check(result["status"] == "completed", f"Browser task {goal} did not complete: {result.get('blocker')}")
            if goal in ("CobaltFrame", "CobaltRecall"):
                check(any(item["url"] == self.server.order_url and "Frame order verified" in item["excerpt"]
                          for item in result["evidence"]), "Missing evidence for the actual iframe document")
            return None, result["summary"]

        if any("Ordinary child check" in text for text in users):
            check("browser_tab" not in tools, "An ordinary child received browser_tab")
            if results:
                check("browser_tab" in results[-1] and "unknown" in results[-1].lower(), "Unexpected browser_tab denial")
                return None, "Ordinary child denied"
            return ("browser_tab", {"operation": "observe"}), None

        check(tools == {"browser_tab", "structured_output"}, "Wrong browser child tools")
        check(body["model"] == CHILD_MODEL, "The browser child did not use its model override")
        check("Private-" not in json.dumps(messages), "Parent conversation reached the browser child")
        own = [re.fullmatch(r"Inspect (\w+)([^\n]*)\n\nAssigned Browser tab: \[(\d+)\]\.", text) for text in users]
        own = [match.groups() for match in own if match]
        check(len(own) == 1, "Another browser task reached this child")
        goal, suffix, tab = own[0]
        check(suffix == (LITERAL_SUFFIX if goal == "AmberAgain" else ""), "The browser task goal changed")
        if not results:
            check(len(users) == 1, f"Unexpected first browser request roles: {[message['role'] for message in messages]}")
            check(not any(message["role"] == "assistant" for message in messages),
                  f"Unexpected assistant message in the first browser request: {[message['role'] for message in messages]}")
            if goal == "AmberFirst":
                self.server.waiting.set()
                check(self.server.release.wait(25), "Timed out waiting for the other session")
            return ("browser_tab", {"operation": "observe"}), None
        if goal == "AmberAgain":
            return self.diagnose(results, int(tab))
        if goal in ("AmberDrag", "CobaltDrag"):
            try:
                return (self.drag_control if goal == "AmberDrag" else self.drag_in_frame)(results, int(tab))
            except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
                raise ValueError(f"Drag step {len(results)}: {error}. Result: {results[-1][:850]}") from error
        if goal in ("AmberWait", "CobaltWait"):
            try:
                return self.wait_control(results, int(tab), goal == "CobaltWait")
            except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
                raise ValueError(f"Wait step {len(results)}: {error}. Result: {results[-1][:850]}") from error
        if goal in ("AmberScroll", "CobaltScroll"):
            try:
                return self.scroll_control(results, int(tab), goal)
            except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
                raise ValueError(f"Scroll step {len(results)}: {error}. Result: {results[-1][:850]}") from error
        if goal == "CobaltForm":
            return self.fill_form(results, int(tab))
        if goal == "CobaltFrame":
            try:
                return self.fill_frame(results, int(tab))
            except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
                raise ValueError(f"Iframe step {len(results)}: {error}. Result: {results[-1][:650]}") from error
        if goal in ("CobaltRecall", "AmberRecall"):
            return self.recall_frame(results, int(tab), goal)
        if goal == "CobaltInput":
            try:
                return self.frame_input(results, int(tab))
            except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
                raise ValueError(f"Input step {len(results)}: {error}. Result: {results[-1][:750]}") from error
        observation = json.loads(results[-1])
        expected = "Amber fixture" if goal.startswith("Amber") else "Cobalt fixture"
        check(observation["tabId"] == int(tab) and expected in results[-1], "Did not read the assigned tab")
        if goal == "CobaltFirst":
            self.server.earlier_form_ref = control(observation, "Order size")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": f"Read {goal}"}), None

    def manage_tabs(self, address, results):
        if not results:
            return ("browser_tabs", {"action": "list"}), None
        if len(results) == 1:
            return ("browser_tabs", {"action": "new", "url": address}), None
        original = re.search(r"^\[(\d+)\] \(active\)", results[0], re.MULTILINE)
        opened = re.search(r"^\[(\d+)\] (?:\(active\) )?\(agent\) Managed fixture tab", results[1], re.MULTILINE)
        check(original and opened, f"Missing original or opened tab: {results[:2]}")
        original_id, opened_id = int(original[1]), int(opened[1])
        check(original_id != opened_id, "Opening a tab reused the original tab")
        if len(results) == 2:
            return ("browser_tabs", {"action": "select", "index": original_id}), None
        check(re.search(rf"^\[{original_id}\] (?:\(active\) )?\(agent\)", results[2], re.MULTILINE),
              f"The selected tab did not receive the assignment: {results[2]}")
        if len(results) == 3:
            return ("browser_tabs", {"action": "close", "index": opened_id}), None
        check("Managed fixture tab" not in results[3] and f"[{original_id}]" in results[3],
              f"Closing the new tab did not preserve the original tab: {results[3]}")
        return None, "Managed Browser tabs"

    def drag_control(self, results, tab):
        first = json.loads(results[0])
        check(first["tabId"] == tab, "Drag received an observation from the wrong tab")
        step = len(results)
        if step == 1:
            return ("browser_tab", {"operation": "click", "ref": control(first, "Replace delivery slot")}), None
        if step in (2, 5):
            if step == 5:
                check("Drag not started" in results[-1], f"The invalid destination changed the drag receipt: {results[-1]}")
            region = next(region["key"] for region in first["regions"]
                          if any(item["text"].split(" · ")[0] == "Packing crate" for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step in (3, 6):
            current = json.loads(results[-1])
            check(current["tabId"] == tab, "Drag refresh observed a different tab")
            target = control(first if step == 3 else current, "Delivery slot")
            if step == 6:
                self.server.drag_pointer = cursor_position()
            return ("browser_tab", {"operation": "drag", "ref": control(current, "Packing crate"), "targetRef": target}), None
        if step == 4:
            check("Browser reference expired" in results[-1], f"Drag accepted a replaced destination: {results[-1]}")
            region = next(region["key"] for region in first["regions"]
                          if any(item["text"] == "Drag not started" for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        receipt = json.loads(results[-1])
        check(cursor_position() == self.server.drag_pointer, "The background drag moved the Windows pointer")
        check(receipt["tabId"] == tab and receipt["action"]["success"], "Missing drag receipt from the assigned tab")
        check("Trusted drag reached delivery slot" in results[-1], f"The site did not receive the trusted drag: {results[-1][:800]}")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read AmberDrag"}), None

    def drag_in_frame(self, results, tab):
        if len(results) == 5:
            check("expired" in results[-1], f"Drag accepted a replaced iframe: {results[-1]}")
            return ("browser_tab", {"operation": "wait_for", "text": "Order frame ready", "seconds": 4}), None
        if len(results) > 5:
            check(json.loads(results[5])["action"]["success"], "The replacement iframe did not settle")
            results = results[:5] + results[6:]
        step = len(results)
        if step in (1, 6):
            return self.inspect_frame(results[-1], "Order wrapper", tab)
        if step in (2, 7):
            return self.inspect_frame(results[-1], "Embedded order", tab)
        if step == 3:
            return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[0]), "Replace order iframe")}), None
        if step in (4, 10, 12):
            observation = json.loads(results[2] if step == 4 else results[-1])
            check(observation["tabId"] == tab, "The drag observation came from a different tab")
            if step == 12:
                self.server.drag_pointer = cursor_position()
            return ("browser_tab", {"operation": "drag", "frame": observation["frame"],
                                    "ref": control(observation, "Packing crate"),
                                    "targetRef": control(observation, "Delivery slot")}), None
        if step == 5:
            region = next(region["key"] for region in json.loads(results[0])["regions"]
                          if any(entry["text"].split(" · ")[0] == "Order wrapper" for entry in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step == 8:
            observed = json.loads(results[-1])
            check(observed["frame"] != json.loads(results[2])["frame"], "The replacement reused the prior frame ID")
            return ("browser_tab", {"operation": "click", "frame": observed["frame"],
                                    "ref": control(observed, "Replace delivery slot on drag enter")}), None
        if step in (9, 11):
            if step == 11:
                check("expired" in results[-1] or "stale" in results[-1], f"The action accepted a slot replaced during drag: {results[-1]}")
            observed = json.loads(results[7])
            region = next(region["key"] for region in observed["regions"] if region["label"] == "Drag fixture")
            return ("browser_tab", {"operation": "observe", "frame": observed["frame"], "region": region}), None
        if step == 13:
            receipt = json.loads(results[-1])
            check(cursor_position() == self.server.drag_pointer, "The iframe drag moved the Windows pointer")
            check(receipt["tabId"] == tab and receipt["frame"] == json.loads(results[7])["frame"]
                  and receipt["action"]["success"], "The drag receipt came from the wrong tab or iframe")
            check("Trusted drag reached delivery slot" in results[-1], f"The iframe missed the trusted drop: {results[-1][:850]}")
            region = next(region["key"] for region in json.loads(results[0])["regions"]
                          if any(entry["text"].split(" · ")[0] == "Replace order iframe" for entry in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step == 14:
            observation = json.loads(results[-1])
            return ("browser_tab", {"operation": "click", "ref": control(observation, "Replace order iframe")}), None
        if step == 15:
            check(json.loads(results[-1])["tabId"] == tab, "Reset the wrong tab after verifying the drag")
            return ("browser_tab", {"operation": "wait_for", "text": "Order frame ready", "seconds": 4}), None
        check(json.loads(results[-1])["action"]["success"], "The drag fixture did not reload")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read CobaltDrag"}), None

    def wait_control(self, results, tab, iframe):
        step = len(results)
        if iframe and step in (1, 2):
            return self.inspect_frame(results[-1], "Order wrapper" if step == 1 else "Embedded order", tab)
        initial = json.loads(results[2 if iframe else 0])
        frame = {"frame": initial["frame"]} if iframe else {}
        step -= 2 if iframe else 0
        if step == 1:
            return ("browser_tab", {"operation": "wait_for", **frame, "seconds": 0.3,
                                    "text": "Cobalt fixture" if iframe else "Only the visible user tab is ready"}), None
        if step == 2:
            receipt = json.loads(results[-1])
            check(receipt["tabId"] == tab and receipt.get("frame") == frame.get("frame"), "The wait used the wrong document")
            check(receipt["action"]["success"] is False and "Timed out" in receipt["action"]["message"],
                  "The wait matched text outside its assigned document")
            return ("browser_tab", {"operation": "click", **frame, "ref": control(initial, "Start status update")}), None
        if step == 3:
            check(results[-1].startswith("{"), f"The status update click failed: {results[-1]}")
            return ("browser_tab", {"operation": "wait_for", **frame, "seconds": 4,
                                    "text": "Assigned document ready", "textGone": "Waiting for fixture update"}), None
        if step == 4:
            receipt = json.loads(results[-1])
            check(receipt["tabId"] == tab and receipt.get("frame") == frame.get("frame"), "The matched observation used the wrong document")
            check(receipt["action"]["success"] and "Assigned document ready" in results[-1],
                  "The wait failed to deliver the matching observation")
            label = "Replace order iframe" if iframe else "Schedule wait dialog"
            region = next(region["key"] for region in json.loads(results[0])["regions"]
                          if any(entry["text"].split(" · ")[0] == label for entry in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step == 5:
            label = "Replace order iframe" if iframe else "Schedule wait dialog"
            return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[-1]), label)}), None
        if step == 6:
            return ("browser_tab", {"operation": "wait_for", **frame, "text": "A wait condition that never appears", "seconds": 5}), None
        if iframe:
            if step == 7:
                check("iframe reference expired" in results[-1], "The wait followed a replacement iframe")
                return ("browser_tab", {"operation": "wait_for", "text": "Order frame ready", "seconds": 4}), None
            check(json.loads(results[-1])["action"]["success"], "The wait fixture did not reload")
            return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read CobaltWait"}), None
        if step == 7:
            receipt = json.loads(results[-1])
            check(receipt["status"] == "dialog" and receipt["action"]["dialogOpen"] and receipt["action"]["success"] is False,
                  "The scoped wait did not return the interrupting dialog")
            check(receipt["tabId"] == tab and receipt["dialog"]["message"] == "Wait interrupted by fixture dialog",
                  "The wait reported a dialog from a different tab")
            return ("browser_tab", {"operation": "dismiss_dialog", "ref": receipt["dialog"]["ref"]}), None
        check(json.loads(results[-1])["status"] != "dialog", "The child could not dismiss the interrupting dialog")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read AmberWait"}), None

    def fill_form(self, results, tab):
        step = len(results)
        if step in (1, 3):
            observation = json.loads(results[-1])
            check(observation["tabId"] == tab and (observation["status"] == "unchanged" or "Order is untouched" in results[-1]),
                  "The form was changed by a rejected batch")
            if observation["status"] == "unchanged":
                observation = json.loads(results[0])
            size = self.server.earlier_form_ref if step == 1 else control(observation, "Order size")
            return ("browser_tab", {"operation": "fill", "fields": [
                {"ref": control(observation, "Order name"), "value": "Cobalt customer"},
                {"ref": size, "value": "Large"},
                {"ref": control(observation, "Order materials"), "optionLabels": ["Copper", "Tin"]},
                {"ref": control(observation, "Order confirmed"), "value": "true"},
            ]}), None
        if step == 2:
            check("Browser reference expired" in results[-1], "Another child's ref was accepted by a form batch")
            return ("browser_tab", {"operation": "observe"}), None
        result = json.loads(results[-1])
        check(result["tabId"] == tab and result["action"]["success"] and "Scoped order verified" in results[-1], "The assigned form missed a field")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read CobaltForm"}), None

    @staticmethod
    def inspect_frame(result, label, tab):
        observation = json.loads(result)
        check(observation["tabId"] == tab, "Iframe inspection targeted another tab")
        parent = {"frame": observation["frame"]} if "frame" in observation else {}
        return ("browser_tab", {"operation": "inspect_frame", "ref": control(observation, label), **parent}), None

    def fill_frame(self, results, tab):
        if len(results) == 7:
            check("expired" in results[-1].lower(), f"A replaced iframe kept its view: {results[-1]}")
            return ("browser_tab", {"operation": "wait_for", "text": "Order frame ready", "seconds": 4}), None
        if len(results) > 7:
            check(json.loads(results[7])["action"]["success"], "The form iframe did not reload")
            results = results[:7] + results[8:]
        step = len(results)
        if step in (1, 8):
            check("Embedded form is untouched" not in results[-1], "An unopened iframe leaked accessibility content")
            return self.inspect_frame(results[-1], "Order wrapper", tab)
        if step in (2, 9):
            check("Embedded form is untouched" not in results[-1], "The wrapper leaked its nested document")
            return self.inspect_frame(results[-1], "Embedded order", tab)
        if step in (3, 10):
            observation = json.loads(results[-1])
            check(observation["url"] == self.server.order_url and "Embedded form is untouched" in results[-1],
                  f"The iframe snapshot is missing the expected document: {observation}")
            self.server.order_frame = observation["frame"]
            if step == 3:
                self.server.frame_waiting.set()
                check(self.server.frame_release.wait(15), "Timed out while the user switched tabs")
            parcel = control(json.loads(results[0]), "Order size") if step == 3 else control(observation, "Embedded parcel")
            return ("browser_tab", {"operation": "fill", "frame": observation["frame"], "fields": [
                {"ref": control(observation, "Embedded name"), "value": "Cobalt recipient"},
                {"ref": parcel, "value": "Large"},
                {"ref": control(observation, "Embedded materials"), "optionLabels": ["Copper", "Tin"]},
            ]}), None
        if step == 4:
            check("Browser reference expired" in results[-1], "A parent document ref was accepted in the iframe")
            return ("browser_tab", {"operation": "observe", "frame": self.server.order_frame}), None
        if step == 5:
            check(json.loads(results[-1])["status"] == "unchanged" or "Embedded form is untouched" in results[-1],
                  "A rejected batch edited the iframe")
            return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[0]), "Replace order iframe")}), None
        if step == 6:
            return ("browser_tab", {"operation": "observe", "frame": self.server.order_frame}), None
        if step == 7:
            region = next(region["key"] for region in json.loads(results[0])["regions"]
                          if any(item["text"] == "Order wrapper" for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step == 11:
            result = json.loads(results[-1])
            check(result["action"]["success"] and "Frame order verified" in results[-1], "The iframe form missed a field or selection")
            region = next(region["key"] for region in json.loads(results[9])["regions"]
                          if any(item["text"] == "Embedded dialog" for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "frame": result["frame"], "region": region}), None
        if step == 12:
            result = json.loads(results[-1])
            return ("browser_tab", {"operation": "fill", "frame": result["frame"], "fields": [
                {"ref": control(result, "Embedded dialog"), "value": "Review"},
                {"ref": control(result, "Embedded name"), "value": "Must not run"},
            ]}), None
        if step == 13:
            observed = json.loads(results[-1])
            check(observed["status"] == "dialog" and observed["action"]["dialogOpen"], "A frame dialog did not stop the batch")
            return ("browser_tab", {"operation": "accept_dialog", "frame": observed["frame"], "ref": observed["dialog"]["ref"]}), None
        if step == 14:
            result = json.loads(results[-1])
            check("Frame order verified" in results[-1], "The remaining field ran after opening the iframe dialog")
            region = next(region["key"] for region in result["regions"]
                          if any("Frame order verified" in item["text"] for item in region["text"]))
            return ("browser_tab", {"operation": "evidence", "frame": result["frame"], "region": region}), None
        evidence = json.loads(results[-1])
        return ("structured_output", {"status": "completed", "evidenceIds": [evidence["id"]], "summary": "Read CobaltFrame"}), None

    def recall_frame(self, results, tab, goal):
        step = len(results)
        if step == 1:
            return ("browser_tab", {"operation": "observe", "frame": self.server.order_frame}), None
        if step == 2:
            check("iframe reference expired" in results[-1], "A later child inherited the previous iframe view")
            return self.inspect_frame(results[0], "Order wrapper", tab)
        if step == 3:
            return self.inspect_frame(results[-1], "Embedded order", tab)
        if step == 4:
            observation = json.loads(results[-1])
            check(observation["frame"] != self.server.order_frame, "A fresh iframe view reused a revoked ID")
            return ("browser_tab", {"operation": "recall", "frame": observation["frame"], "value": "Frame order verified"}), None
        recalled = json.loads(results[-1])
        if goal == "AmberRecall":
            check(recalled == [], "Another Hydra session recalled evidence from the same tab and iframe")
            return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read AmberRecall"}), None
        evidence = next(item for item in recalled if "Frame order verified" in item["excerpt"])
        return ("structured_output", {"status": "completed", "evidenceIds": [evidence["id"]], "summary": "Read CobaltRecall"}), None

    def scroll_control(self, results, tab, goal):
        nested = goal == "CobaltScroll"
        if len(results) == 1:
            path = "/scroll-outer" if nested else "/scroll"
            return ("browser_tab", {"operation": "navigate", "url": urljoin(json.loads(results[0])["url"], path)}), None
        results = results[1:]
        if nested and len(results) <= 2:
            return self.inspect_frame(results[-1], ("Scroll wrapper", "Scroll document")[len(results) - 1], tab)
        observed = json.loads(results[2 if nested else 0])
        step = len(results) - (2 if nested else 0)
        scope = {"frame": observed["frame"]} if nested else {}
        region = next(item["key"] for item in observed["regions"] if item["label"] == "Scroll fixture")
        refresh = ("browser_tab", {"operation": "observe", **scope, "region": region}), None
        scroll = {"operation": "scroll", **scope}
        if step == 1:
            return ("browser_tab", {**scroll, "ref": control(observed, "Scrollable item"), "value": "right", "pixels": 96}), None
        if step in (2, 5, 11):
            receipt = json.loads(results[-1])
            check(receipt["tabId"] == tab and receipt.get("frame") == observed.get("frame") and receipt["action"]["success"],
                  "Scroll did not confirm the assigned tab and iframe")
            position = {2: "x96 y0 without pointer input", 5: "x96 y64 without pointer input", 11: "x48 y64"}[step]
            return ("browser_tab", {"operation": "wait_for", **scope, "text": f"Fixture scroll {position}", "seconds": 2}), None
        if step == 3:
            check(json.loads(results[-1])["action"]["success"], "Horizontal scroll missed the observed container")
            return refresh
        if step == 4:
            return ("browser_tab", {**scroll, "ref": control(json.loads(results[-1]), "Scrollable item"),
                                    "value": "down", "pixels": 64}), None
        if step == 6:
            check(json.loads(results[-1])["action"]["success"], "Vertical scroll missed the observed container")
            return refresh
        if step == 7:
            return ("browser_tab", {"operation": "click", **scope, "ref": control(json.loads(results[-1]), "Replace scroll item")}), None
        if step == 8:
            check(json.loads(results[-1])["tabId"] == tab, "The scroll fixture replacement used another tab")
            return ("browser_tab", {**scroll, "ref": control(json.loads(results[-2]), "Scrollable item"),
                                    "value": "left", "pixels": 48}), None
        if step == 9:
            check("Browser reference expired" in results[-1], "Scroll accepted a replaced control")
            return refresh
        if step == 10:
            return ("browser_tab", {**scroll, "ref": control(json.loads(results[-1]), "Scrollable item"),
                                    "value": "left", "pixels": 48}), None
        check(json.loads(results[-1])["action"]["success"], "Left scroll missed the observed container")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": f"Read {goal}"}), None

    def frame_input(self, results, tab):
        step = len(results)
        if step == 1:
            return self.inspect_frame(results[-1], "Order wrapper", tab)
        if step == 2:
            return self.inspect_frame(results[-1], "Embedded order", tab)
        frame = json.loads(results[2])["frame"]
        if step in (3, 5, 7, 9, 17):
            result = json.loads(results[-1])
            operation, label = {3: ("hover", "Pointer target"), 5: ("click", "Pointer target"),
                                7: ("type", "Keyboard target"), 9: ("press", "Keyboard target"),
                                17: ("click", "Pointer target")}[step]
            check(result["tabId"] == tab and result["frame"] == frame, "Input observation came from a different document")
            args = {"operation": operation, "frame": frame, "ref": control(result, label)}
            if step == 7:
                args["value"] = "Assigned frame input"
            if step == 9:
                args["value"] = "Enter"
            return ("browser_tab", args), None
        if step in (4, 6, 8, 16):
            if step == 4:
                check("Trusted pointer hovered" in results[-1], "The hover did not reach the assigned iframe")
            if step == 6:
                check("Trusted pointer clicked" in results[-1], "The click did not reach the assigned iframe")
            if step == 16:
                check(results[-1].startswith("{"), f"Could not cover the iframe from the main document: {results[-1]}")
            target = {4: "Pointer target", 6: "Keyboard target", 8: "Keyboard target", 16: "Pointer target"}[step]
            region = next(region["key"] for region in json.loads(results[2])["regions"]
                          if any(item["text"].split(" · ")[0] == target for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "frame": frame, "region": region}), None
        if step == 10:
            check("Trusted key received" in results[-1], "The key did not reach the assigned input")
            return ("browser_tab", {"operation": "press", "frame": frame, "value": "num7"}), None
        if step == 11:
            check("Trusted keypad key received" in results[-1], "The keypad key did not reach the assigned iframe input")
            return ("browser_tab", {"operation": "press", "value": "Backspace"}), None
        if step == 12:
            check("focused iframe" in results[-1], "A main-document key reached the focused iframe")
            return ("browser_tab", {"operation": "scroll", "frame": frame, "value": "down"}), None
        if step == 13:
            check(json.loads(results[-1])["action"]["success"], "The assigned iframe rejected the scroll")
            return ("browser_tab", {"operation": "wait_for", "frame": frame, "text": "Frame scrolled", "seconds": 3}), None
        if step == 14:
            receipt = json.loads(results[-1])
            check(receipt["tabId"] == tab and receipt["frame"] == frame and receipt["action"]["success"],
                  "The scroll did not move the assigned iframe")
            region = next(region["key"] for region in json.loads(results[0])["regions"]
                          if any(item["text"].split(" · ")[0] == "Cover order iframe" for item in region["text"]))
            return ("browser_tab", {"operation": "observe", "region": region}), None
        if step == 15:
            return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[-1]), "Cover order iframe")}), None
        check("covered" in results[-1], "An ancestor cover did not block the click")
        return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read CobaltInput"}), None

    def diagnose(self, results, tab):
        step = len(results)
        first = json.loads(results[0])
        check(first["tabId"] == tab and first["title"] == "Amber fixture", "Diagnostic task received the wrong tab")
        if step == 1:
            return ("browser_tab", {"operation": "click", "ref": control(first, "Fixture action")}), None
        if step == 2:
            return ("browser_tab", {"operation": "console_messages", "level": "warning"}), None
        console = json.loads(results[2])
        check(console == {"success": True, "message": "[warning] Amber diagnostic"}, "Wrong scoped console output")
        if step == 3:
            return ("browser_tab", {"operation": "page_metrics"}), None
        receipt = json.loads(results[3])
        metrics = receipt["metrics"]
        check(set(receipt) == {"tabId", "metrics"} and receipt["tabId"] == tab
              and 0 < metrics["viewport"]["height"] < 1400 <= metrics["documentSize"]["height"],
              "Metrics did not describe the expanded document on the assigned tab")
        if step > 4:
            latest = json.loads(results[-1])
            check(latest["success"], "The scoped diagnostic read failed")
            message = latest["message"]
            if message.startswith("{"):
                check(json.loads(message) == {"body": "CEF child fixture body", "base64Encoded": False}, "Wrong body in the child request")
                return ("structured_output", {"status": "completed", "evidenceIds": [], "summary": "Read AmberAgain"}), None
            if match := re.search(r"\[(\d+)\] GET .*?/amber-data 200", message):
                return ("browser_tab", {"operation": "network_request", "index": int(match[1]), "part": "response-body"}), None
        check(step < 10, "The scoped network request did not finish")
        return ("browser_tab", {"operation": "network_requests", "filter": "/amber-data$/"}), None


def origin(server):
    return f"http://{server.server_address[0]}:{server.server_port}"


@contextmanager
def serving(handler, host="127.0.0.1"):
    with LoopbackServer((host, 0), handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def session(api):
    id = api.call("session.create", cwd=str(HERE))["sessionId"]
    api.call("session.selectModel", sessionId=id, model=PARENT_MODEL, provider="deepseek-official")
    return id


def turn(api, session_id, prompt, answer, errors=()):
    previous = len(api.load_events("session.history", sessionId=session_id))
    api.call("session.prompt", sessionId=session_id, mode="queue", content=[{"type": "text", "text": prompt}])
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        check(not errors, f"{answer}: {errors}")
        events = api.load_events("session.history", sessionId=session_id)[previous:]
        if any(event["type"] == "turn/end" for event in events):
            messages = [event["data"]["message"]["content"] for event in events if event["type"] == "assistant/message"]
            check(any(block.get("text") == answer for message in messages for block in message), f"Missing answer: {answer}")
            return
        time.sleep(.1)
    raise TimeoutError(f"Missing completed turn: {answer}")


def main():
    with serving(Fixture) as site, serving(EmbeddedFixture, "127.0.0.2") as frame, serving(ContextModel) as model:
        site.order_url = model.order_url = origin(frame) + "/order"
        site.scroll_url = origin(frame) + "/scroll"
        model.waiting, model.release = Event(), Event()
        model.frame_waiting, model.frame_release = Event(), Event()
        model.errors, model.pause_action = [], False
        with patch.dict(os.environ, HYDRA_CEF_LAB_MODEL=CHILD_MODEL):
            with desktop("cef-memory", origin(site), False, origin(model)) as page:
                api = Hydra(page.request("host"))
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
                page.goto(origin(site) + "/a")
                tabs_parent = session(api)
                turn(api, tabs_parent, f"Manage fixture tabs at {origin(site)}/managed", "Managed Browser tabs", model.errors)
                history = api.load_events("session.history", sessionId=tabs_parent)
                calls = [event["data"]["name"] for event in history if event["type"] == "tool/call"]
                check(calls == ["browser_tabs"] * 4, f"Unexpected tab actions in the session log: {calls}")
                page.request("takeover")
                print("CEF standard Browser tab tools passed through the Hydra session", flush=True)
                first, second = session(api), session(api)
                with ThreadPoolExecutor(max_workers=1) as pool:
                    pending = pool.submit(turn, api, first, "Private-Amber AmberFirst 0", "Read AmberFirst", model.errors)
                    try:
                        check(model.waiting.wait(15), f"Browser child did not start: {model.errors}")
                        assigned = page.request("status")["tabId"]
                        page.goto(origin(site) + "/b")
                        turn(api, second, "Private-Cobalt Generic 0", "Ordinary child denied", model.errors)
                        check(page.request("status")["tabId"] == assigned, "Another session changed the assignment")
                    finally:
                        model.release.set()
                    pending.result()
                turn(api, second, "Private-Cobalt CobaltFirst 0", "Read CobaltFirst", model.errors)
                turn(api, second, "Private-Cobalt CobaltForm 0", "Read CobaltForm", model.errors)
                with ThreadPoolExecutor(max_workers=1) as pool:
                    pending = pool.submit(turn, api, second, "Private-Cobalt CobaltFrame 0", "Read CobaltFrame", model.errors)
                    try:
                        check(model.frame_waiting.wait(15), f"Browser child did not inspect the nested iframe: {model.errors}")
                        cobalt = page.request("status")["tabId"]
                        user_tab = page.request("navigate", url=origin(site) + "/a")
                        check(user_tab["tabId"] != cobalt and page.request("status")["tabId"] == cobalt,
                              "Opening a user tab changed the iframe task assignment")
                    finally:
                        model.frame_release.set()
                    pending.result()
                turn(api, first, f"Private-Amber AmberRecall {cobalt}", "Read AmberRecall", model.errors)
                turn(api, second, f"Private-Cobalt CobaltRecall {cobalt}", "Read CobaltRecall", model.errors)
                turn(api, first, f"Private-Amber AmberAgain {assigned}", "Read AmberAgain", model.errors)
                turn(api, first, f"Private-Amber AmberDrag {assigned}", "Read AmberDrag", model.errors)
                check(page.request("evaluate", url=origin(site) + "/a",
                                   source="document.querySelector('#drag-receipt').textContent") == "Drag not started",
                      "The browser child dispatched the drag to the visible user tab")
                turn(api, second, f"Private-Cobalt CobaltDrag {cobalt}", "Read CobaltDrag", model.errors)
                check(page.request("evaluate", url=origin(site) + "/a",
                                   source="document.querySelector('#drag-receipt').textContent") == "Drag not started",
                      "The iframe drag reached the visible user tab")
                page.request("evaluate", url=origin(site) + "/a",
                             source="document.getElementById('wait-receipt').textContent = 'Only the visible user tab is ready'")
                turn(api, first, f"Private-Amber AmberWait {assigned}", "Read AmberWait", model.errors)
                turn(api, second, f"Private-Cobalt CobaltWait {cobalt}", "Read CobaltWait", model.errors)
                check(page.request("evaluate", url=origin(site) + "/a",
                                   source="document.getElementById('wait-receipt').textContent") == "Only the visible user tab is ready",
                      "Waiting changed the visible user tab")
                turn(api, second, f"Private-Cobalt CobaltInput {cobalt}", "Read CobaltInput", model.errors)
                turn(api, first, f"Private-Amber AmberScroll {assigned}", "Read AmberScroll", model.errors)
                turn(api, first, f"Private-Amber CobaltScroll {cobalt}", "Read CobaltScroll", model.errors)
                check(page.request("evaluate", url=origin(site) + "/a",
                                   source="[document.title, window.scrollX, window.scrollY]") == ["Amber fixture", 0, 0],
                      "The browser child scrolled the visible user tab")
                children = [api.call("subagent.list", parentSessionId=parent)["entries"] for parent in (first, second)]
                browser_children = [[child["id"] for child in entries if child.get("label") == "Browser task"] for entries in children]
                check([len(ids) for ids in browser_children] == [7, 7], "Wrong browser child lineage")
                check(len(set(sum(browser_children, []))) == 14, "A browser task reused a child session")
                for parent, entries in zip((first, second), children, strict=True):
                    for child in entries:
                        if child.get("label") != "Browser task":
                            continue
                        history = api.load_events("subagent.history", parentSessionId=parent,
                                                  childSessionId=child["id"], mode=child["mode"])
                        sources = [event["data"]["source"]["kind"] for event in history if event["type"] == "user/message"]
                        check(sources.count("user") == 1 and set(sources) <= {"user", "tool"},
                              f"Unexpected browser child context in the session log: {sources}")
                        calls = {event["data"]["callId"] for event in history
                                 if event["type"] == "tool/call" and event["data"]["name"] == "browser_tab"}
                        check(any(event["type"] == "tool/result" and event["data"]["message"]["source"]["callId"] in calls for event in history),
                              "The browser child's tool results were missing from its session log")
                check(not model.errors, model.errors)
    print("CEF session isolation, scoped actions, and recall passed")


if __name__ == "__main__":
    main()
