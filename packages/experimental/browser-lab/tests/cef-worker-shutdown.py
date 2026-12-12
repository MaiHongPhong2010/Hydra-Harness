"""Exercise an unpresented Windows CEF worker and its permission teardown."""

import argparse
import csv
import ctypes
from ctypes import wintypes
from functools import cache
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import msvcrt
import os
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from uuid import uuid4


@cache
def current_user_sid():
    result = subprocess.run([str(Path(os.environ['SystemRoot']) / 'System32/whoami.exe'), '/user', '/fo', 'csv', '/nh'],
                            check=True, capture_output=True, text=True, creationflags=subprocess.CREATE_NO_WINDOW)
    return next(csv.reader(result.stdout.splitlines()))[1]


def user_security_descriptor():
    """Return a LocalFree-owned descriptor for the fixture user and SYSTEM at medium integrity."""
    security = ctypes.WinDLL('advapi32', use_last_error=True)
    security.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = [
        wintypes.LPCWSTR, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p), ctypes.c_void_p]
    descriptor = ctypes.c_void_p()
    sddl = f'D:P(A;;GA;;;{current_user_sid()})(A;;GA;;;SY)S:(ML;;NW;;;ME)'
    if not security.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, ctypes.byref(descriptor), None):
        raise ctypes.WinError(ctypes.get_last_error())
    return descriptor


class MandatoryLabel(ctypes.Structure):
    _fields_ = [('sid', ctypes.c_void_p), ('attributes', wintypes.DWORD)]


class SecurityAttributes(ctypes.Structure):
    _fields_ = [("length", wintypes.DWORD), ("descriptor", ctypes.c_void_p), ("inherit", wintypes.BOOL)]


class StartupInfo(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("reserved", wintypes.LPWSTR), ("desktop", wintypes.LPWSTR),
                ("title", wintypes.LPWSTR), ("x", wintypes.DWORD), ("y", wintypes.DWORD),
                ("width", wintypes.DWORD), ("height", wintypes.DWORD), ("columns", wintypes.DWORD),
                ("rows", wintypes.DWORD), ("fill", wintypes.DWORD), ("flags", wintypes.DWORD),
                ("show", wintypes.WORD), ("reserved_size", wintypes.WORD), ("reserved_bytes", ctypes.c_void_p),
                ("stdin", wintypes.HANDLE), ("stdout", wintypes.HANDLE), ("stderr", wintypes.HANDLE)]


class ProcessInfo(ctypes.Structure):
    _fields_ = [("process", wintypes.HANDLE), ("thread", wintypes.HANDLE),
                ("pid", wintypes.DWORD), ("thread_id", wintypes.DWORD)]


class PrivateProcess:
    """Carry the desktop and optional standard-user token; contain suspended children before resume."""

    def __init__(self, command, directory, environment, desktop, before_resume=None, standard_user=False):
        self.command = command
        self.api = ctypes.WinDLL("kernel32", use_last_error=True)
        self.api.CreatePipe.argtypes = [ctypes.POINTER(wintypes.HANDLE), ctypes.POINTER(wintypes.HANDLE),
                                       ctypes.POINTER(SecurityAttributes), wintypes.DWORD]
        self.api.SetHandleInformation.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD]
        self.api.CreateProcessW.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, ctypes.c_void_p, ctypes.c_void_p,
                                          wintypes.BOOL, wintypes.DWORD, ctypes.c_void_p, wintypes.LPCWSTR,
                                          ctypes.POINTER(StartupInfo), ctypes.POINTER(ProcessInfo)]
        self.api.CloseHandle.argtypes = [wintypes.HANDLE]
        self.api.LocalFree.argtypes = [ctypes.c_void_p]
        self.api.LocalFree.restype = ctypes.c_void_p
        self.api.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        self.api.WaitForSingleObject.restype = wintypes.DWORD
        self.api.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        self.api.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
        self.api.ResumeThread.argtypes = [wintypes.HANDLE]
        self.api.ResumeThread.restype = wintypes.DWORD
        handles = []
        access_token = wintypes.HANDLE()
        self.standard_user = False
        self.privileges_reduced = False

        def pipe(parent_reads):
            read, write = wintypes.HANDLE(), wintypes.HANDLE()
            attributes = SecurityAttributes(ctypes.sizeof(SecurityAttributes), None, True)
            if not self.api.CreatePipe(ctypes.byref(read), ctypes.byref(write), ctypes.byref(attributes), 0):
                raise ctypes.WinError(ctypes.get_last_error())
            handles.extend((read.value, write.value))
            parent = read.value if parent_reads else write.value
            if not self.api.SetHandleInformation(parent, 1, 0):
                raise ctypes.WinError(ctypes.get_last_error())
            return read.value, write.value

        self.info = ProcessInfo()
        try:
            if standard_user:
                elevated = bool(ctypes.windll.shell32.IsUserAnAdmin())
                if elevated:
                    security = ctypes.WinDLL('advapi32', use_last_error=True)
                    self.api.GetCurrentProcess.restype = wintypes.HANDLE
                    security.OpenProcessToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, ctypes.POINTER(wintypes.HANDLE)]
                    security.CreateRestrictedToken.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p,
                                                               wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p,
                                                               ctypes.POINTER(wintypes.HANDLE)]
                    security.GetTokenInformation.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                                             wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
                    source_token = wintypes.HANDLE()
                    # TOKEN_ADJUST_DEFAULT | TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY.
                    if not security.OpenProcessToken(self.api.GetCurrentProcess(), 0x8b, ctypes.byref(source_token)):
                        raise ctypes.WinError(ctypes.get_last_error())
                    try:
                        # LUA_TOKEN | DISABLE_MAX_PRIVILEGE; retain Windows policy checks.
                        if not security.CreateRestrictedToken(source_token, 5, 0, None, 0, None, 0, None, ctypes.byref(access_token)):
                            raise ctypes.WinError(ctypes.get_last_error())
                    finally:
                        self.api.CloseHandle(source_token)
                    security.SetTokenInformation.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
                    security.GetSecurityDescriptorDacl.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.BOOL),
                                                                  ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(wintypes.BOOL)]
                    descriptor = user_security_descriptor()
                    try:
                        present, defaulted, acl = wintypes.BOOL(), wintypes.BOOL(), ctypes.c_void_p()
                        if not security.GetSecurityDescriptorDacl(descriptor, ctypes.byref(present), ctypes.byref(acl), ctypes.byref(defaulted)):
                            raise ctypes.WinError(ctypes.get_last_error())
                        # TOKEN_DEFAULT_DACL: new process, thread and IPC objects must allow this user.
                        if not security.SetTokenInformation(access_token, 6, ctypes.byref(acl), ctypes.sizeof(acl)):
                            raise ctypes.WinError(ctypes.get_last_error())
                    finally:
                        self.api.LocalFree(descriptor)
                    security.ConvertStringSidToSidW.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_void_p)]
                    security.GetLengthSid.argtypes = [ctypes.c_void_p]
                    security.GetLengthSid.restype = wintypes.DWORD
                    sid = ctypes.c_void_p()
                    if not security.ConvertStringSidToSidW('S-1-16-8192', ctypes.byref(sid)):
                        raise ctypes.WinError(ctypes.get_last_error())
                    try:
                        label = MandatoryLabel(sid, 0x20)  # SE_GROUP_INTEGRITY, medium integrity RID.
                        if not security.SetTokenInformation(access_token, 25, ctypes.byref(label), ctypes.sizeof(label) + security.GetLengthSid(sid)):
                            raise ctypes.WinError(ctypes.get_last_error())
                    finally:
                        self.api.LocalFree(sid)
                    elevation, size = wintypes.DWORD(), wintypes.DWORD()
                    if not security.GetTokenInformation(access_token, 20, ctypes.byref(elevation), ctypes.sizeof(elevation), ctypes.byref(size)):
                        raise ctypes.WinError(ctypes.get_last_error())
                    if elevation.value:
                        raise RuntimeError('The private Desktop fixture requires a non-elevated token')
                    self.privileges_reduced = True
                self.standard_user = True
            child_input, parent_input = pipe(False)
            parent_output, child_output = pipe(True)
            parent_error, child_error = pipe(True)
            startup = StartupInfo()
            startup.cb = ctypes.sizeof(startup)
            startup.desktop = desktop
            if standard_user:
                user = ctypes.WinDLL('user32', use_last_error=True)
                user.GetProcessWindowStation.restype = wintypes.HANDLE
                user.GetUserObjectInformationW.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                                           wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
                station, length = ctypes.create_unicode_buffer(256), wintypes.DWORD()
                if not user.GetUserObjectInformationW(user.GetProcessWindowStation(), 2, station, ctypes.sizeof(station), ctypes.byref(length)):
                    raise ctypes.WinError(ctypes.get_last_error())
                startup.desktop = station.value + '\\' + desktop
            startup.flags = 0x100  # STARTF_USESTDHANDLES
            startup.stdin, startup.stdout, startup.stderr = child_input, child_output, child_error
            block = ctypes.create_unicode_buffer("\0".join(f"{key}={value}" for key, value in sorted(environment.items())) + "\0\0")
            flags = subprocess.CREATE_NO_WINDOW | 0x400  # CREATE_UNICODE_ENVIRONMENT
            if before_resume is not None:
                flags |= 0x4  # CREATE_SUSPENDED
            arguments = (str(command[0]), ctypes.create_unicode_buffer(subprocess.list2cmdline(command)),
                         None, None, True, flags, block, str(directory), ctypes.byref(startup), ctypes.byref(self.info))
            if access_token:
                security.CreateProcessAsUserW.argtypes = [wintypes.HANDLE, *self.api.CreateProcessW.argtypes]
                created = security.CreateProcessAsUserW(access_token, *arguments)
            else:
                created = self.api.CreateProcessW(*arguments)
            if not created:
                raise ctypes.WinError(ctypes.get_last_error())
            self.pid = self.info.pid
            if before_resume is not None:
                before_resume(self.info.process)
                if self.api.ResumeThread(self.info.thread) == 0xffffffff:
                    raise ctypes.WinError(ctypes.get_last_error())
            for name, handle, mode in (("stdin", parent_input, "w"), ("stdout", parent_output, "r"),
                                       ("stderr", parent_error, "r")):
                descriptor = msvcrt.open_osfhandle(handle, os.O_WRONLY if mode == "w" else os.O_RDONLY)
                handles.remove(handle)
                setattr(self, name, os.fdopen(descriptor, mode, encoding="utf-8", errors="replace", buffering=1))
        except BaseException:
            if self.info.process:
                self.api.TerminateProcess(self.info.process, 1)
                self.api.WaitForSingleObject(self.info.process, 5000)
                self.api.CloseHandle(self.info.process)
            for name in ("stdin", "stdout", "stderr"):
                stream = getattr(self, name, None)
                if stream is not None:
                    stream.close()
            raise
        finally:
            if access_token:
                self.api.CloseHandle(access_token)
            for handle in handles:
                self.api.CloseHandle(handle)
            if self.info.thread:
                self.api.CloseHandle(self.info.thread)

    def poll(self):
        if self.api.WaitForSingleObject(self.info.process, 0) == 0x102:
            return None
        code = wintypes.DWORD()
        if not self.api.GetExitCodeProcess(self.info.process, ctypes.byref(code)):
            raise ctypes.WinError(ctypes.get_last_error())
        return code.value

    def wait(self, timeout):
        status = self.api.WaitForSingleObject(self.info.process, int(timeout * 1000))
        if status == 0x102:
            raise subprocess.TimeoutExpired(self.command, timeout)
        if status != 0:
            raise ctypes.WinError(ctypes.get_last_error())
        return self.poll()

    def kill(self):
        if not self.api.TerminateProcess(self.info.process, 1):
            raise ctypes.WinError(ctypes.get_last_error())

    def release(self):
        self.api.CloseHandle(self.info.process)


class Windows:
    def __init__(self):
        self.api = ctypes.WinDLL("user32", use_last_error=True)
        self.api.IsWindowVisible.argtypes = [wintypes.HWND]
        self.api.IsWindowVisible.restype = wintypes.BOOL
        self.api.GetForegroundWindow.restype = wintypes.HWND
        self.api.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
        self.api.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
        self.api.GetWindowThreadProcessId.restype = wintypes.DWORD
        self.callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        self.api.EnumWindows.argtypes = [self.callback, wintypes.LPARAM]
        self.api.CreateDesktopW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, ctypes.c_void_p,
                                           wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
        self.api.CreateDesktopW.restype = wintypes.HANDLE
        self.api.EnumDesktopWindows.argtypes = [wintypes.HANDLE, self.callback, wintypes.LPARAM]
        self.api.CloseDesktop.argtypes = [wintypes.HANDLE]
        self.api.CloseDesktop.restype = wintypes.BOOL
        self.desktop_name = "HydraCefShutdown-" + uuid4().hex
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        kernel.LocalFree.argtypes = [ctypes.c_void_p]
        kernel.LocalFree.restype = ctypes.c_void_p
        # The inherited window-station ACL can grant only Administrators on hosted runners.
        descriptor = user_security_descriptor()
        try:
            attributes = SecurityAttributes(ctypes.sizeof(SecurityAttributes), descriptor, False)
            self.desktop = self.api.CreateDesktopW(self.desktop_name, None, None, 0, 0x10000000, ctypes.byref(attributes))
            error = ctypes.get_last_error()
        finally:
            kernel.LocalFree(descriptor)
        if not self.desktop:
            raise ctypes.WinError(error)

    def close(self):
        if not self.api.CloseDesktop(self.desktop):
            raise ctypes.WinError(ctypes.get_last_error())

    def foreground(self):
        return int(self.api.GetForegroundWindow() or 0)

    def inventory(self, pid):
        found = []

        @self.callback
        def visit(handle, _context):
            owner = wintypes.DWORD()
            self.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
            if owner.value == pid:
                name = ctypes.create_unicode_buffer(256)
                if not self.api.GetClassNameW(handle, name, len(name)):
                    return True
                found.append({"handle": int(handle), "class": name.value,
                              "visible": bool(self.api.IsWindowVisible(handle))})
            return True

        ctypes.set_last_error(0)
        if not self.api.EnumDesktopWindows(self.desktop, visit, 0):
            # Windows returns FALSE without an error when this private desktop has no windows.
            if error := ctypes.get_last_error():
                raise ctypes.WinError(error)
        return found


def verify_desktop(windows, temporary_root):
    source = '''import ctypes, ctypes.wintypes as w
api = ctypes.WinDLL("user32", use_last_error=True)
kernel = ctypes.WinDLL("kernel32")
api.GetThreadDesktop.argtypes = [w.DWORD]
api.GetThreadDesktop.restype = w.HANDLE
api.GetUserObjectInformationW.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD)]
name = ctypes.create_unicode_buffer(256)
length = w.DWORD()
if not api.GetUserObjectInformationW(api.GetThreadDesktop(kernel.GetCurrentThreadId()), 2, name, ctypes.sizeof(name), ctypes.byref(length)):
    raise ctypes.WinError(ctypes.get_last_error())
print(name.value)
'''
    child = PrivateProcess([sys.executable, "-I", "-c", source], temporary_root,
                           {"SystemRoot": os.environ["SystemRoot"]}, windows.desktop_name)
    try:
        child.stdin.close()
        code = child.wait(timeout=10)
        name = child.stdout.read(4096).strip()
        if code != 0 or name != windows.desktop_name:
            raise RuntimeError("The benign child did not start on the private Windows desktop: "
                               + repr((code, name, child.stderr.read(4096))))
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        child.stdin.close()
        child.stdout.close()
        child.stderr.close()
        child.release()


def native_focus(windows, thread_id, temporary_root):
    """Query focus from the private desktop; Windows denies cross-desktop GetGUIThreadInfo."""
    source = '''import ctypes, ctypes.wintypes as w, json, sys, time
class GUI(ctypes.Structure):
    _fields_ = [("size", w.DWORD), ("flags", w.DWORD), ("active", w.HWND), ("focus", w.HWND),
                ("capture", w.HWND), ("menu", w.HWND), ("move", w.HWND), ("caret", w.HWND), ("rect", w.RECT)]
api = ctypes.WinDLL("user32", use_last_error=True)
api.GetGUIThreadInfo.argtypes = [w.DWORD, ctypes.POINTER(GUI)]
samples = []
for _ in range(10):
    gui = GUI()
    gui.size = ctypes.sizeof(gui)
    if not api.GetGUIThreadInfo(int(sys.argv[1]), ctypes.byref(gui)):
        raise ctypes.WinError(ctypes.get_last_error())
    samples.append({"active": int(gui.active or 0), "focus": int(gui.focus or 0)})
    time.sleep(0.02)
print(json.dumps(samples))
'''
    child = PrivateProcess([sys.executable, "-I", "-c", source, str(thread_id)], temporary_root,
                           {"SystemRoot": os.environ["SystemRoot"]}, windows.desktop_name)
    try:
        child.stdin.close()
        code = child.wait(timeout=5)
        output = child.stdout.read(4096)
        if code != 0:
            raise RuntimeError("Private desktop focus query failed: " + child.stderr.read(4096))
        return json.loads(output)
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        child.stdin.close()
        child.stdout.close()
        child.stderr.close()
        child.release()


class Fixture(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.receipts.append(self.path)
        if self.path == "/permission":
            content = b'''<!doctype html><title>Hidden permission fixture</title><script>
              void fetch('/started');
              navigator.geolocation.getCurrentPosition(
                () => void fetch('/unexpected-grant'),
                error => void fetch('/denied?code=' + error.code), {timeout: 8000});
              </script>'''
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)
        else:
            self.send_response(204)
            self.end_headers()

    def log_message(self, _format, *args):
        pass


class Worker:
    def __init__(self, executable, profile, origin, windows, protected_port=None):
        self.started = time.monotonic()
        self.frames = []
        self.incoming = queue.Queue()
        self.pending = []
        self.stderr = []
        self.windows = windows
        self.foreground = windows.foreground()
        self.exposed = []
        self.private_visible = {}
        self.foreground_changes = {}
        self.monitor_stop = threading.Event()
        environment = {key: value for key, value in os.environ.items()
                       if not key.upper().startswith(("HYDRA_", "WEBVIEW2_"))
                       and not any(word in key.upper() for word in ("KEY", "TOKEN", "SECRET", "PASSWORD"))}
        environment.update(TEMP=str(profile.parent), TMP=str(profile.parent), HYDRA_CEF_LAB_FIXTURE_ORIGIN=origin)
        if protected_port is not None:
            if type(protected_port) is not int or not 0 < protected_port <= 65535:
                raise ValueError('Expected a nonzero protected Host port')
            environment['HYDRA_CEF_PROTECTED_HOST_PORT'] = str(protected_port)
        self.process = PrivateProcess([str(executable), str(profile)], profile, environment, windows.desktop_name)
        self.readers = [threading.Thread(target=self.read_stdout, daemon=True),
                        threading.Thread(target=self.read_stderr, daemon=True),
                        threading.Thread(target=self.monitor, daemon=True)]
        for reader in self.readers:
            reader.start()

    def read_stdout(self):
        try:
            while line := self.process.stdout.readline(2 * 1024 * 1024 + 1):
                if len(line.encode("utf-8")) > 2 * 1024 * 1024:
                    raise ValueError("CEF worker frame exceeds 2 MiB")
                frame = json.loads(line)
                self.frames.append({"seconds": round(time.monotonic() - self.started, 4), "frame": frame})
                self.incoming.put(frame)
        except (OSError, ValueError) as error:
            self.incoming.put({"protocolError": str(error)})
        finally:
            self.stdout_closed = time.monotonic() - self.started

    def read_stderr(self):
        size = 0
        while line := self.process.stderr.readline(8192):
            if size < 32768:
                self.stderr.append(line)
                size += len(line)

    def monitor(self):
        try:
            while not self.monitor_stop.is_set():
                for window in self.windows.inventory(self.process.pid):
                    if window["visible"]:
                        self.private_visible[window["handle"]] = window
                        if window["class"] == "HydraCefLab":
                            self.exposed.append(window)
                if self.windows.foreground() != self.foreground:
                    handle = self.windows.foreground()
                    owner = wintypes.DWORD()
                    self.windows.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
                    change = {"foreground": handle, "pid": owner.value}
                    self.foreground_changes[handle] = change
                    if owner.value == self.process.pid:
                        self.exposed.append(change)
                self.monitor_stop.wait(0.02)
        except OSError as error:
            self.exposed.append(str(error))

    def send(self, frame):
        self.process.stdin.write(json.dumps(frame) + "\n")
        self.process.stdin.flush()

    def receive(self, predicate, timeout=15):
        deadline = time.monotonic() + timeout
        while True:
            for index, frame in enumerate(self.pending):
                if predicate(frame):
                    return self.pending.pop(index)
            try:
                frame = self.incoming.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty as error:
                raise RuntimeError("CEF worker did not return the expected protocol frame") from error
            if "protocolError" in frame:
                raise RuntimeError(frame["protocolError"])
            self.pending.append(frame)

    def close(self):
        try:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait(timeout=5)
            self.monitor_stop.set()
            for reader in self.readers:
                reader.join(timeout=3)
            if any(reader.is_alive() for reader in self.readers):
                raise RuntimeError("CEF worker readers did not reach EOF after process exit")
            self.process.stdout.close()
            self.process.stderr.close()
            if not self.process.stdin.closed:
                self.process.stdin.close()
        finally:
            self.process.release()


def exercise(executable, temporary_root, origin, mode, windows):
    profile = Path(tempfile.mkdtemp(prefix="hcf-", dir=temporary_root)).resolve(strict=True)
    if profile.parent != temporary_root or profile.is_symlink():
        raise ValueError("Disposable CEF profile escaped the selected temporary root")
    worker = None
    report = {"mode": mode, "profile": str(profile)}
    try:
        worker = Worker(executable, profile, origin, windows)
        process = worker.process
        report["pid"] = process.pid
        ready = worker.receive(lambda frame: frame.get("type") == "ready")
        handle = int(ready["handle"], 16)
        inventory = windows.inventory(process.pid)
        if not any(window["handle"] == handle for window in inventory):
            raise RuntimeError("CEF worker root does not belong to the private desktop")
        if windows.api.IsWindowVisible(handle):
            raise RuntimeError("CEF worker exposed its root window before presentation")
        report["rootHidden"] = True
        class_name = ctypes.create_unicode_buffer(256)
        if not windows.api.GetClassNameW(handle, class_name, len(class_name)):
            raise ctypes.WinError(ctypes.get_last_error())
        report["rootClass"] = class_name.value
        thread_id = windows.api.GetWindowThreadProcessId(handle, None)
        report["nativeFocus"] = {"startup": native_focus(windows, thread_id, temporary_root)}
        if mode == "profile-data":
            for command_id, method, args in ((1, "lab_new_tab", {}),
                                             (2, "clear_browser_data", {"scope": "cache"})):
                worker.send({"type": "command", "id": command_id, "method": method, "args": args})
                reply = worker.receive(lambda frame: frame.get("type") == "reply" and frame.get("id") == command_id)
                if reply.get("error") is not None:
                    raise RuntimeError(f"Hidden browser creation failed: {reply}")
                report["nativeFocus"][method] = native_focus(windows, thread_id, temporary_root)
        elif mode != "idle":
            worker.send({"type": "command", "id": 1, "method": "configure_browser",
                         "args": {"navigationPolicy": "allow", "cefAgentSettings": True}})
            reply = worker.receive(lambda frame: frame.get("type") == "reply" and frame.get("id") == 1)
            if reply.get("error") is not None:
                raise RuntimeError(f"CEF fixture configuration failed: {reply}")
            worker.send({"type": "agent", "id": 2, "message": {"id": 2, "method": "navigate",
                         "args": {"url": origin + "/permission", "navigationApproved": True}}})
            prompt = worker.receive(lambda frame: frame.get("type") == "agent"
                                    and frame.get("message", {}).get("event") == "browser:permission")["message"]
            if prompt["request"] != {"kind": "geolocation", "origin": origin, "scope": "site"}:
                raise RuntimeError(f"CEF requested an unexpected permission: {prompt}")
            report["pendingLocationPermission"] = True
            report["nativeFocus"]["permission"] = native_focus(windows, thread_id, temporary_root)
            if mode == "cancel-pending":
                worker.send({"type": "cancel", "id": 3})
                cancelled = worker.receive(lambda frame: frame.get("type") == "agent"
                                           and frame.get("message", {}).get("event") == "browser:permission-cancelled")
                if cancelled["message"]["id"] != prompt["id"]:
                    raise RuntimeError("CEF cancelled a different permission prompt")
                reply = worker.receive(lambda frame: frame.get("type") == "reply" and frame.get("id") == 3)
                if reply.get("error") is not None:
                    raise RuntimeError(f"CEF cancellation failed: {reply}")
                report["matchedCancellation"] = True
        if windows.api.IsWindowVisible(handle):
            raise RuntimeError("CEF worker exposed a window while handling a hidden permission")
        shutdown = time.monotonic()
        worker.send({"type": "shutdown"})
        process.stdin.close()
        try:
            report["exitCode"] = process.wait(timeout=10)
            report["timedOut"] = False
        except subprocess.TimeoutExpired:
            report["timedOut"] = True
            raise
        report["shutdownToExitSeconds"] = round(time.monotonic() - shutdown, 4)
    finally:
        try:
            if worker is not None:
                worker.close()
                report.update(frames=worker.frames, stderr="".join(worker.stderr),
                              stdoutEofSeconds=round(worker.stdout_closed, 4), windowViolations=worker.exposed,
                              privateVisibleWindows=list(worker.private_visible.values()),
                              foregroundChanges=list(worker.foreground_changes.values()),
                              foregroundUnchanged=windows.foreground() == worker.foreground)
        finally:
            if profile.parent != temporary_root or profile.is_symlink():
                raise ValueError("Refusing cleanup outside the disposable CEF profile")
            for attempt in range(21):
                try:
                    shutil.rmtree(profile)
                    break
                except OSError:
                    if attempt == 20:
                        raise
                    time.sleep(0.1)
            report["profileRemoved"] = not profile.exists()
    if report["exitCode"] != 0 or report["windowViolations"]:
        raise RuntimeError(f"Hidden CEF shutdown failed: {report}")
    if any(sample["active"] or sample["focus"]
           for samples in report["nativeFocus"].values() for sample in samples):
        raise RuntimeError(f"Unpresented CEF worker acquired native focus: {report}")
    if not any(event["frame"].get("type") == "cef-shutdown" for event in report["frames"]):
        raise RuntimeError("CEF exited without the shutdown marker")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True, help="Extracted or built sandboxed hydra_cef_worker.exe")
    parser.add_argument("--temporary-root", type=Path, required=True, help="Short existing disposable directory on Windows")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("This fixture requires Windows x64")
    executable = args.worker.resolve(strict=True)
    temporary_root = args.temporary_root.resolve(strict=True)
    if executable.name != "hydra_cef_worker.exe" or not executable.is_file() or not temporary_root.is_dir():
        parser.error("Select the CEF worker executable and an existing temporary directory")
    artifacts = {}
    for name in (executable.name, "hydra_cef_worker.dll", "libcef.dll"):
        with executable.with_name(name).open("rb") as stream:
            artifacts[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        windows = Windows()
        server.receipts = []
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            verify_desktop(windows, temporary_root)
            origin = f"http://127.0.0.1:{server.server_port}"
            runs = [exercise(executable, temporary_root, origin, mode, windows)
                    for mode in ("idle", "profile-data", "cancel-pending", "shutdown-pending")]
            if "/unexpected-grant" in server.receipts:
                raise RuntimeError("The fixture granted location access")
        finally:
            server.shutdown()
            thread.join(timeout=3)
            windows.close()
    print(json.dumps({"worker": str(executable), "sha256": artifacts, "desktop": "isolated-without-switching",
                      "childDesktopVerified": True,
                      "runs": runs, "receipts": server.receipts}))


if __name__ == "__main__":
    main()
