"""Owned private-desktop launcher and read-only window observer; never switches desktops."""
import argparse
import ctypes as C
from ctypes import wintypes as W
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import threading
import time
import uuid

if os.name != 'nt':
    raise SystemExit('Windows is required')

u = C.WinDLL('user32', use_last_error=True)
k = C.WinDLL('kernel32', use_last_error=True)
PTR = C.c_void_p
SIZE = C.c_size_t
CALLBACK = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)


def api(dll, name, result, *args):
    function = getattr(dll, name)
    function.restype, function.argtypes = result, args
    return function


CreateDesktop = api(u, 'CreateDesktopW', W.HANDLE, W.LPCWSTR, PTR, PTR, W.DWORD, W.DWORD, PTR)
CloseDesktop = api(u, 'CloseDesktop', W.BOOL, W.HANDLE)
EnumDesktopWindows = api(u, 'EnumDesktopWindows', W.BOOL, W.HANDLE, CALLBACK, W.LPARAM)
GetThreadDesktop = api(u, 'GetThreadDesktop', W.HANDLE, W.DWORD)
GetProcessWindowStation = api(u, 'GetProcessWindowStation', W.HANDLE)
GetUserObjectInformation = api(u, 'GetUserObjectInformationW', W.BOOL, W.HANDLE, C.c_int, PTR, W.DWORD, C.POINTER(W.DWORD))
GetForegroundWindow = api(u, 'GetForegroundWindow', W.HWND)
GetWindowThreadProcessId = api(u, 'GetWindowThreadProcessId', W.DWORD, W.HWND, C.POINTER(W.DWORD))
GetClassName = api(u, 'GetClassNameW', C.c_int, W.HWND, W.LPWSTR, C.c_int)
GetWindowText = api(u, 'GetWindowTextW', C.c_int, W.HWND, W.LPWSTR, C.c_int)
IsWindowVisible = api(u, 'IsWindowVisible', W.BOOL, W.HWND)
ShowWindow = api(u, 'ShowWindow', W.BOOL, W.HWND, C.c_int)
PostMessage = api(u, 'PostMessageW', W.BOOL, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
GetCurrentThreadId = api(k, 'GetCurrentThreadId', W.DWORD)
CloseHandle = api(k, 'CloseHandle', W.BOOL, W.HANDLE)
CreateJobObject = api(k, 'CreateJobObjectW', W.HANDLE, PTR, W.LPCWSTR)
SetInformationJobObject = api(k, 'SetInformationJobObject', W.BOOL, W.HANDLE, C.c_int, PTR, W.DWORD)
QueryInformationJobObject = api(k, 'QueryInformationJobObject', W.BOOL, W.HANDLE, C.c_int, PTR, W.DWORD, PTR)
AssignProcessToJobObject = api(k, 'AssignProcessToJobObject', W.BOOL, W.HANDLE, W.HANDLE)
TerminateJobObject = api(k, 'TerminateJobObject', W.BOOL, W.HANDLE, W.UINT)
TerminateProcess = api(k, 'TerminateProcess', W.BOOL, W.HANDLE, W.UINT)
ResumeThread = api(k, 'ResumeThread', W.DWORD, W.HANDLE)
WaitForSingleObject = api(k, 'WaitForSingleObject', W.DWORD, W.HANDLE, W.DWORD)
GetExitCodeProcess = api(k, 'GetExitCodeProcess', W.BOOL, W.HANDLE, C.POINTER(W.DWORD))
CreateFile = api(k, 'CreateFileW', W.HANDLE, W.LPCWSTR, W.DWORD, W.DWORD, PTR, W.DWORD, W.DWORD, W.HANDLE)
InitializeAttributes = api(k, 'InitializeProcThreadAttributeList', W.BOOL, PTR, W.DWORD, W.DWORD, C.POINTER(SIZE))
UpdateAttributes = api(k, 'UpdateProcThreadAttribute', W.BOOL, PTR, W.DWORD, SIZE, PTR, SIZE, PTR, PTR)
DeleteAttributes = api(k, 'DeleteProcThreadAttributeList', None, PTR)


class Startup(C.Structure):
    _fields_ = [('cb', W.DWORD), ('reserved', W.LPWSTR), ('desktop', W.LPWSTR), ('title', W.LPWSTR),
                ('x', W.DWORD), ('y', W.DWORD), ('xSize', W.DWORD), ('ySize', W.DWORD),
                ('xChars', W.DWORD), ('yChars', W.DWORD), ('fill', W.DWORD), ('flags', W.DWORD),
                ('show', W.WORD), ('reservedSize', W.WORD), ('reservedBytes', PTR),
                ('stdin', W.HANDLE), ('stdout', W.HANDLE), ('stderr', W.HANDLE)]


class StartupEx(C.Structure):
    _fields_ = [('startup', Startup), ('attributes', PTR)]


class ProcessInfo(C.Structure):
    _fields_ = [('process', W.HANDLE), ('thread', W.HANDLE), ('pid', W.DWORD), ('tid', W.DWORD)]


class BasicLimit(C.Structure):
    _fields_ = [('processTime', C.c_longlong), ('jobTime', C.c_longlong), ('flags', W.DWORD),
                ('minWorkingSet', SIZE), ('maxWorkingSet', SIZE), ('activeLimit', W.DWORD),
                ('affinity', SIZE), ('priority', W.DWORD), ('scheduling', W.DWORD)]


class IoCounters(C.Structure):
    _fields_ = [(name, C.c_ulonglong) for name in ['readOps', 'writeOps', 'otherOps', 'readBytes', 'writeBytes', 'otherBytes']]


class ExtendedLimit(C.Structure):
    _fields_ = [('basic', BasicLimit), ('io', IoCounters), ('processMemory', SIZE), ('jobMemory', SIZE),
                ('peakProcessMemory', SIZE), ('peakJobMemory', SIZE)]


class SecurityAttributes(C.Structure):
    _fields_ = [('size', W.DWORD), ('descriptor', PTR), ('inherit', W.BOOL)]


CreateProcess = api(k, 'CreateProcessW', W.BOOL, W.LPCWSTR, W.LPWSTR, PTR, PTR, W.BOOL, W.DWORD,
                    PTR, W.LPCWSTR, C.POINTER(StartupEx), C.POINTER(ProcessInfo))


def checked(value, name):
    if not value:
        raise OSError(C.get_last_error(), name + ' failed')
    return value


def object_name(handle):
    value = C.create_unicode_buffer(1024)
    length = W.DWORD()
    checked(GetUserObjectInformation(handle, 2, value, C.sizeof(value), C.byref(length)), 'GetUserObjectInformationW')
    return value.value


def current_desktop():
    return object_name(checked(GetThreadDesktop(GetCurrentThreadId()), 'GetThreadDesktop'))


def is_input_desktop(handle):
    value, length = W.BOOL(), W.DWORD()
    checked(GetUserObjectInformation(handle, 6, C.byref(value), C.sizeof(value), C.byref(length)), 'GetUserObjectInformationW(UOI_IO)')
    return bool(value.value)


def emit(value):
    print(json.dumps(value, separators=(',', ':')), flush=True)


class PrivateDesktop:
    def __init__(self):
        self.original = current_desktop()
        self.station = object_name(checked(GetProcessWindowStation(), 'GetProcessWindowStation'))
        self.foreground = int(GetForegroundWindow() or 0)
        self.original_is_input = is_input_desktop(checked(GetThreadDesktop(GetCurrentThreadId()), 'GetThreadDesktop'))
        self.name = 'HydraInspector-' + uuid.uuid4().hex
        self.desktop = self.job = None
        self.process = ProcessInfo()
        self.forced = False
        self.launched = False
        self.cleanup = {}
        try:
            # Read/write objects, window/menu creation and enumeration; no switch/hook rights.
            self.desktop = checked(CreateDesktop(self.name, None, None, 0, 0x00C7, None), 'CreateDesktopW')
            if current_desktop() != self.original:
                raise RuntimeError('Creating a desktop changed the observer thread desktop')
            if is_input_desktop(self.desktop):
                raise RuntimeError('The private desktop must not be the input desktop')
            self.job = checked(CreateJobObject(None, None), 'CreateJobObjectW')
            limits = ExtendedLimit()
            limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            checked(SetInformationJobObject(self.job, 9, C.byref(limits), C.sizeof(limits)), 'SetInformationJobObject')
            if self.windows():
                raise RuntimeError('The newly created desktop is not empty')
        except BaseException:
            self.close()
            raise

    def pids(self):
        class Pids(C.Structure):
            _fields_ = [('assigned', W.DWORD), ('count', W.DWORD), ('ids', SIZE * 4096)]
        values = Pids()
        checked(QueryInformationJobObject(self.job, 3, C.byref(values), C.sizeof(values), None), 'QueryInformationJobObject')
        if values.count > len(values.ids) or values.assigned != values.count:
            raise RuntimeError('Owned process enumeration exceeded its bound')
        return {int(values.ids[index]) for index in range(values.count)}

    def windows(self):
        owned = self.pids() if self.launched else set()
        rows, errors = [], []

        @CALLBACK
        def receive(hwnd, _):
            try:
                pid = W.DWORD()
                checked(GetWindowThreadProcessId(hwnd, C.byref(pid)), 'GetWindowThreadProcessId')
                if pid.value not in owned:
                    if not self.launched:
                        rows.append({'unexpected': True})
                    else:
                        raise RuntimeError('A window on the private desktop is outside the owned Job')
                    return True
                kind = C.create_unicode_buffer(256)
                checked(GetClassName(hwnd, kind, len(kind)), 'GetClassNameW')
                title = C.create_unicode_buffer(2048)
                GetWindowText(hwnd, title, len(title))
                devtools = bool(re.match(r'^(devtools|developer tools)(\b|\s|[-:])', title.value, re.I))
                rows.append({'hwnd': int(hwnd), 'pid': pid.value, 'class': kind.value,
                             'visible': bool(IsWindowVisible(hwnd)), 'devToolsTitle': devtools})
                return True
            except BaseException as error:
                errors.append(error)
                return False

        C.set_last_error(0)
        result = EnumDesktopWindows(self.desktop, receive, 0)
        if errors:
            raise errors[0]
        if not result and C.get_last_error() != 0:
            checked(result, 'EnumDesktopWindows')
        return rows

    def launch(self, executable, arguments, cwd, environment, log):
        if self.launched:
            raise RuntimeError('Only one root process can be launched')
        if not Path(executable).is_absolute() or not Path(cwd).is_dir():
            raise ValueError('An absolute executable and existing working directory are required')
        executable = str(Path(executable).resolve(strict=True))
        safe = {name: value for name, value in os.environ.items()
                if not re.search(r'KEY|SECRET|TOKEN|PASSWORD|CREDENTIAL|AUTH', name, re.I)
                and name.upper() not in {'NODE_OPTIONS', 'NODE_PATH', 'ELECTRON_RUN_AS_NODE'}
                and not re.match(r'^(DEEPSEEK|OPENAI|ANTHROPIC|GOOGLE|GEMINI)_', name, re.I)}
        safe.update(environment)
        safe['HYDRA_TEST_PERSONAL_INSPECTOR_DESKTOP'] = self.name
        if any('\0' in name + value or '=' in name for name, value in safe.items()):
            raise ValueError('Invalid environment entry')
        env = C.create_unicode_buffer('\0'.join(name + '=' + value for name, value in sorted(safe.items(), key=lambda item: item[0].upper())) + '\0\0')
        startup = StartupEx()
        startup.startup.cb = C.sizeof(startup)
        startup.startup.desktop = self.station + '\\' + self.name
        startup.startup.flags = 0x100  # STARTF_USESTDHANDLES
        attributes_size = SIZE()
        InitializeAttributes(None, 1, 0, C.byref(attributes_size))
        attributes = C.create_string_buffer(attributes_size.value)
        checked(InitializeAttributes(attributes, 1, 0, C.byref(attributes_size)), 'InitializeProcThreadAttributeList')
        handles = []
        assigned = False
        try:
            security = SecurityAttributes(C.sizeof(SecurityAttributes), None, True)
            input_handle = checked(CreateFile('NUL', 0x80000000, 3, C.byref(security), 3, 0, None), 'CreateFileW(NUL)')
            handles.append(input_handle)
            output_handle = CreateFile(str(Path(log).resolve()), 0x40000000, 1, C.byref(security), 1, 0x80, None)
            if output_handle == PTR(-1).value:
                raise OSError(C.get_last_error(), 'CreateFileW(private child log) failed')
            handles.append(output_handle)
            allowed = (W.HANDLE * 2)(*handles)
            checked(UpdateAttributes(attributes, 0, 0x20002, allowed, C.sizeof(allowed), None, None), 'UpdateProcThreadAttribute(handle list)')
            startup.attributes = C.cast(attributes, PTR)
            startup.startup.stdin = input_handle
            startup.startup.stdout = startup.startup.stderr = output_handle
            command = C.create_unicode_buffer(subprocess.list2cmdline([executable, *arguments]))
            checked(CreateProcess(executable, command, None, None, True, 0x08080404, env, str(Path(cwd).resolve()),
                                  C.byref(startup), C.byref(self.process)), 'CreateProcessW')
            checked(AssignProcessToJobObject(self.job, self.process.process), 'AssignProcessToJobObject')
            assigned = self.launched = True
            if ResumeThread(self.process.thread) == 0xFFFFFFFF:
                raise OSError(C.get_last_error(), 'ResumeThread failed')
        except BaseException:
            if self.process.process and not assigned:
                checked(TerminateProcess(self.process.process, 125), 'TerminateProcess(owned suspended child)')
                if WaitForSingleObject(self.process.process, 5000) != 0:
                    raise RuntimeError('Owned suspended child did not exit')
            raise
        finally:
            DeleteAttributes(attributes)
            for handle in handles:
                CloseHandle(handle)

    def exited(self):
        return self.launched and WaitForSingleObject(self.process.process, 0) == 0

    def close(self):
        remaining = self.pids() if self.job and self.launched else set()
        self.cleanup['ownedProcessCountBeforeCleanup'] = len(remaining)
        if remaining:
            self.forced = True
            checked(TerminateJobObject(self.job, 125), 'TerminateJobObject(owned only)')
            until = time.monotonic() + 10
            while self.pids() and time.monotonic() < until:
                time.sleep(0.05)
            if self.pids():
                raise RuntimeError('Owned Job processes did not exit before cleanup deadline')
        self.cleanup['ownedProcessCountAfterCleanup'] = len(self.pids()) if self.job and self.launched else 0
        if self.desktop and self.launched and self.windows():
            raise RuntimeError('The owned private desktop still has windows during cleanup')
        self.cleanup['privateWindowCountAfterCleanup'] = 0
        if self.process.thread:
            checked(CloseHandle(self.process.thread), 'CloseHandle(thread)')
            self.process.thread = None
        if self.process.process:
            checked(CloseHandle(self.process.process), 'CloseHandle(process)')
            self.process.process = None
        if self.job:
            checked(CloseHandle(self.job), 'CloseHandle(job)')
            self.job = None
        if self.desktop:
            checked(CloseDesktop(self.desktop), 'CloseDesktop')
            self.desktop = None


def harmless_window():
    if not current_desktop().startswith('HydraInspector-'):
        raise RuntimeError('The harmless child refuses to open a window on any other desktop')
    create = api(u, 'CreateWindowExW', W.HWND, W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD,
                 C.c_int, C.c_int, C.c_int, C.c_int, W.HWND, W.HMENU, W.HINSTANCE, PTR)
    destroy = api(u, 'DestroyWindow', W.BOOL, W.HWND)
    is_window = api(u, 'IsWindow', W.BOOL, W.HWND)
    peek = api(u, 'PeekMessageW', W.BOOL, C.POINTER(W.MSG), W.HWND, W.UINT, W.UINT, W.UINT)
    dispatch = api(u, 'DispatchMessageW', W.LPARAM, C.POINTER(W.MSG))
    hwnd = checked(create(0, 'STATIC', 'Hydra harmless private-desktop proof', 0x00CF0000,
                          20, 20, 320, 180, None, None, None, None), 'CreateWindowExW(private harmless child)')
    ShowWindow(hwnd, 4)  # SW_SHOWNOACTIVATE, only on the new non-input desktop.
    until = time.monotonic() + 12
    message = W.MSG()
    try:
        while is_window(hwnd) and time.monotonic() < until:
            while peek(C.byref(message), None, 0, 0, 1):
                dispatch(C.byref(message))
            time.sleep(0.02)
    finally:
        if is_window(hwnd):
            destroy(hwnd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--self-test', action='store_true')
    parser.add_argument('--window-child', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--executable')
    parser.add_argument('--cwd', default=str(Path(__file__).parent))
    parser.add_argument('--env-json')
    parser.add_argument('--log', required=False)
    parser.add_argument('--result', required=False)
    parser.add_argument('--timeout', type=float, default=90)
    parser.add_argument('arguments', nargs=argparse.REMAINDER)
    options = parser.parse_args()
    if options.window_child:
        harmless_window()
        return 0
    if not 1 <= options.timeout <= 180 or not options.log or not options.result:
        parser.error('--log, --result and a timeout from1 through180 seconds are required')
    result_path, log = Path(options.result).resolve(), Path(options.log).resolve()
    if result_path.exists() or log.exists():
        parser.error('Use fresh result and child-log paths')
    environment = json.loads(Path(options.env_json).read_text()) if options.env_json else {}
    if not isinstance(environment, dict) or any(not isinstance(k, str) or not isinstance(v, str) for k, v in environment.items()):
        parser.error('--env-json must contain a string-to-string object')
    if not options.self_test:
        home = Path(options.cwd).resolve(strict=True)
        for name in ['HYDRA_HOME', 'WEBVIEW2_USER_DATA_FOLDER', 'HYDRA_AGENTS_HOME']:
            value = environment.get(name)
            if not value or not Path(value).is_absolute() or not Path(value).resolve().is_relative_to(home):
                parser.error('Explicit private HYDRA_HOME, WEBVIEW2_USER_DATA_FOLDER and HYDRA_AGENTS_HOME must stay within --cwd')
    result, desktop = {'accepted': False, 'selfTest': options.self_test,
                       'helperSha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}, None
    try:
        desktop = PrivateDesktop()
        arguments = options.arguments[1:] if options.arguments[:1] == ['--'] else options.arguments
        executable = options.executable
        if options.self_test:
            executable, arguments = sys.executable, [str(Path(__file__).resolve()), '--window-child']
        if not executable:
            parser.error('--executable is required outside self-test')
        desktop.launch(executable, arguments, options.cwd, environment, log)
        result.update({'rootPid': desktop.process.pid, 'desktopName': desktop.name,
                       'originalDesktop': desktop.original, 'windowStation': desktop.station,
                       'privateDesktopIsInput': False, 'originalDesktopWasInput': desktop.original_is_input})
        emit({'event': 'ready', **result})
        commands = queue.Queue()
        if not options.self_test:
            def read():
                for line in sys.stdin:
                    try:
                        commands.put(json.loads(line))
                    except json.JSONDecodeError:
                        commands.put({'command': 'invalid'})
                commands.put({'command': 'stop'})
            threading.Thread(target=read, daemon=True).start()
        deadline = time.monotonic() + options.timeout
        observed = False
        while not desktop.exited():
            if time.monotonic() >= deadline:
                raise TimeoutError('Private desktop process exceeded its bounded timeout')
            if options.self_test:
                windows = desktop.windows()
                candidates = [row for row in windows if row['pid'] == desktop.process.pid and row['class'] == 'Static']
                if candidates and not observed:
                    window = candidates[0]
                    if not window['visible']:
                        raise RuntimeError('The harmless window was not visible on its private desktop')
                    ShowWindow(window['hwnd'], 0)
                    if IsWindowVisible(window['hwnd']):
                        raise RuntimeError('Could not hide the owned harmless window')
                    checked(PostMessage(window['hwnd'], 0x10, 0, 0), 'PostMessageW(close owned harmless window)')
                    observed = True
                    result.update({'privateWindowObserved': True, 'privateWindowHidden': True})
                time.sleep(0.03)
            else:
                try:
                    command = commands.get(timeout=0.05)
                except queue.Empty:
                    continue
                if command.get('command') == 'sample':
                    emit({'event': 'windows', 'id': command.get('id'), 'windows': desktop.windows(),
                          'ownedProcessCount': len(desktop.pids())})
                elif command.get('command') == 'stop':
                    raise RuntimeError('The driver requested owned-process cleanup')
                else:
                    raise ValueError('Only sample and stop observer commands are supported')
        code = W.DWORD()
        checked(GetExitCodeProcess(desktop.process.process, C.byref(code)), 'GetExitCodeProcess')
        result['exitCode'] = code.value
        until = time.monotonic() + 5
        while desktop.pids() and time.monotonic() < until:
            time.sleep(0.05)
        result['ownedProcessCountAfterExit'] = len(desktop.pids())
        result['windowsAfterExit'] = desktop.windows()
        if code.value != 0 or result['ownedProcessCountAfterExit'] or result['windowsAfterExit']:
            raise RuntimeError('Owned process exit, descendant cleanup or window cleanup was not clean')
        if options.self_test and not observed:
            raise RuntimeError('The private harmless window was not observed')
        result['accepted'] = True
    except BaseException as error:
        result.update({'error': type(error).__name__ + ': ' + str(error), 'win32': getattr(error, 'errno', None)})
    finally:
        if desktop:
            try:
                desktop.close()
                result['desktopClosed'] = True
            except BaseException as error:
                result.update({'accepted': False, 'cleanupError': str(error)})
            result['forcedCleanup'] = desktop.forced
            result.update(desktop.cleanup)
            result['observerDesktopUnchanged'] = current_desktop() == desktop.original
            result['foregroundUnchanged'] = int(GetForegroundWindow() or 0) == desktop.foreground
            if not result['observerDesktopUnchanged']:
                result['accepted'] = False
        result_path.write_text(json.dumps(result, indent=2) + '\n')
        emit({'event': 'complete', **result})
    return 0 if result['accepted'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
