"""Hold a private Linux CLI prefix and Browser fixture until Windows verification ends."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import tempfile
import time


def supported_node(value):
    match = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", value)
    return bool(match and (int(match[1]) >= 24 or (int(match[1]) == 22 and int(match[2]) >= 19)))


def profile_path(value):
    if not isinstance(value, str) or not re.fullmatch(r"/tmp/hydra-wsl-browser-ownership-[a-f0-9-]{32,36}", value):
        raise ValueError("Unexpected native ownership profile path")
    import uuid
    uuid.UUID(value.removeprefix("/tmp/hydra-wsl-browser-ownership-"))
    return Path(value)


def read_line(process, timeout):
    if not select.select([process.stdout], [], [], timeout)[0]:
        raise TimeoutError("Linux ownership fixture did not answer")
    line = process.stdout.readline()
    if not line:
        raise RuntimeError("Linux ownership fixture exited before its receipt")
    value = json.loads(line)
    if value.get("event") == "fixture-error":
        raise RuntimeError(value["message"])
    return value


def validate_upload_source(path, nonce):
    if not path.is_absolute() or path.is_symlink() or path.resolve(strict=True) != path:
        raise ValueError("Expected a canonical owned upload source directory")
    marker = path / ".hydra-upload-owner"
    if marker.is_symlink() or marker.read_text(encoding="ascii") != nonce or list(path.iterdir()) != [marker]:
        raise ValueError("The upload source directory is not empty and nonce-owned")
    return path


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("archive", type=Path)
    parser.add_argument("sha256")
    parser.add_argument("--hold-entry", action="store_true", required=True)
    parser.add_argument("--fixture-root", type=Path, default=Path("/tmp"))
    parser.add_argument("--nonce", required=True)
    parser.add_argument("--suite", choices=["ownership", "upload"], default="ownership")
    parser.add_argument("--upload-source-dir", type=Path)
    args = parser.parse_args()
    if sys.platform != "linux":
        raise RuntimeError("Run this helper inside the selected WSL distro")
    if not re.fullmatch(r"[a-f0-9]{64}", args.nonce):
        raise ValueError("Invalid forwarding nonce")
    upload_source = args.upload_source_dir
    if upload_source is not None:
        if args.suite != "upload":
            raise ValueError("A mounted source requires the upload suite")
        validate_upload_source(upload_source, args.nonce)
    digest = hashlib.sha256(args.archive.read_bytes()).hexdigest()
    if digest != args.sha256:
        raise ValueError("Unexpected CLI archive")
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("HYDRA_") and key not in ("NODE_OPTIONS", "WSLENV")
           and not re.search(r"KEY|TOKEN|SECRET|PASSWORD", key, re.I)}
    version = subprocess.check_output(["node", "--version"], env=env, text=True).strip()
    if not supported_node(version):
        raise RuntimeError("The WSL login-shell Node must satisfy ^22.19 || >=24")
    parent = args.fixture_root.resolve(strict=True)
    if not parent.is_absolute():
        raise ValueError("Linux fixture root must be absolute")
    root = None
    sidecar = None
    stopped = False
    verified = False
    source_removed = False
    try:
        with tempfile.TemporaryDirectory(prefix="hydra WSL ownership ", dir=parent) as name:
            root = Path(name).resolve()
            assert root.parent == parent
            prefix = root / "isolated npm"
            prefix.mkdir()
            private_home = root / "home"
            private_home.mkdir()
            user_config, global_config = root / "npm-user.rc", root / "npm-global.rc"
            user_config.touch(mode=0o600)
            global_config.touch(mode=0o600)
            env.update(HOME=str(private_home), TMPDIR=str(root), npm_config_cache=str(root / "npm-cache"),
                       NPM_CONFIG_USERCONFIG=str(user_config), NPM_CONFIG_GLOBALCONFIG=str(global_config), HYDRA_TELEMETRY_DISABLED="1")
            install = subprocess.run(["npm", "install", "--prefix", str(prefix), "--ignore-scripts", "--no-audit", "--no-fund",
                                      "--package-lock=false", str(args.archive)], cwd=root, env=env,
                                     capture_output=True, text=True, timeout=120)
            if install.returncode:
                raise RuntimeError(install.stderr[-4000:] + install.stdout[-4000:])
            entry = prefix / "node_modules/@hydraharness/harness/lib/bin.js"
            assert entry.is_file(), "Installed CLI entry is missing"
            sidecar_arguments = ["node", str(Path(__file__).with_name("browser-wsl-ownership-server.mjs")), args.nonce, args.suite]
            if upload_source is not None:
                sidecar_arguments.append(str(upload_source))
            sidecar = subprocess.Popen(sidecar_arguments,
                                       cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=sys.stderr, text=True, encoding="utf-8", bufsize=1)
            try:
                ready = read_line(sidecar, 20)
                assert ready["event"] == "fixture-ready" and ready["nonce"] == args.nonce and ready["suite"] == args.suite
                assert ready.get("uploadSourceDirectory") == (str(upload_source) if upload_source is not None else None)
                assert ready["platform"] == "linux" and ready["bind"] == "127.0.0.1" and ready["node"] == version
                print(json.dumps({**ready, "event":"ready", "entry":str(entry), "root":str(root), "cliSha256":digest}), flush=True)
                for line in sys.stdin:
                    command = json.loads(line)
                    assert command["command"] == "verify"
                    assert not verified
                    profile = profile_path(command.get("profile"))
                    sidecar.stdin.write(json.dumps({"command":"verify"}) + "\n")
                    sidecar.stdin.flush()
                    receipt = read_line(sidecar, 20)
                    assert receipt["event"] == "fixture-verified" and receipt["verified"] is True and receipt["nonce"] == args.nonce
                    for _ in range(100):
                        if not os.path.lexists(profile):
                            break
                        time.sleep(0.05)
                    assert not os.path.lexists(profile), "Native Linux profile was not removed"
                    assert entry.is_file(), "Native launch modified the private installed CLI"
                    verified = True
                    print(json.dumps({"event":"verified", "nonce":args.nonce, "fixtureVerified":True,
                                      "profile":str(profile), "profileRemoved":True,
                                      **({"upload":receipt["upload"]} if args.suite == "upload" else {})}), flush=True)
            finally:
                if sidecar.poll() is None:
                    sidecar.stdin.close()
                try:
                    sidecar.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    sidecar.terminate()
                    sidecar.wait(timeout=5)
                stopped = sidecar.poll() is not None
                if upload_source is not None and stopped:
                    validate_upload_source(upload_source, args.nonce)
                    source_removed = True
                if verified:
                    assert sidecar.returncode == 0, "Ownership fixture shutdown failed"
    finally:
        if root is not None:
            print(json.dumps({"event":"cleanup", "nonce":args.nonce, "cliSha256":digest, "node":version,
                              "privatePrefixRemoved":not os.path.lexists(root), "fixtureStopped":stopped,
                              **({"uploadSourceFilesRemoved":source_removed} if upload_source is not None else {})}), flush=True)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    main()
