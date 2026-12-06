"""Exercise child viewport changes and release on a real Windows CEF Browser."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from threading import Event
import json
import re

from bench import desktop
from context_smoke import check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel, control


WIDTH, HEIGHT = 360, 420
RESPONSIVE_PAGE = b'''<!doctype html><title>Responsive layout fixture</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>#narrow { display: none } @media (max-width: 420px) { #narrow { display: inline-block } }</style>
<main><button id="anchor">Layout anchor</button><button id="narrow">Narrow checkout</button>
<output id="receipt">No checkout yet</output></main>
<script>
document.querySelector('#anchor').onclick = () => { document.querySelector('#receipt').textContent = 'Expired anchor clicked'; };
document.querySelector('#narrow').onclick = event => {
  document.querySelector('#receipt').textContent = event.isTrusted ? 'Narrow checkout clicked' : 'Unexpected synthetic click';
};
</script>'''


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/responsive":
            content = RESPONSIVE_PAGE
        elif self.path == "/user":
            content = b"<!doctype html><title>User layout fixture</title><main>User tab retained</main>"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, _format, *args):
        pass


def tool(operation, **args):
    return ("browser_tab", {"operation": operation, **args}), None


def report(summary):
    return ("structured_output", {"status": "completed", "summary": summary, "evidenceIds": []}), None


class ViewportModel(MockModel):
    def decide(self, body):
        messages = body["messages"]
        tools = {item["function"]["name"] for item in body.get("tools", [])}
        if not tools:
            return None, "Responsive fixture"
        if "browser_task" in tools:
            prompt_index, prompt = next((index, item["content"]) for index, item in reversed(list(enumerate(messages)))
                                        if item["role"] == "user" and item["content"].startswith("Viewport case "))
            mode, tab = re.fullmatch(r"Viewport case (\w+) tab (\d+)", prompt).groups()
            result = next((json.loads(item["content"]) for item in messages[prompt_index + 1:] if item["role"] == "tool"), None)
            if result is None:
                args = {"goal": f"Inspect the responsive fixture in {mode} mode"}
                if int(tab):
                    args["tabId"] = int(tab)
                return ("browser_task", args), None
            if mode == "interrupt":
                check(result["status"] == "cancelled", "Takeover did not cancel the viewport task")
                return None, "Viewport task cancelled"
            check(result["status"] == "completed", f"Viewport task failed: {result}")
            return None, result["summary"]
        check(tools == {"browser_tab", "structured_output"}, "The viewport child received unrelated tools")
        goal = next(item["content"] for item in messages if item["role"] == "user")
        mode, tab = re.search(r"in (\w+) mode\n\nAssigned Browser tab: \[(\d+)\]\.", goal).groups()
        results = [item["content"] for item in messages if item["role"] == "tool"]
        try:
            return self.exercise(mode, int(tab), results)
        except (KeyError, IndexError, StopIteration, ValueError) as error:
            raise ValueError(f"{mode} viewport step {len(results)}: {error}. Result: {results[-1][:480]}") from error

    def exercise(self, mode, tab, results):
        step = len(results)
        if step == 0:
            return tool("observe")
        initial = json.loads(results[0])
        check(initial["tabId"] == tab and '"text":"Narrow checkout"' not in results[0], "Expected the wide assigned tab")
        if step == 1:
            return tool("screenshot")
        original = json.loads(results[1])
        original_size = (original["width"], original["height"])
        if mode == "restored":
            check(original_size == self.server.original_size, f"The assigned tab retained emulation at {original_size}")
            return report("Verified native viewport restored")
        if step == 2:
            check(original_size[0] > 420 and original["tabId"] == tab, "The original viewport was not wide")
            if mode == "complete":
                self.server.original_size = original_size
                self.server.original_captured.set()
                check(self.server.user_open.wait(15), "The user did not open a second tab")
            return tool("resize", width=WIDTH)
        if step == 3:
            check("Provide width and height" in results[-1], "Resize accepted a missing dimension")
            return tool("resize", width=WIDTH, height=HEIGHT)
        if step == 4:
            resized = json.loads(results[-1])
            check(resized["tabId"] == tab and resized["action"]["success"], "The resize receipt did not belong to the assigned tab")
            return tool("click", ref=control(initial, "Layout anchor"))
        if step == 5:
            check("reference expired" in results[-1] and "Expired anchor clicked" not in results[-1], "Resize retained the original ref")
            return tool("click_at", screenshotId=original["id"], x=6, y=6)
        if step == 6:
            check("latest browser screenshot ID" in results[-1], "Resize accepted the original screenshot ID")
            return tool("screenshot")
        if step == 7:
            image = json.loads(results[-1])
            check((image["width"], image["height"]) == (WIDTH, HEIGHT) and image["tabId"] == tab,
                  f"The assigned renderer screenshot did not use the requested viewport: {image}")
            self.server.resized.set()
            check(self.server.proceed.wait(15), "The user-tab viewport check did not finish")
            return tool("find", query="Narrow checkout")
        if step == 8:
            return tool("click", ref=control(json.loads(results[-1]), "Narrow checkout"))
        check("Narrow checkout clicked" in results[-1] and "Expired anchor clicked" not in results[-1],
              "The new layout control did not receive the trusted click")
        return report("Clicked responsive checkout in assigned tab")


def main():
    with serving(Fixture) as site, serving(ViewportModel) as model:
        model.errors, model.pause_action = [], False
        model.original_captured, model.user_open = Event(), Event()
        model.resized, model.proceed = Event(), Event()
        with desktop("cef-memory", origin(site), False, origin(model)) as page, ThreadPoolExecutor(max_workers=1) as pool:
            api = Hydra(page.request("host"))
            api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
            page.goto(origin(site) + "/responsive")
            visible = page.visible_viewport()
            check(visible[0] > 420, f"The native fixture needs a wide Browser panel, got {visible}")
            owner = session(api)
            user_url = origin(site) + "/user"
            metrics = "[innerWidth, innerHeight, devicePixelRatio]"
            tab = 0
            for mode, answer in (("complete", "Clicked responsive checkout in assigned tab"), ("interrupt", "Viewport task cancelled")):
                model.resized.clear()
                model.proceed.clear()
                pending = pool.submit(turn, api, owner, f"Viewport case {mode} tab {tab}", answer, model.errors)
                try:
                    if mode == "complete":
                        check(model.original_captured.wait(15), f"The child did not capture the assigned viewport: {model.errors}")
                        tab = page.request("status")["tabId"]
                        user = page.request("navigate", url=user_url)["tabId"]
                        check(user != tab, "The user and child fixtures share a tab")
                        surface = page.request("surface")
                        user_metrics = page.request("evaluate", url=user_url, source=metrics)
                        model.user_open.set()
                    check(model.resized.wait(15), f"The child did not resize the background viewport: {model.errors}")
                    check(page.request("status")["tabId"] == tab, "The resize moved the assignment")
                    check(page.request("surface") == surface, "The resize changed the visible Browser panel")
                    check(page.request("evaluate", url=user_url, source=metrics) == user_metrics,
                          "The resize changed the user tab viewport")
                    if mode == "interrupt":
                        page.request("takeover")
                finally:
                    model.user_open.set()
                    model.proceed.set()
                pending.result()
                turn(api, owner, f"Viewport case restored tab {tab}", "Verified native viewport restored", model.errors)
    print("CEF scoped viewport, background responsive click, stale inputs, and restoration on completion and takeover passed", flush=True)


if __name__ == "__main__":
    main()
