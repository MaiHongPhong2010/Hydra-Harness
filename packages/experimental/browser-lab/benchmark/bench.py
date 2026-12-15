"""Score BrowserGym tasks in the actual tab owned by Hydra Desktop."""

from argparse import ArgumentParser
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager, nullcontext
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event, Thread
from urllib.parse import urljoin, urlsplit
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import time

from browsergym.miniwob import all as tasks
from hydra_driver import Hydra, drive
from smoke_agent import MockModel
from tasks import CatalogTask


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
MINIWOB_REVISION = "7fd85d71a4b60325c6585396ec4f48377d049838"
CASES = (
    tasks.ClickButtonTask, tasks.ChooseListTask, tasks.ClickDialogTask,
    tasks.ClickCollapsible2Task, tasks.ClickTab2Task, tasks.UseAutocompleteTask,
    tasks.ScrollTextTask, tasks.SearchEngineTask,
)


class FixtureServer(SimpleHTTPRequestHandler):
    def translate_path(self, path):
        if urlsplit(path).path == "/hydra-catalog.html":
            return str(HERE / "fixtures" / "catalog.html")
        return super().translate_path(path)

    def log_message(self, _format, *args):
        pass

    def copyfile(self, source, outputfile):
        try:
            super().copyfile(source, outputfile)
        except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError):
            pass


class LoopbackServer(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionAbortedError, ConnectionResetError)):
            super().handle_error(request, client_address)


class Page:
    """The Playwright methods used by BrowserGym MiniWoB task setup and scoring."""

    def __init__(self, pipe, token):
        self.pipe = pipe
        self.token = token
        self.url = ""

    def request(self, operation, **params):
        payload = {"token": self.token, "operation": operation, "url": self.url, **params}
        with open(self.pipe, "r+b", buffering=0) as io:
            io.write((json.dumps(payload) + "\n").encode("utf-8"))
            with open(io.fileno(), "rb", closefd=False) as replies:
                line = replies.readline(1_000_000)
            if not line:
                raise RuntimeError("The Desktop fixture pipe closed without a reply")
            result = json.loads(line)
        if "error" in result:
            raise RuntimeError(result["error"])
        return result.get("value")

    def goto(self, url):
        self.request("navigate", url=url)
        self.url = url

    def evaluate(self, source):
        source = source.strip()
        if source.startswith("() =>"):
            source = f"({source})()"
        return self.request("evaluate", source=source)

    def wait_for_function(self, source):
        deadline = time.monotonic() + 7
        while time.monotonic() < deadline:
            if self.evaluate(source):
                return
            time.sleep(0.08)
        raise TimeoutError("BrowserGym fixture did not become ready")

    def visible_viewport(self, expected=None):
        if expected:
            width, height, scale = expected
            self.request("viewport", width=round(width * scale), height=round(height * scale))
        deadline = time.monotonic() + 6
        viewport = None
        while time.monotonic() < deadline:
            surface = self.request("surface")
            if surface.get("visible"):
                viewport = self.evaluate("[innerWidth, innerHeight, devicePixelRatio]")
                width, height, scale = viewport
                if expected and viewport == expected:
                    return viewport
                if not expected and abs(width * scale - surface["width"]) <= 3 and 0 < height * scale <= surface["height"] + 3:
                    return viewport
            time.sleep(0.08)
        raise RuntimeError(f"The BrowserGym tab did not fill the visible Browser panel: surface={surface}, viewport={viewport}")


@contextmanager
def desktop(variant, site, scripted, mock_origin=None):
    pipe = r"\\.\pipe\hydra-browser-lab-" + secrets.token_hex(16)
    token = secrets.token_hex(32)
    # The token is inherited by the broker and withheld from the scorer's agent command.
    env = {**os.environ, "HYDRA_CEF_LAB_PIPE": pipe, "HYDRA_CEF_LAB_PIPE_TOKEN": token,
           "HYDRA_CEF_LAB_BENCHMARK_DRIVER": str(HERE / "desktop-pipe.mjs"),
           "HYDRA_CEF_LAB_FIXTURE_ORIGIN": site,
           "HYDRA_CEF_LAB_BACKEND": "electron" if variant == "electron" else "cef",
           "HYDRA_CEF_LAB_SCRIPTED": "1" if scripted else "0",
           "HYDRA_CEF_LAB_OBSERVATION_MODE": "full" if variant == "cef-full" else "delta",
           "HYDRA_CEF_LAB_MEMORY": "1" if variant == "cef-memory" else "0"}
    if mock_origin:
        env.update({"DEEPSEEK_API_KEY": "browsergym-local-fixture", "DEEPSEEK_BASE_URL": mock_origin,
                    "HYDRA_TELEMETRY_DISABLED": "1", "HYDRA_CEF_LAB_LIFECYCLE_SMOKE": "1"})
    node = shutil.which("node")
    if node is None:
        raise RuntimeError("Node is required for the Hydra Host")
    proc = subprocess.Popen([
        str(ROOT / ".hydra-build/cef-shell/release/hydra-cef-fixture.exe"), "--cef-lab",
        "--node", str(Path(node).absolute()), "--entry", str(ROOT / "apps/cli/lib/bin.js"),
        "--host", str(ROOT / "packages/experimental/browser-lab/cef-shell/native-host.cjs"),
    ], cwd=ROOT, env=env, stdin=subprocess.DEVNULL, stdout=sys.stdout, stderr=sys.stderr)
    page = Page(pipe, token)
    try:
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(f"Desktop exited with status {proc.returncode}")
            try:
                if page.request("host"):
                    break
            except FileNotFoundError:
                pass
            time.sleep(0.1)
        else:
            raise TimeoutError("The Desktop Host did not reach its BrowserGym pipe")
        yield page
    finally:
        if proc.poll() is None:
            try:
                page.request("finish")
                proc.wait(timeout=25)
            except (OSError, RuntimeError, subprocess.TimeoutExpired):
                proc.terminate()
                proc.wait(timeout=5)
                raise RuntimeError("Desktop required forced shutdown after BrowserGym")
            if proc.returncode:
                raise RuntimeError(f"Desktop exited with status {proc.returncode} after BrowserGym")


def drive_smoke(page, goal):
    name = re.search(r'"([^"]+)"', goal)
    if not name:
        raise ValueError(f"click-button goal has no quoted target: {goal}")
    page.request("click", name=name.group(1))
    return {}


def drive_model(command, page, goal, variant):
    result = subprocess.run(
        [str(command)], input=json.dumps({"goal": goal, "host": page.request("host"), "variant": variant}),
        text=True, encoding="utf-8", stdout=subprocess.PIPE, timeout=180, check=True,
    )
    output = json.loads(result.stdout)
    for field in ("mainInputTokens", "childInputTokens", "pageReads"):
        if not isinstance(output.get(field), int) or output[field] < 0:
            raise ValueError(f"Model driver must report a nonnegative {field}")
    if not isinstance(output.get("model"), str) or not output["model"]:
        raise ValueError("Model driver must report the exact model ID")
    return {key: output[key] for key in ("mainInputTokens", "childInputTokens", "pageReads", "model", "summary") if key in output}


def episodes(variant, site, smoke, agent_smoke):
    if smoke:
        yield tasks.ClickButtonTask(1, base_url=urljoin(site, "/miniwob/")), 1, None
        if agent_smoke and variant == "cef-memory":
            yield CatalogTask(1, site, "memory", "cold"), 1, "memory-cold"
            yield CatalogTask(1, site, "memory", "warm"), 1, "memory-warm"
        return
    for seed in range(1, 6):
        if variant != "cef-delta":
            for case in CASES:
                yield case(seed, base_url=urljoin(site, "/miniwob/"), episode_max_time=180_000), seed, None
        if variant in ("cef-memory", "cef-delta"):
            yield CatalogTask(seed, site, "memory", "cold"), seed, "memory-cold"
            yield CatalogTask(seed, site, "memory", "stable"), seed, "memory-stable"
            yield CatalogTask(seed, site, "memory", "warm"), seed, "memory-warm"


def check_lifecycle(page, host, site, variant, workspace, mock):
    task = tasks.ClickButtonTask(2, base_url=urljoin(site, "/miniwob/"))
    goal, _ = task.setup(page)
    mock.pause_action = True
    mock.waiting.clear()
    mock.release.clear()
    try:
        with ThreadPoolExecutor(max_workers=1) as jobs:
            result = jobs.submit(drive, host, goal, variant, "deepseek-official:deepseek-v4-flash", workspace, 25)
            try:
                if not mock.waiting.wait(timeout=12) or not page.request("status")["running"]:
                    raise RuntimeError("The browser child did not hold the tab before takeover")
                page.request("takeover")
                if page.request("status")["running"]:
                    raise RuntimeError("The Browser tab lease survived takeover")
            finally:
                mock.release.set()
            if result.result()["summary"] != "Browser task stopped." or task.validate(page, [])[0] != 0:
                raise RuntimeError("A queued browser action executed after takeover")
    finally:
        mock.pause_action = False
    drive_smoke(page, goal)
    if task.validate(page, [])[0] != 1:
        raise RuntimeError("The Browser tab could not be controlled after takeover")
    crashed = page.request("crash")
    goal, _ = task.setup(page)
    if not crashed or page.request("worker-pid") in (None, crashed):
        raise RuntimeError("The CEF worker did not restart after a crash")
    drive_smoke(page, goal)
    if task.validate(page, [])[0] != 1:
        raise RuntimeError("The recovered CEF tab did not accept a browser action")
    task.teardown()
    return {"takeover": True, "queuedActionSuppressed": True, "workerRecovered": True}


def check_replacement(page, host, site, variant, workspace, mock):
    task = CatalogTask(1, site, "replacement", "verify")
    goal, _ = task.setup(page)
    mock.pause_action = True
    mock.waiting.clear()
    mock.release.clear()
    try:
        with ThreadPoolExecutor(max_workers=1) as jobs:
            result = jobs.submit(drive, host, goal, variant, "deepseek-official:deepseek-v4-flash", workspace, 25)
            try:
                if not mock.waiting.wait(timeout=12):
                    raise RuntimeError("No reference was issued before the fixture replaced the control")
                page.evaluate("() => window.replaceFixtureControl()")
            finally:
                mock.release.set()
            answer = result.result()["summary"]
        if task.validate(page, [{"role": "assistant", "message": answer}])[0] != 1:
            raise RuntimeError(f"Expired ref workflow failed: {mock.errors}")
    finally:
        mock.pause_action = False
        task.teardown()
    return {"expiredRefRejected": True, "replacementClicked": True}


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--miniwob", type=Path, required=True, help="pinned MiniWoB++ checkout")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--model", help="Hydra provider:model used in both the main and browser child sessions")
    parser.add_argument("--driver", type=Path, help="Hydra model driver executable that accepts one JSON task on stdin")
    parser.add_argument("--variant", choices=("electron", "cef-full", "cef-memory", "cef-delta"), action="append")
    parser.add_argument("--smoke", action="store_true", help="keyless click-button wiring check")
    parser.add_argument("--agent-smoke", action="store_true", help="run the Hydra browser subagent with a local scripted model")
    args = parser.parse_args()
    if sys.platform != "win32" or sum(map(bool, (args.smoke, args.agent_smoke, args.driver, args.model))) != 1:
        parser.error("Windows requires exactly one of --smoke, --agent-smoke, --model, or --driver")
    if args.model and not re.fullmatch(r"[^:\s]+:[^:\s]+", args.model):
        parser.error("--model must use provider:model syntax")
    revision = subprocess.check_output(["git", "-C", str(args.miniwob), "rev-parse", "HEAD"], text=True).strip()
    if revision != MINIWOB_REVISION:
        parser.error("MiniWoB++ checkout does not match the pinned revision")
    quick = args.smoke or args.agent_smoke
    variants = args.variant or (["cef-memory"] if args.agent_smoke else ["electron", "cef-full", "cef-memory"])
    if not quick and not args.variant:
        variants.append("cef-delta")
    if args.agent_smoke and "electron" in variants:
        parser.error("--agent-smoke uses the Hydra browser subagent on CEF")
    model_server = LoopbackServer(("127.0.0.1", 0), MockModel) if args.agent_smoke else nullcontext()
    reference_viewports = {}
    with LoopbackServer(("127.0.0.1", 0), partial(FixtureServer, directory=args.miniwob / "miniwob" / "html")) as server, model_server as mock, ExitStack() as shutdown:
        Thread(target=server.serve_forever, daemon=True).start()
        shutdown.callback(server.shutdown)
        site = f"http://127.0.0.1:{server.server_port}"
        if mock:
            mock.errors = []
            mock.pause_action = False
            mock.waiting = Event()
            mock.release = Event()
            Thread(target=mock.serve_forever, daemon=True).start()
            shutdown.callback(mock.shutdown)
        with args.output.open("x", encoding="utf-8") as output:
            for variant in variants:
                with desktop(variant, site, args.smoke, f"http://127.0.0.1:{mock.server_port}" if mock else None) as page, TemporaryDirectory(prefix="hydra-browsergym-workspace-") as workspace:
                    host = page.request("host")
                    api = Hydra(host)
                    recall_sessions = {}
                    if not quick or args.agent_smoke:
                        api.call("settings.update", ns="browser-electron",
                                 patch={"browserPermissions": {"browsing": "allow", "uploads": "block", "downloads": "block"}})
                    for index, (task, seed, phase) in enumerate(episodes(variant, site, quick, args.agent_smoke), 1):
                        started = time.monotonic()
                        row = {"variant": variant, "task": task.get_task_id(), "seed": seed, "phase": phase,
                               "scripted": quick, "score": 0, "terminal": False}
                        try:
                            goal, _ = task.setup(page)
                            episode = (row["task"], seed, phase)
                            viewport = reference_viewports.get(episode)
                            if phase is not None:
                                viewport = reference_viewports.get(("miniwob.click-button", seed, None))
                            row["viewport"] = page.visible_viewport(viewport)
                            if variant == "electron":
                                reference_viewports[episode] = row["viewport"]
                            row["setupMs"] = round((time.monotonic() - started) * 1000)
                            started = time.monotonic()
                            if args.smoke:
                                result = drive_smoke(page, goal)
                            elif args.driver:
                                result = drive_model(args.driver, page, goal, variant)
                            else:
                                if phase is not None and seed not in recall_sessions:
                                    recall_sessions[seed] = api.call("session.create", cwd=workspace)["sessionId"]
                                result = drive(host, goal, variant, args.model or "deepseek-official:deepseek-v4-flash", workspace,
                                               25 if mock else 174, session_id=recall_sessions.get(seed) if phase is not None else None)
                            answer = result.pop("summary", "")
                            row.update(result)
                            row["score"], row["terminal"], _, _ = task.validate(page, [{"role": "assistant", "message": answer}])
                        except (OSError, ValueError, RuntimeError, TimeoutError, subprocess.SubprocessError) as error:
                            row["error"] = str(error)[:400]
                        finally:
                            task.teardown()
                            row["elapsedMs"] = round((time.monotonic() - started) * 1000)
                            output.write(json.dumps(row) + "\n")
                            output.flush()
                        if not quick and (index == 1 or index % 5 == 0):
                            print(f"{variant}: {index} scored episodes", flush=True)
                        if quick and (row["score"] != 1 or not row["terminal"]):
                            raise RuntimeError(f"BrowserGym fixture did not pass: {row}. Model errors: {mock.errors if mock else []}")
                    if mock:
                        print(json.dumps(check_replacement(page, host, site, variant, workspace, mock)))
                        print(json.dumps(check_lifecycle(page, host, site, variant, workspace, mock)))


if __name__ == "__main__":
    main()
