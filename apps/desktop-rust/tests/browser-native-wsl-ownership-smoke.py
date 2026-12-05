"""Run a real Windows hidden Browser suite with its Host/model/site in one WSL distro."""
import argparse
from collections import deque
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import queue
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request


CLEANUP_PREFIX = "hydra-wsl-browser-ownership-cleanup: "
SUCCESS = "hydra desktop rust: WSL hidden WebView2 Browser ownership smoke passed"
UPLOAD_SUCCESS = "hydra desktop rust: WSL hidden WebView2 Browser upload smoke passed"


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            result.update(block)
    return result.hexdigest()


def parse_cleanup(stdout):
    receipts = [json.loads(line[len(CLEANUP_PREFIX):]) for line in stdout.splitlines() if line.startswith(CLEANUP_PREFIX)]
    if len(receipts) != 1 or receipts[0].get("removed") is not True:
        raise ValueError("Native Linux profile cleanup was not confirmed")
    path = receipts[0].get("profile")
    if not isinstance(path, str) or not re.fullmatch(r"/tmp/hydra-wsl-browser-ownership-[a-f0-9-]{32,36}", path):
        raise ValueError("Unexpected native cleanup profile")
    import uuid
    uuid.UUID(path.removeprefix("/tmp/hydra-wsl-browser-ownership-"))
    return receipts[0]


def validate_upload_proof(proof, root, mounted_source=None):
    source_root = mounted_source if mounted_source is not None else root
    approved = PurePosixPath(proof["approvedPath"])
    assert approved.is_absolute() and ".." not in approved.parts and source_root in approved.parents and approved.name == "approved fixture.txt"
    mode = "mounted" if mounted_source is not None else "rootfs"
    assert proof.get("sourceMode", "rootfs") == mode
    contents = b"Approved WSL mounted upload bytes.\n" if mounted_source is not None else b"Approved WSL rootfs upload bytes.\n"
    expected_hash = hashlib.sha256(contents).hexdigest()
    assert proof["approvedSha256"] == expected_hash and proof["receivedSha256"] == [expected_hash] * 3
    assert proof["uploads"] == 3 and proof["selections"] == 3 and proof["toolTurns"] == 25
    assert proof["deferredSourceReplacementVerified"] is True


def create_mounted_source(home, nonce):
    source = home / "mounted upload source"
    source.mkdir()
    (source / ".hydra-upload-owner").write_text(nonce, encoding="ascii")
    return source


def remove_mounted_source(source, home, nonce):
    if source != home / "mounted upload source" or source.resolve().parent != home or source.is_symlink():
        raise ValueError("Unexpected mounted upload source directory")
    if getattr(source.lstat(), "st_file_attributes", 0) & 0x400:
        raise ValueError("Mounted upload source must not be a reparse point")
    marker = source / ".hydra-upload-owner"
    if marker.is_symlink() or marker.read_text(encoding="ascii") != nonce:
        raise ValueError("The mounted upload source owner changed")
    if list(source.iterdir()) != [marker]:
        raise RuntimeError("Mounted upload source files remain after the sidecar stopped")
    marker.unlink()
    source.rmdir()
    assert not os.path.lexists(source)


def loopback_url(value, path=""):
    from urllib.parse import urlsplit
    parsed = urlsplit(value)
    if parsed.scheme != "http" or parsed.hostname != "127.0.0.1" or not parsed.port or parsed.username or parsed.password:
        raise ValueError("The fixture must bind Linux IPv4 loopback")
    if parsed.path != path or parsed.query or parsed.fragment:
        raise ValueError("Unexpected fixture endpoint")
    return value


def forwarding(ready):
    nonce = ready["nonce"]
    base = loopback_url(ready["fixture"])
    health = loopback_url(ready["health"], "/ownership-health/" + nonce)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    error = None
    for _ in range(50):
        try:
            with opener.open(health, timeout=2) as response:
                proof = json.load(response)
            if proof != {"nonce":nonce, "fixture":base, "platform":"linux", "bind":"127.0.0.1"}:
                raise ValueError("Windows forwarding reached another fixture")
            with opener.open(base + ("/upload/idle" if ready.get("suite") == "upload" else "/ownership/hold-state"), timeout=2) as response:
                if json.load(response) != {"pending":False}:
                    raise ValueError("Ownership fixture is not idle")
            return
        except (OSError, urllib.error.URLError) as failure:
            error = failure
            time.sleep(0.1)
    raise RuntimeError("Windows localhost forwarding to this WSL fixture is unavailable") from error


def remove_windows_profile(home, parent):
    if home.parent != parent or home.resolve().parent != parent or not home.name.startswith("Hydra WSL Browser Ownership "):
        raise ValueError("Refusing cleanup outside the private Windows fixture directory")
    for count in range(21):
        try:
            shutil.rmtree(home)
            break
        except OSError:
            if count == 20:
                raise
            time.sleep(0.2)
    if os.path.lexists(home):
        raise RuntimeError("Windows Browser profile was not removed")


class Protocol:
    def __init__(self, process):
        self.process = process
        self.pending = queue.Queue()
        self.lines = []
        self.errors = deque(maxlen=40)
        def stdout():
            for line in iter(process.stdout.readline, ""):
                self.lines.append(line)
                self.pending.put(line)
            self.pending.put(None)
        def stderr():
            for line in iter(process.stderr.readline, ""):
                self.errors.append(line)
        self.threads = [threading.Thread(target=stdout, daemon=True), threading.Thread(target=stderr, daemon=True)]
        for thread in self.threads:
            thread.start()

    def receive(self, event, timeout):
        try:
            line = self.pending.get(timeout=timeout)
        except queue.Empty as error:
            raise TimeoutError("WSL fixture did not produce " + event) from error
        if line is None:
            raise RuntimeError("WSL fixture exited before " + event + ": " + "".join(self.errors)[-4000:])
        value = json.loads(line)
        if value.get("event") != event:
            raise RuntimeError("Unexpected WSL fixture receipt: " + line[:4000])
        return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--native-sha256", required=True)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--cli-sha256", required=True)
    parser.add_argument("--windows-cli", type=Path, required=True)
    parser.add_argument("--distro", required=True)
    parser.add_argument("--fixture-root", type=Path, required=True, help="Disposable Windows scratch root, preferably D:")
    parser.add_argument("--linux-fixture-root", default="/tmp")
    parser.add_argument("--suite", choices=["ownership", "upload"], default="ownership")
    parser.add_argument("--upload-source", choices=["rootfs", "mounted"], default="rootfs")
    args = parser.parse_args()
    sources = [Path(__file__), Path(__file__).with_name("fixtures") / "browser-wsl-ownership-host.py",
               Path(__file__).with_name("fixtures") / "browser-wsl-ownership-server.mjs",
               Path(__file__).with_name("fixtures") / ("browser-native-upload-server.mjs" if args.suite == "upload" else "browser-native-ownership-server.mjs")]
    source_hashes = {path.name:digest(path) for path in sources}
    if sys.platform != "win32":
        raise RuntimeError("Run the orchestrator on Windows")
    for value in [args.native_sha256, args.cli_sha256]:
        if not re.fullmatch(r"[a-f0-9]{64}", value):
            raise ValueError("Expected an explicit SHA-256")
    for path in [args.native, args.archive, args.windows_cli, args.fixture_root]:
        if not path.is_absolute():
            raise ValueError("All Windows fixture paths must be absolute")
    assert args.native.is_file() and args.windows_cli.is_file()
    assert digest(args.native) == args.native_sha256, "Unexpected native candidate"
    assert digest(args.archive) == args.cli_sha256, "Unexpected CLI archive"
    if not args.distro or any(ord(character) < 32 for character in args.distro):
        raise ValueError("Invalid distro")
    linux_root = PurePosixPath(args.linux_fixture_root)
    if not linux_root.is_absolute() or ".." in linux_root.parts:
        raise ValueError("Linux fixture root must be absolute")
    executable = Path(os.environ["SystemRoot"]) / "System32/wsl.exe"
    creation = subprocess.CREATE_NO_WINDOW
    environment = {key: value for key, value in os.environ.items()
                   if not key.upper().startswith(("HYDRA_", "DEEPSEEK_", "OPENAI_"))
                   and key.upper() not in ("WSLENV", "NODE_OPTIONS") and not re.search(r"KEY|TOKEN|SECRET|PASSWORD", key, re.I)}
    def linux_path(path):
        result = subprocess.run([str(executable), "--distribution", args.distro, "--exec", "wslpath", "-u", str(path.resolve())],
                                env=environment, creationflags=creation, capture_output=True, text=True, encoding="utf-8", timeout=20, check=True)
        value = result.stdout.strip()
        if not value.startswith("/") or any(ord(character) < 32 for character in value):
            raise ValueError("WSL did not resolve one absolute path")
        return value
    helper = linux_path(Path(__file__).with_name("fixtures") / "browser-wsl-ownership-host.py")
    archive = linux_path(args.archive)
    if args.upload_source == "mounted" and (args.suite != "upload" or args.fixture_root.resolve().drive.casefold() != "d:"):
        raise ValueError("Mounted upload fixtures require the upload suite and private D: scratch")
    if args.upload_source == "mounted" and linux_root != PurePosixPath("/tmp"):
        raise ValueError("Mounted upload fixtures keep the Linux Host under /tmp")
    args.fixture_root.mkdir(parents=True, exist_ok=True)
    parent = args.fixture_root.resolve()
    home = Path(tempfile.mkdtemp(prefix="Hydra WSL Browser Ownership ", dir=parent)).resolve()
    assert home.parent == parent
    nonce = secrets.token_hex(32)
    setup = None
    channel = None
    cleanup = None
    native_cleanup = None
    ready = None
    source_directory = None
    source_linux = None
    source_removed = False
    try:
        if args.upload_source == "mounted":
            source_directory = create_mounted_source(home, nonce)
            source_linux = linux_path(source_directory)
        command = [str(executable), "--distribution", args.distro, "--cd", "~", "--exec", "/bin/sh", "-lc",
                   'exec python3 "$@"', "hydra-wsl-ownership-fixture", helper, archive, args.cli_sha256,
                   "--hold-entry", "--fixture-root", str(linux_root), "--nonce", nonce, "--suite", args.suite]
        if source_linux is not None:
            command += ["--upload-source-dir", source_linux]
        setup = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, encoding="utf-8", errors="replace", env=environment, creationflags=creation)
        channel = Protocol(setup)
        ready = channel.receive("ready", 160)
        assert ready["nonce"] == nonce and ready["cliSha256"] == args.cli_sha256
        assert ready["platform"] == "linux" and ready["bind"] == "127.0.0.1" and ready["suite"] == args.suite
        assert ready.get("uploadSourceDirectory") == source_linux
        root = PurePosixPath(ready["root"])
        assert root.parent == linux_root and root.name.startswith("hydra WSL ownership ")
        assert ready["entry"] == str(root / "isolated npm/node_modules/@hydraharness/harness/lib/bin.js")
        forwarding(ready)
        print(json.dumps({"windowsLocalhostForwarding":True, "distro":args.distro, "node":ready["node"]}), flush=True)
        env = {**environment, "HYDRA_HOME":str(home), "HYDRA_AGENTS_HOME":str(home / ".agents"),
               "TEMP":str(home), "TMP":str(home), "TMPDIR":str(home), "HYDRA_TELEMETRY_DISABLED":"1",
               "HYDRA_DESKTOP_CLI_ENTRY":str(args.windows_cli.resolve()), "HYDRA_DESKTOP_BROWSER_FIXTURE":ready["fixture"] + "/"}
        launch = subprocess.run([str(args.native.resolve()), "--smoke-wsl-browser-" + args.suite, args.distro,
                                 "--cli-entry", ready["entry"]], env=env, cwd=home, capture_output=True,
                                text=True, encoding="utf-8", errors="replace", creationflags=creation, timeout=150)
        print(launch.stdout, end="", flush=True)
        print(launch.stderr, end="", file=sys.stderr, flush=True)
        assert launch.returncode == 0, "Native WSL Browser ownership command failed"
        expected = UPLOAD_SUCCESS if args.suite == "upload" else SUCCESS
        browser_marker = "hidden WebView2 Agent upload approval passed" if args.suite == "upload" else "hidden WebView2 Browser agent smoke passed"
        assert expected in launch.stdout and browser_marker in launch.stdout
        native_cleanup = parse_cleanup(launch.stdout)
        setup.stdin.write(json.dumps({"command":"verify", "profile":native_cleanup["profile"]}) + "\n")
        setup.stdin.flush()
        checked = channel.receive("verified", 25)
        assert checked["nonce"] == nonce and checked["fixtureVerified"] is True and checked["profileRemoved"] is True
        assert checked["profile"] == native_cleanup["profile"]
        if args.suite == "upload":
            validate_upload_proof(checked["upload"], root, PurePosixPath(source_linux) if source_linux is not None else None)
            spool = home / "browser-fixture" / "upload-spool"
            assert spool.is_dir() and not (spool.lstat().st_file_attributes & 0x400), "Missing private native upload spool"
            assert not list(spool.iterdir()), "The native upload spool retained files after Desktop exit"
    finally:
        try:
            if setup is not None:
                if setup.stdin:
                    setup.stdin.close()
                try:
                    setup.wait(timeout=35)
                except subprocess.TimeoutExpired:
                    setup.terminate()
                    setup.wait(timeout=10)
                    raise RuntimeError("The WSL prefix holder did not acknowledge cleanup")
                finally:
                    for thread in channel.threads:
                        thread.join(timeout=2)
                values = [json.loads(line) for line in channel.lines]
                receipts = [value for value in values if value.get("event") == "cleanup"]
                if setup.returncode != 0:
                    raise RuntimeError("WSL fixture rejected the run: " + "".join(channel.errors)[-4000:])
                assert len(receipts) == 1
                cleanup = receipts[0]
                assert cleanup["nonce"] == nonce and cleanup["cliSha256"] == args.cli_sha256
                assert cleanup["privatePrefixRemoved"] is True and cleanup["fixtureStopped"] is True
                if source_directory is not None:
                    assert cleanup["uploadSourceFilesRemoved"] is True
        finally:
            try:
                if source_directory is not None:
                    remove_mounted_source(source_directory, home, nonce)
                    source_removed = True
                    print(json.dumps({"event":"mounted-upload-source-cleanup", "directory":str(source_directory),
                                      "linuxDirectory":source_linux, "removedBeforeWindowsProfileCleanup":True}), flush=True)
            finally:
                remove_windows_profile(home, parent)
    assert native_cleanup is not None and cleanup is not None
    assert source_hashes == {path.name:digest(path) for path in sources}, "Fixture sources changed during the run"
    print(json.dumps({"distro":args.distro, "node":ready["node"], "cliSha256":args.cli_sha256,
                      "nativeSha256":args.native_sha256, "windowsLocalhostForwarding":True,
                      "fixtureSourceSha256":source_hashes, "uploadSourceMode":args.upload_source,
                      **({"mountedSourceDirectory":source_linux,"mountedWindowsSourceDirectory":str(source_directory),"mountedSourceRemovedBeforeProfileRemoval":source_removed,
                          "linuxPrefixRoot":str(root),"linuxHostProfile":native_cleanup["profile"]} if source_directory is not None else {}), "suite":args.suite, "nativeOwnershipVerified":args.suite == "ownership", "nativeUploadVerified":args.suite == "upload",
                      **({"upload":checked["upload"],"productSpoolEmptyBeforeProfileRemoval":True} if args.suite == "upload" else {}), "fixtureReceiptsVerified":True,
                      "linuxProfileRemoved":True, "privatePrefixRemoved":True, "windowsProfileRemoved":True}), flush=True)


if __name__ == "__main__":
    main()
