"""Protocol-only checks; native WSL/WebView2 acceptance uses the Windows orchestrator."""
import importlib.util
import hashlib
import json
from pathlib import Path, PurePosixPath
import tempfile
import unittest


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


root = Path(__file__).parent
runner = load("ownership_runner", root / "browser-native-wsl-ownership-smoke.py")
host = load("ownership_host", root / "fixtures/browser-wsl-ownership-host.py")


class ProtocolChecks(unittest.TestCase):
    def test_supported_node_matches_the_cli_engines(self):
        for version in ["v22.19.0", "v22.22.1", "v24.0.0", "v25.1.0"]:
            self.assertTrue(host.supported_node(version), version)
        for version in ["v20.19.0", "v22.18.9", "v23.9.0", "v24.0.0-rc", "node v24.0.0"]:
            self.assertFalse(host.supported_node(version), version)

    def test_cleanup_needs_exact_uuid_profile_and_one_positive_receipt(self):
        path = "/tmp/hydra-wsl-browser-ownership-a3c2fb0a-84be-41c1-a987-41a2f3b06712"
        good = runner.CLEANUP_PREFIX + json.dumps({"profile":path, "removed":True})
        self.assertEqual(runner.parse_cleanup(good)["profile"], path)
        self.assertEqual(host.profile_path(path).as_posix(), path)
        for output in ["", good + "\n" + good,
                       runner.CLEANUP_PREFIX + json.dumps({"profile":path, "removed":False}),
                       runner.CLEANUP_PREFIX + json.dumps({"profile":"/home/user/.hydra", "removed":True})]:
            with self.assertRaises(ValueError):
                runner.parse_cleanup(output)
        for path in ["/tmp/hydra-wsl-browser-ownership-../private", "/tmp/hydra-wsl-browser-ownership-not-a-uuid", "C:/profile"]:
            with self.assertRaises(ValueError):
                host.profile_path(path)

    def test_forwarding_rejects_other_origins_credentials_and_endpoint_paths(self):
        self.assertEqual(runner.loopback_url("http://127.0.0.1:43210"), "http://127.0.0.1:43210")
        for url in ["http://localhost:43210", "http://[::1]:43210", "https://127.0.0.1:43210",
                    "http://user:secret@127.0.0.1:43210", "http://127.0.0.1:43210/other", "http://127.0.0.1:43210?private=1"]:
            with self.assertRaises(ValueError):
                runner.loopback_url(url)

    def test_upload_proof_requires_three_exact_bodies_from_the_private_linux_root(self):
        root = PurePosixPath("/tmp/private-run")
        digest = hashlib.sha256(b"Approved WSL rootfs upload bytes.\n").hexdigest()
        proof = {"approvedPath":str(root / "upload/approved fixture.txt"), "approvedSha256":digest,
                 "receivedSha256":[digest] * 3, "uploads":3, "selections":3, "toolTurns":25, "deferredSourceReplacementVerified":True}
        runner.validate_upload_proof(proof, root)
        for key, value in [("approvedPath", "/home/user/approved fixture.txt"), ("approvedSha256", "0" * 64),
                           ("receivedSha256", [digest] * 2), ("deferredSourceReplacementVerified", False), ("uploads", 2), ("selections", 4), ("toolTurns", 24)]:
            with self.assertRaises(AssertionError, msg=key):
                runner.validate_upload_proof({**proof, key:value}, root)

    def test_mounted_proof_is_bound_to_its_separate_source_and_original_bytes(self):
        root = PurePosixPath("/tmp/private-host")
        source = PurePosixPath("/custom-volume/private-source")
        digest = hashlib.sha256(b"Approved WSL mounted upload bytes.\n").hexdigest()
        proof = {"approvedPath":str(source / "upload/approved fixture.txt"), "approvedSha256":digest,
                 "receivedSha256":[digest] * 3, "uploads":3, "selections":3, "toolTurns":25,
                 "deferredSourceReplacementVerified":True, "sourceMode":"mounted"}
        runner.validate_upload_proof(proof, root, source)
        for key, value in [("approvedPath",str(root / "approved fixture.txt")),
                           ("approvedPath",str(source / "../outside/approved fixture.txt")), ("sourceMode","rootfs"),
                           ("receivedSha256",[digest] * 2), ("deferredSourceReplacementVerified",False)]:
            with self.assertRaises(AssertionError, msg=key):
                runner.validate_upload_proof({**proof, key:value}, root, source)
        with self.assertRaises(AssertionError):
            runner.validate_upload_proof(proof, root)

    def test_mounted_source_cleanup_requires_exact_owner_and_an_empty_directory(self):
        with tempfile.TemporaryDirectory() as name:
            home = Path(name).resolve()
            nonce = "a" * 64
            source = runner.create_mounted_source(home, nonce)
            self.assertEqual(host.validate_upload_source(source, nonce), source)
            with self.assertRaises(ValueError):
                host.validate_upload_source(source, "b" * 64)
            sentinel = home / "keep.txt"
            sentinel.write_text("keep")
            retained = source / "retained.txt"
            retained.write_text("not removed")
            with self.assertRaises(ValueError):
                host.validate_upload_source(source, nonce)
            with self.assertRaises(RuntimeError):
                runner.remove_mounted_source(source, home, nonce)
            self.assertTrue(retained.exists())
            retained.unlink()
            runner.remove_mounted_source(source, home, nonce)
            self.assertFalse(source.exists())
            self.assertEqual(sentinel.read_text(), "keep")

    def test_windows_scratch_cleanup_removes_only_its_owned_directory(self):
        with tempfile.TemporaryDirectory() as name:
            parent = Path(name).resolve()
            owned = Path(tempfile.mkdtemp(prefix="Hydra WSL Browser Ownership ", dir=parent)).resolve()
            (owned / "synthetic.txt").write_text("synthetic Browser profile")
            runner.remove_windows_profile(owned, parent)
            self.assertFalse(owned.exists())
            sentinel = parent / "keep"
            sentinel.mkdir()
            with self.assertRaises(ValueError):
                runner.remove_windows_profile(sentinel, parent)
            self.assertTrue(sentinel.exists())


if __name__ == "__main__":
    unittest.main()
