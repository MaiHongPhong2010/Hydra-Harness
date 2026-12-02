"""Rehearse Electron -> packed Rust -> Electron with an isolated Linux profile."""
import argparse
from contextlib import contextmanager
import ctypes
import hashlib
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
from threading import Thread
import time
import urllib.error
import urllib.request

from profile_account_fixture import ProfileAccountFixture


BASELINE = "a18b7be76e271842e994c9af037b7ff6241fde8d"
KEY_REF = "DEEPSEEK_API_KEY"
FIXTURE_KEY = "desktop-rollback-fixture"
REPLY = "The profile fixture is complete."
INSTRUCTIONS = "Workspace instructions from Electron.\n"
APP_PREFERENCES = {"terminalShell": "/bin/bash", "fullView": True}
BROWSER_PREFERENCES = {
    "webDestination": "system", "localDestination": "hydra", "askWhereToSave": True,
    "browserPermissions": {"browsing": "block", "downloads": "ask", "uploads": "block"},
}
NO_PROXY = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def until(label, check, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = check()
        if result is not None and result is not False:
            return result
        time.sleep(0.1)
    raise AssertionError(f"timed out waiting for {label}")


def environment(root, base_url):
    inherited = ("PATH", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "CHOKIDAR_USEPOLLING")
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700, exist_ok=True)
    return {
        **{name: os.environ[name] for name in inherited if name in os.environ},
        "HOME": str(root),
        "HYDRA_HOME": str(root / "home"),
        "HYDRA_AGENTS_HOME": str(root / "agents"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_DATA_HOME": str(root / "data"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "XDG_RUNTIME_DIR": str(runtime),
        "GDK_BACKEND": "x11",
        "LANG": "C.UTF-8",
        "HYDRA_TELEMETRY_DISABLED": "1",
        "DEEPSEEK_BASE_URL": base_url,
    }


def rpc(address, method, **payload):
    request = urllib.request.Request(address + "/api/" + method, data=json.dumps({
        "type": "client-request", "rpcId": "desktop-profile-rollback", "method": method, "payload": payload,
    }).encode(), headers={"Content-Type": "application/json"})
    with NO_PROXY.open(request, timeout=5) as response:
        message = json.load(response)
    assert message["rpcId"] == "desktop-profile-rollback", method
    result = message["result"]
    assert result["ok"], f"{method} failed with {result.get('error', {}).get('code')}"
    return result["value"]


def live_group_pids(group):
    listing = subprocess.check_output(["ps", "-eo", "pid=,pgid=,stat="], text=True)
    return {pid for pid, pgid, stat in (line.split() for line in listing.splitlines())
            if int(pgid) == group and not stat.startswith("Z")}


def owned_hosts(group):
    pids = live_group_pids(group)
    sockets = subprocess.check_output(["ss", "-Hltnp"], text=True)
    for line in sockets.splitlines():
        owners = pids.intersection(re.findall(r"\bpid=(\d+),", line))
        if owners:
            match = re.fullmatch(r"127\.0\.0\.1:(\d+)", line.split()[3])
            if match:
                yield f"http://127.0.0.1:{match[1]}", owners


def ready_host(desktop, label):
    assert desktop.poll() is None, f"{label} exited before readiness ({desktop.returncode})"
    for address, owners in owned_hosts(desktop.pid):
        try:
            with NO_PROXY.open(address, timeout=1) as response:
                if b"__HYDRA_BOOT__" not in response.read():
                    continue
            rpc(address, "workspace.list")
            return address, owners
        except (OSError, ValueError):
            continue
    return None


def visible_window():
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    for identifier in re.findall(r'^\s*(0x[\da-f]+) "Hydra Harness":', tree, re.MULTILINE | re.IGNORECASE):
        window = subprocess.check_output(["xwininfo", "-id", identifier], text=True)
        if "Map State: IsViewable" in window:
            return ctypes.c_ulong(int(identifier, 16))
    return None


@contextmanager
def desktop_phase(label, command, workspace, env, keyboard, rust_binary=None):
    print(f"{label}: starting", flush=True)
    desktop = subprocess.Popen(command, cwd=workspace, env=env, start_new_session=True)
    try:
        address, owners = until(f"{label} Host", lambda: ready_host(desktop, label), timeout=95)
        window = until(f"{label} window", visible_window)
        if rust_binary is not None:
            executables = set()
            for pid in live_group_pids(desktop.pid):
                try:
                    executables.add(Path(f"/proc/{pid}/exe").readlink())
                except OSError:
                    continue
            assert rust_binary in executables, "the installed CLI did not launch the selected Rust executable"
            assert all(path.name.lower() != "electron" for path in executables), "Rust Desktop launched Electron"
            print("Installed Rust: selected native executable is running without an Electron process", flush=True)
        yield address
        keyboard.press(["Control_L", "w"], window)
        assert desktop.wait(timeout=20) == 0, f"{label} did not close cleanly"
        until(f"{label} Host process exit", lambda: not owners.intersection(live_group_pids(desktop.pid)), timeout=10)
        try:
            NO_PROXY.open(address, timeout=2).close()
        except urllib.error.URLError:
            pass
        else:
            raise AssertionError(f"{label} left its Host listener running")
        print(f"{label}: Host and window closed cleanly", flush=True)
    finally:
        if desktop.poll() is None:
            os.killpg(desktop.pid, signal.SIGTERM)
            try:
                desktop.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(desktop.pid, signal.SIGKILL)
                desktop.wait()


def fingerprint(directory):
    return {
        str(path.relative_to(directory)): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in directory.rglob("*") if not path.is_symlink() and path.is_file()
    }


def prompt(address, session, message):
    previous = json.dumps(rpc(address, "session.history", sessionId=session, maxMessages=20)).count(REPLY)
    rpc(address, "session.prompt", sessionId=session, mode="queue", content=[{"type": "text", "text": message}])

    def completed():
        history = json.dumps(rpc(address, "session.history", sessionId=session, maxMessages=20))
        row = next(item for item in rpc(address, "session.list")["items"] if item["sessionId"] == session)
        return message in history and history.count(REPLY) > previous and not row["running"]

    until(message, completed, timeout=30)


def browser_settings(address):
    return next(row for row in rpc(address, "settings.describe")["namespaces"] if row["ns"] == "browser-electron")


def verify(address, workspace, workspace_id, session, expected_title, expected_prompt):
    project = next(item for item in rpc(address, "workspace.list")["items"] if item["workspaceId"] == workspace_id)
    assert project["path"] == str(workspace) and session in project["sessionIds"], "workspace session association changed"
    history = json.dumps(rpc(address, "session.history", sessionId=session, maxMessages=20))
    assert all(text in history for text in (expected_title, expected_prompt, REPLY)), "chat history or title changed"
    namespaces = {row["ns"]: row["value"] for row in rpc(address, "settings.describe")["namespaces"]}
    assert all(namespaces["desktop-ui"][key] == value for key, value in APP_PREFERENCES.items()), "desktop settings changed"
    credential = rpc(address, "credentials.describe", refs=[KEY_REF])["credentials"][KEY_REF]
    assert credential["configured"] and credential["writable"] and credential["source"] != "env", "saved credential is unavailable"
    assert rpc(address, "settings.workspaceStatus", workspaceId=workspace_id)["trusted"], "workspace trust changed"
    saved = rpc(address, "settings.readInstructions", workspaceId=workspace_id, layer="shared")
    assert saved["content"] == INSTRUCTIONS, "workspace instructions changed"
    assert (workspace / ".hydra" / "AGENTS.md").read_text() == INSTRUCTIONS


def rehearse(args, root, base_url, account_url, keyboard):
    old = root / "original"
    migrated = old if args.in_place else root / "migrated"
    workspace = root / "stable workspace"
    old.mkdir()
    migrated.mkdir(exist_ok=True)
    workspace.mkdir()
    downloads = root / "downloads chosen in Rust"
    downloads.mkdir()
    changed_browser = {
        "localDestination": "system", "downloadDirectory": str(downloads), "askWhereToSave": False,
        "browserPermissions": {**BROWSER_PREFERENCES["browserPermissions"], "downloads": "allow"},
    }
    old_env = environment(old, base_url)
    migrated_env = environment(migrated, base_url)
    electron = args.baseline / "apps/desktop/node_modules/electron/dist/electron"
    legacy = [str(electron), "--password-store=basic", "--disable-background-networking", str(args.baseline / "apps/desktop")]
    old_env["HYDRA_DESKTOP_CLI_ENTRY"] = str(args.baseline / "apps/cli/lib/bin.js")
    rust = ["node", str(args.installed_cli), "desktop"]

    def browser_account(phase, home, env):
        subprocess.run([str(electron), str(Path(__file__).with_name("electron-bookmark.cjs")), str(args.baseline),
                        str(home / "desktop-electron"), account_url, phase], env=env, check=True, timeout=45)

    with desktop_phase("Original Electron", legacy, workspace, old_env, keyboard) as address:
        workspace_id = rpc(address, "workspace.create", path=str(workspace))["workspace"]["workspaceId"]
        rpc(address, "settings.setWorkspaceTrust", workspaceId=workspace_id, trusted=True)
        rpc(address, "settings.writeInstructions", workspaceId=workspace_id, layer="shared", content=INSTRUCTIONS)
        row = next(row for row in rpc(address, "settings.describe")["namespaces"] if row["ns"] == "desktop-ui")
        rpc(address, "settings.update", ns="desktop-ui", expectedRevision=row["revision"], patch=APP_PREFERENCES)
        rpc(address, "settings.update", ns="browser-electron", expectedRevision=browser_settings(address)["revision"],
            patch=BROWSER_PREFERENCES)
        rpc(address, "credentials.set", ref=KEY_REF, value=FIXTURE_KEY)
        session = rpc(address, "session.create", workspaceId=workspace_id)["sessionId"]
        rpc(address, "session.selectModel", sessionId=session, provider="deepseek-official", model="deepseek-v4-flash")
        rpc(address, "session.rename", sessionId=session, title="Original Electron chat")
        prompt(address, session, "Prompt before the desktop upgrade.")
        verify(address, workspace, workspace_id, session, "Original Electron chat", "Prompt before the desktop upgrade.")

    old_home = old / "home"
    copied_home = migrated / "home"
    browser_account("rollback-sign-in", old_home, old_env)
    if not args.in_place:
        old_snapshot = fingerprint(old_home)
        shutil.copytree(old_home, copied_home, symlinks=True)
    legacy_tree = fingerprint(copied_home / "desktop-electron")
    assert legacy_tree, "Electron did not persist a native profile"
    with desktop_phase("Installed Rust", rust, workspace, {**migrated_env, "HYDRA_DESKTOP_RUST_BIN": str(args.rust)},
                       keyboard, rust_binary=args.rust) as address:
        verify(address, workspace, workspace_id, session, "Original Electron chat", "Prompt before the desktop upgrade.")
        browser = browser_settings(address)
        assert all(browser["value"][key] == value for key, value in BROWSER_PREFERENCES.items()), "Rust lost the Electron Browser preferences"
        rpc(address, "settings.mutate", ns="browser-electron", expectedRevision=browser["revision"],
            ops=[{"op": "set", "path": [key], "value": value} for key, value in changed_browser.items()])
        rpc(address, "session.rename", sessionId=session, title="Chat renamed in Rust")
        prompt(address, session, "Prompt after moving to Rust.")
    assert legacy_tree == fingerprint(copied_home / "desktop-electron"), "Rust changed the Electron native profile"

    with desktop_phase("Rollback to Electron", legacy, workspace,
                       {**migrated_env, "HYDRA_DESKTOP_CLI_ENTRY": old_env["HYDRA_DESKTOP_CLI_ENTRY"]}, keyboard) as address:
        verify(address, workspace, workspace_id, session, "Chat renamed in Rust", "Prompt after moving to Rust.")
        expected_browser = {**BROWSER_PREFERENCES, **changed_browser}
        actual_browser = browser_settings(address)["value"]
        assert all(actual_browser[key] == value for key, value in expected_browser.items()), "Electron lost Browser preferences after rollback"
        prompt(address, session, "Prompt after rollback to Electron.")
    browser_account("rollback-account", copied_home, migrated_env)
    if not args.in_place:
        assert old_snapshot == fingerprint(old_home), "the original profile changed during rehearsal"
    print(f"Shared chat and settings survived all three phases. Rust preserved {len(legacy_tree)} Electron profile files.")


if __name__ == "__main__":
    if "--private-display" not in sys.argv:
        os.execvp("dbus-run-session", ["dbus-run-session", "--", "xvfb-run", "-a",
                                      sys.executable, "-B", __file__, "--private-display", *sys.argv[1:]])
    from hotkeys import REPO, X11

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--private-display", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--baseline", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--installed-cli", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--rust", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--in-place", action="store_true", help="reuse the same isolated profile without copying it")
    args = parser.parse_args()
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=args.baseline, text=True).strip()
    assert commit == BASELINE, f"expected the pinned Electron baseline {BASELINE}"
    subprocess.run(["git", "diff", "--exit-code", "HEAD", "--", "apps/desktop", "apps/cli", "packages"],
                   cwd=args.baseline, check=True, stdout=subprocess.DEVNULL)
    assert "node_modules/@hydraharness/harness/lib/bin.js" in args.installed_cli.as_posix(), "expected an installed npm CLI"
    keyboard = X11()
    with tempfile.TemporaryDirectory(prefix="hydra-desktop-rollback-") as directory, ThreadingHTTPServer(
        ("127.0.0.1", 0), ProfileAccountFixture
    ) as account, subprocess.Popen(
        ["node", "--import", "tsx/esm", str(REPO / "packages/test-support/llm-mock-server/src/bin.ts"),
         "--sequence", "success,success,success", "--port", "0", "--api-key", FIXTURE_KEY, "--success-text", REPLY],
        cwd=REPO, stdout=subprocess.PIPE, text=True,
    ) as mock:
        server_thread = Thread(target=account.serve_forever, daemon=True)
        server_thread.start()
        try:
            assert select.select([mock.stdout], [], [], 10)[0], "mock provider did not start"
            provider = json.loads(mock.stdout.readline())
            assert provider["type"] == "ready"
            rehearse(args, Path(directory), provider["baseURL"], f"http://127.0.0.1:{account.server_port}", keyboard)
        finally:
            account.shutdown()
            server_thread.join()
            mock.terminate()
            keyboard.close()
