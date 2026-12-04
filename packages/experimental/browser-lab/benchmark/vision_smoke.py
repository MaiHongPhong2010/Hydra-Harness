"""Exercise image input and screenshot-bound pointer actions on the Windows Browser."""

from base64 import b64decode
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from io import BytesIO
from threading import Event
from unittest.mock import patch
import json
import os

from PIL import Image

from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


VISION_MODEL = "deepseek-v4-flash-vision-exp"
CLIP = {"x": 50, "y": 32, "width": 120, "height": 80}
RANGE_CLIP = {"x": 50, "y": 32, "width": 260, "height": 102}
GREEN = (56, 211, 93)
RANGE_MARKERS = ((243, 70, 25), (49, 95, 240))


class CanvasFixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/trigger-repaint":
            self.send_response(204 if self.server.repaint.wait(15) else 408)
            self.end_headers()
            return
        if self.path == "/trigger-highlight":
            self.send_response(204 if self.server.highlight.wait(15) else 408)
            self.end_headers()
            return
        if self.path == "/highlight":
            return self.highlight_fixture()
        if self.path not in ("/visual", "/user-canvas"):
            self.send_error(404)
            return
        user = self.path == "/user-canvas"
        text = "User canvas untouched" if user else "Assigned canvas untouched"
        content = f'''<!doctype html><title>Canvas click fixture</title>
            <style>body{{margin:0}} canvas{{position:absolute;left:50px;top:32px}} output{{display:block;padding-top:120px}}</style>
            <canvas width="120" height="80"></canvas><output>{text}</output>
            <script>
            const user = {str(user).lower()};
            const canvas = document.querySelector('canvas');
            const receipt = document.querySelector('output');
            const context = canvas.getContext('2d');
            let rect = [14, 16, 32, 24];
            const paint = () => {{
                context.fillStyle = user ? '#701464' : '#165078';
                context.fillRect(0, 0, 120, 80);
                context.fillStyle = '#38d35d';
                context.fillRect(...rect);
            }};
            paint();
            canvas.addEventListener('click', event => {{
                const [x, y, width, height] = rect;
                const hit = event.offsetX >= x && event.offsetX < x + width && event.offsetY >= y && event.offsetY < y + height;
                receipt.textContent = user ? 'Unexpected user canvas click' :
                    hit && event.isTrusted ? 'Trusted click on updated canvas' : 'Wrong canvas click';
            }});
            if (!user) fetch('/trigger-repaint').then(async response => {{
                if (!response.ok) return;
                rect = [70, 42, 32, 24];
                paint();
                await fetch('/painted', {{method:'POST'}});
            }});
            </script>'''
        self.html(content)

    def html(self, content):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(content.encode())

    def highlight_fixture(self):
        self.html(f'''<!doctype html><title>Text range fixture</title>
          <style>body{{margin:0}} iframe{{position:absolute;left:70px;top:48px;width:215px;height:75px;border:0}}
          #swatch{{position:absolute;left:53px;top:34px;width:10px;height:9px;background:#7728b1}} output{{position:absolute;top:142px}}</style>
          <div id="swatch"></div><iframe src="{self.server.frame_url}" title="Selection lines"></iframe><output>Range untouched</output>
          <script>
          const frame = document.querySelector('iframe');
          addEventListener('message', event => {{
            if (event.source === frame.contentWindow && typeof event.data === 'string') {{
              document.querySelector('output').textContent = event.data;
            }}
          }});
          fetch('/trigger-highlight').then(async response => {{
            if (!response.ok) return;
            document.querySelector('#swatch').style.background = '#cc9419';
            await fetch('/highlighted', {{method:'POST'}});
          }});
          </script>''')

    def do_POST(self):
        if self.path == "/painted":
            self.server.painted.set()
        elif self.path == "/highlighted":
            self.server.highlighted.set()
        else:
            self.send_error(404)
            return
        self.send_response(204)
        self.end_headers()

    def log_message(self, _format, *args):
        pass


class TextFrame(CanvasFixture):
    def do_GET(self):
        if self.path != "/lines":
            self.send_error(404)
            return
        self.html('''<!doctype html><title>Embedded range text</title>
          <style>body{margin:0;background:#fff} p{position:absolute;left:8px;top:12px;margin:0;font:20px/30px Consolas,monospace;white-space:pre}
          i{position:absolute;top:50px;width:3px;height:3px} #first{background:#f34619} #last{background:#315ff0}</style>
          <p>ALPHA <span>BETA</span> GAMMA</p><i id="first"></i><i id="last"></i>
          <script>
          const limits = document.querySelector('span').getBoundingClientRect();
          document.querySelector('#first').style.left = `${limits.left}px`;
          document.querySelector('#last').style.left = `${limits.right - 3}px`;
          addEventListener('mouseup', event => {
            const trusted = event.isTrusted;
            setTimeout(() => parent.postMessage(`${trusted ? 'Trusted' : 'Synthetic'} range ${getSelection().toString()}`, '*'), 0);
          });
          </script>''')


def image_parts(messages):
    return [part for message in messages if isinstance(message["content"], list)
            for part in message["content"] if part["type"] == "image_url"]


def screenshot_range(image, receipt):
    url = image["image_url"]["url"]
    with Image.open(BytesIO(b64decode(url.split(",", 1)[1]))) as png:
        check(png.size == (receipt["width"], receipt["height"]), "The crop does not match the selection receipt")
        pixels = png.convert("RGB")
        points = {color: [] for color in RANGE_MARKERS}
        for y in range(png.height):
            for x in range(png.width):
                color = pixels.getpixel((x, y))
                if color in points:
                    points[color].append((x, y))
        check(all(points.values()), "The cropped image does not show both iframe range markers")
        left, right = [[sum(point[axis] for point in values) / len(values) for axis in (0, 1)] for values in points.values()]
        line_offset = 24 * png.height / RANGE_CLIP["height"]
        return {"operation": "select_text", "screenshotId": receipt["id"], "startX": right[0], "startY": right[1] - line_offset,
                "endX": left[0], "endY": left[1] - line_offset}


def screenshot_point(image, receipt, moved):
    url = image["image_url"]["url"]
    check(url.startswith("data:image/png;base64,"), "The child did not receive a PNG through the configured model route")
    with Image.open(BytesIO(b64decode(url.split(",", 1)[1]))) as png:
        check(png.size == (receipt["width"], receipt["height"]), "The screenshot receipt dimensions differ from the model image")
        pixels = png.convert("RGB")
        points = [(x, y) for y in range(png.height) for x in range(png.width) if pixels.getpixel((x, y)) == GREEN]
        check(points, "The model image does not contain the canvas target")
        x = sum(point[0] for point in points) / len(points)
        y = sum(point[1] for point in points) / len(points)
        check((x > png.width / 2) == moved, "The browser returned an image from the wrong canvas state")
        return {"operation": "click_at", "screenshotId": receipt["id"], "x": x, "y": y}


class VisualModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        results = [message["content"] for message in messages if message["role"] == "tool"]
        images = image_parts(messages)
        if "browser_task" in tools:
            check(body["model"] != VISION_MODEL and not images, "The parent session received a model image or changed to the child route")
            if not results:
                range_request = any(message["role"] == "user" and message["content"] == "Open the text range fixture task" for message in messages)
                goal = "Select the image range in the assigned tab" if range_request else "Click the green canvas target on the assigned tab and attach a screenshot"
                return ("browser_task", {"goal": goal}), None
            result = json.loads(results[-1])
            check(result["status"] == "completed" and len(result["screenshots"]) == 1,
                  f"The visual task did not return its selected evidence: {result}")
            return None, result["summary"]
        if not tools:
            return None, "Canvas receipt fixture"
        check(tools == {"browser_tab", "structured_output"} and body["model"] == VISION_MODEL,
              "The browser child did not get the scoped tool and configured image-capable route")
        if any(message["role"] == "user" and isinstance(message["content"], str)
               and message["content"].startswith("Select the image range") for message in messages):
            return self.highlight_range(results, images)
        capture = ("browser_tab", {"operation": "screenshot", "includeImage": True, "clip": CLIP}), None
        if not results:
            return capture
        if len(results) == 1:
            first = screenshot_point(images[-1], json.loads(results[0]), moved=False)
            self.server.ready.set()
            check(self.server.release.wait(15), "The canvas fixture did not finish repainting")
            return ("browser_tab", first), None
        if len(results) == 2:
            check("Browser image changed" in results[-1], f"An outdated canvas screenshot was accepted: {results[-1]}")
            return capture
        if len(results) == 3:
            receipt = json.loads(results[-1])
            self.server.second_click = screenshot_point(images[-1], receipt, moved=True)
            return ("browser_tab", {**self.server.second_click, "screenshotId": json.loads(results[0])["id"]}), None
        if len(results) == 4:
            check("latest browser screenshot" in results[-1], "A superseded screenshot ID could still send input")
            return ("browser_tab", self.server.second_click), None
        if len(results) == 5:
            check("Trusted click on updated canvas" in results[-1] and json.loads(results[-1])["action"]["success"],
                  f"The screenshot coordinate did not deliver trusted input to the updated canvas: {results[-1]}")
            return ("browser_tab", self.server.second_click), None
        check("latest browser screenshot" in results[-1], "A consumed screenshot ID could send input twice")
        return ("structured_output", {"status": "completed", "summary": "Verified the visual canvas click", "evidenceIds": [],
                                     "screenshotIds": [self.server.second_click["screenshotId"]]}), None

    def highlight_range(self, results, images):
        capture = ("browser_tab", {"operation": "screenshot", "includeImage": True, "clip": RANGE_CLIP}), None
        step = len(results)
        if step in (0, 2, 5):
            if step == 2:
                check("Browser image changed" in results[-1], f"An outdated crop selected text: {results[-1]}")
            if step == 5:
                check("same Browser document" in results[-1] or "another iframe" in results[-1], f"A selection crossed documents: {results[-1]}")
            return capture
        if step in (1, 3, 6):
            receipt = json.loads(results[-1])
            action = screenshot_range(images[-1], receipt)
            if step == 1:
                self.server.range_ready.set()
                check(self.server.range_release.wait(15), "The selection fixture did not repaint")
            if step == 3:
                self.server.range_action = action
                action = {**action, "endX": receipt["width"]}
            if step == 6:
                self.server.range_action = action
            return ("browser_tab", action), None
        action = self.server.range_action
        if step == 4:
            check("coordinates within the screenshot" in results[-1], "The selection accepted a point outside the screenshot")
            return ("browser_tab", {**action, "endX": 9, "endY": 6}), None
        if step == 7:
            selection = json.loads(results[-1])
            check(selection["action"]["success"] and selection["selectedText"] == "BETA",
                  f"The reverse crop selection returned the wrong text: {selection}")
            return ("browser_tab", {"operation": "click_at", "screenshotId": action["screenshotId"], "x": 10, "y": 10}), None
        if step == 8:
            check("latest browser screenshot" in results[-1], "A screenshot reused its input token after selection")
            return ("browser_tab", {"operation": "wait_for", "text": "Trusted range BETA", "seconds": 2}), None
        check("Trusted range BETA" in results[-1] and json.loads(results[-1])["action"]["success"], "The frame did not observe trusted selection input")
        return ("structured_output", {"status": "completed", "summary": "Verified the visual iframe range", "evidenceIds": [],
                                     "screenshotIds": [action["screenshotId"]]}), None


def main():
    with serving(CanvasFixture) as site, serving(TextFrame, "127.0.0.2") as frame, serving(VisualModel) as model:
        site.frame_url = origin(frame) + "/lines"
        site.repaint, site.painted = Event(), Event()
        site.highlight, site.highlighted = Event(), Event()
        model.ready, model.release = Event(), Event()
        model.range_ready, model.range_release = Event(), Event()
        model.errors, model.pause_action = [], False
        with patch.dict(os.environ, HYDRA_CEF_LAB_MODEL=VISION_MODEL):
            with desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
                api = Hydra(page.request("host"))
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
                owner = session(api)
                page.goto(origin(site) + "/visual")
                pending = pool.submit(turn, api, owner, "Open the canvas fixture task", "Verified the visual canvas click", model.errors)
                try:
                    check(model.ready.wait(15), f"The browser child did not receive an image: {model.errors}")
                    assigned = page.request("status")["tabId"]
                    user_url = origin(site) + "/user-canvas"
                    user_tab = page.request("navigate", url=user_url)
                    check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned,
                          "Opening a user tab changed the visual task assignment")
                    site.repaint.set()
                    check(site.painted.wait(5), "The assigned page did not repaint while its tab was in the background")
                finally:
                    model.release.set()
                    site.repaint.set()
                pending.result()
                check(page.request("evaluate", url=user_url, source="document.querySelector('output').textContent") == "User canvas untouched",
                      "The visual click reached the user's tab")
                check(not page.request("status")["running"], "The child did not release the Browser tab")
                print("CEF image route, stale canvas rejection and trusted screenshot click on the assigned background tab passed", flush=True)
                page.goto(origin(site) + "/highlight")
                pending = pool.submit(turn, api, session(api), "Open the text range fixture task", "Verified the visual iframe range", model.errors)
                try:
                    check(model.range_ready.wait(15), f"The browser child did not receive the range image: {model.errors}")
                    assigned = page.request("status")["tabId"]
                    user_tab = page.request("navigate", url=user_url)
                    check(user_tab["tabId"] != assigned and page.request("status")["tabId"] == assigned, "The range task changed tabs")
                    page.request("evaluate", url=user_url, source="getSelection().selectAllChildren(document.querySelector('output'))")
                    site.highlight.set()
                    check(site.highlighted.wait(5), "The assigned crop did not repaint")
                finally:
                    model.range_release.set()
                    site.highlight.set()
                pending.result()
                check(page.request("evaluate", url=user_url, source="getSelection().toString()") == "User canvas untouched",
                      "The visual range changed the user tab's selection")
                check(not page.request("status")["running"], "The range child did not release the Browser tab")
                print("CEF screenshot range selection in a background cross-origin iframe passed", flush=True)


if __name__ == "__main__":
    main()
