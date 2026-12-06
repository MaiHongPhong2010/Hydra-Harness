"""Probe a non-activating layered child window on an unswitched private Windows desktop; no CEF is launched."""

import argparse
import ctypes
from ctypes import wintypes as w
import importlib.util
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('cef_desktop', Path(__file__).with_name('cef-desktop-site-permissions.py'))
shared = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shared)

WS_CHILD, WS_DISABLED, WS_VISIBLE = 0x40000000, 0x08000000, 0x10000000
WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_EX_NOACTIVATE, WS_EX_NOPARENTNOTIFY = 0x80000, 0x20, 0x08000000, 4
WM_NCHITTEST, WM_MOUSEACTIVATE, WM_SETFOCUS, WM_ACTIVATE = 0x84, 0x21, 7, 6


def child(expected_desktop):
    api = ctypes.WinDLL('user32', use_last_error=True)
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    gdi = ctypes.WinDLL('gdi32', use_last_error=True)
    callback_type = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)

    class WindowClass(ctypes.Structure):
        _fields_ = [('style', w.UINT), ('procedure', callback_type), ('class_extra', ctypes.c_int),
                    ('window_extra', ctypes.c_int), ('instance', w.HINSTANCE), ('icon', w.HICON),
                    ('cursor', w.HANDLE), ('background', w.HBRUSH), ('menu', w.LPCWSTR), ('name', w.LPCWSTR)]

    class BitmapHeader(ctypes.Structure):
        _fields_ = [('size', w.DWORD), ('width', w.LONG), ('height', w.LONG), ('planes', w.WORD),
                    ('bits', w.WORD), ('compression', w.DWORD), ('image_size', w.DWORD),
                    ('x_pixels', w.LONG), ('y_pixels', w.LONG), ('colors', w.DWORD), ('important', w.DWORD)]

    class BitmapInfo(ctypes.Structure):
        _fields_ = [('header', BitmapHeader), ('color', w.DWORD)]

    class Blend(ctypes.Structure):
        _fields_ = [('operation', w.BYTE), ('flags', w.BYTE), ('alpha', w.BYTE), ('format', w.BYTE)]

    signatures = {
        'GetThreadDesktop': ([w.DWORD], w.HANDLE),
        'GetUserObjectInformationW': ([w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD)], w.BOOL),
        'GetWindowThreadProcessId': ([w.HWND, ctypes.POINTER(w.DWORD)], w.DWORD),
        'RegisterClassW': ([ctypes.POINTER(WindowClass)], w.WORD),
        'CreateWindowExW': ([w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, ctypes.c_int, ctypes.c_int,
                             ctypes.c_int, ctypes.c_int, w.HWND, w.HMENU, w.HINSTANCE, ctypes.c_void_p], w.HWND),
        'DefWindowProcW': ([w.HWND, w.UINT, w.WPARAM, w.LPARAM], ctypes.c_ssize_t),
        'SendMessageW': ([w.HWND, w.UINT, w.WPARAM, w.LPARAM], ctypes.c_ssize_t),
        'GetWindowLongPtrW': ([w.HWND, ctypes.c_int], ctypes.c_ssize_t),
        'GetActiveWindow': ([], w.HWND), 'GetFocus': ([], w.HWND),
        'SetThreadDpiAwarenessContext': ([ctypes.c_void_p], ctypes.c_void_p),
        'GetDpiForWindow': ([w.HWND], w.UINT),
        'UpdateLayeredWindow': ([w.HWND, w.HDC, ctypes.POINTER(w.POINT), ctypes.POINTER(w.SIZE),
                                 w.HDC, ctypes.POINTER(w.POINT), w.DWORD, ctypes.POINTER(Blend), w.DWORD], w.BOOL),
        'SetWindowPos': ([w.HWND, w.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, w.UINT], w.BOOL),
        'ChildWindowFromPointEx': ([w.HWND, w.POINT, w.UINT], w.HWND),
        'RealChildWindowFromPoint': ([w.HWND, w.POINT], w.HWND),
        'ClientToScreen': ([w.HWND, ctypes.POINTER(w.POINT)], w.BOOL),
        'GetWindowRect': ([w.HWND, ctypes.POINTER(w.RECT)], w.BOOL),
        'GetParent': ([w.HWND], w.HWND), 'IsWindowVisible': ([w.HWND], w.BOOL),
        'IsWindow': ([w.HWND], w.BOOL), 'DestroyWindow': ([w.HWND], w.BOOL),
        'ShowWindow': ([w.HWND, ctypes.c_int], w.BOOL),
        'UnregisterClassW': ([w.LPCWSTR, w.HINSTANCE], w.BOOL),
    }
    for name, (arguments, result) in signatures.items():
        function = getattr(api, name)
        function.argtypes, function.restype = arguments, result
    kernel.GetModuleHandleW.argtypes, kernel.GetModuleHandleW.restype = [w.LPCWSTR], w.HMODULE
    gdi.CreateCompatibleDC.argtypes, gdi.CreateCompatibleDC.restype = [w.HDC], w.HDC
    gdi.CreateDIBSection.argtypes = [w.HDC, ctypes.POINTER(BitmapInfo), w.UINT, ctypes.POINTER(ctypes.c_void_p), w.HANDLE, w.DWORD]
    gdi.CreateDIBSection.restype = w.HBITMAP
    gdi.SelectObject.argtypes, gdi.SelectObject.restype = [w.HDC, w.HGDIOBJ], w.HGDIOBJ
    gdi.DeleteObject.argtypes, gdi.DeleteObject.restype = [w.HGDIOBJ], w.BOOL
    gdi.DeleteDC.argtypes, gdi.DeleteDC.restype = [w.HDC], w.BOOL

    def desktop_name(thread):
        buffer, size = ctypes.create_unicode_buffer(256), w.DWORD()
        if not api.GetUserObjectInformationW(api.GetThreadDesktop(thread), 2, buffer, ctypes.sizeof(buffer), ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        return buffer.value

    pid, thread = kernel.GetCurrentProcessId(), kernel.GetCurrentThreadId()
    if desktop_name(thread) != expected_desktop or expected_desktop.lower() == 'default':
        raise RuntimeError('The window probe is not on its verified private desktop')
    dpi_context = api.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))
    if not dpi_context:
        raise ctypes.WinError(ctypes.get_last_error())
    instance = kernel.GetModuleHandleW(None)
    classes, handles, overlay_handles = [], [], set()
    messages = {'pointerDown': {}, 'pointerUp': {}, 'focus': {}, 'activation': {}, 'paint': {}}
    callback_errors = []
    memory_dc, bitmap, previous_bitmap = None, None, None

    @callback_type
    def procedure(handle, message, first, second):
        try:
            category = {0x201: 'pointerDown', 0x202: 'pointerUp', WM_SETFOCUS: 'focus', WM_ACTIVATE: 'activation'}.get(message)
            if category is not None:
                key = str(handle)
                messages[category][key] = messages[category].get(key, 0) + 1
            if handle in overlay_handles:
                if message == WM_NCHITTEST:
                    return -1  # HTTRANSPARENT; WS_EX_TRANSPARENT also covers layered-window routing.
                if message == WM_MOUSEACTIVATE:
                    return 3  # MA_NOACTIVATE; the pointer never consumes a focus request.
                if message == 0x0f:
                    messages['paint'][str(handle)] = messages['paint'].get(str(handle), 0) + 1
            return api.DefWindowProcW(handle, message, first, second)
        except Exception as error:
            callback_errors.append(str(error))
            return 0

    def create(name, parent, style, extended, bounds):
        if name not in classes:
            entry = WindowClass(0, procedure, 0, 0, instance, None, None, None, None, name)
            if not api.RegisterClassW(ctypes.byref(entry)):
                raise ctypes.WinError(ctypes.get_last_error())
            classes.append(name)
        handle = api.CreateWindowExW(extended, name, '', style, *bounds, parent, None, instance, None)
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        handles.append(handle)
        owner = w.DWORD()
        owner_thread = api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
        if owner.value != pid or desktop_name(owner_thread) != expected_desktop:
            raise RuntimeError('Refusing a window outside the private probe process')
        return handle

    def focus():
        return {'active': int(api.GetActiveWindow() or 0), 'focused': int(api.GetFocus() or 0)}

    report = {'desktop': expected_desktop, 'pid': pid, 'thread': thread, 'classes': classes, 'messages': messages}
    try:
        root = create('HydraPointerProbeRoot', None, 0x00cf0000, WS_EX_NOACTIVATE, (0, 0, 400, 280))
        viewport = create('HydraPointerProbeViewport', root, WS_CHILD | WS_VISIBLE, 0, (10, 10, 320, 200))
        target = create('HydraPointerProbeTarget', viewport, WS_CHILD | WS_VISIBLE, 0, (0, 0, 320, 200))
        api.ShowWindow(root, 4)
        initial_focus = focus()
        extended = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY
        overlay = create('HydraPointerProbeIndicator', viewport, WS_CHILD | WS_DISABLED, extended, (40, 40, 32, 32))
        overlay_handles.add(overlay)
        memory_dc = gdi.CreateCompatibleDC(None)
        info = BitmapInfo(BitmapHeader(ctypes.sizeof(BitmapHeader), 32, -32, 1, 32, 0, 0, 0, 0, 0, 0), 0)
        bits = ctypes.c_void_p()
        bitmap = gdi.CreateDIBSection(memory_dc, ctypes.byref(info), 0, ctypes.byref(bits), None, 0)
        if not memory_dc or not bitmap or not bits.value:
            raise ctypes.WinError(ctypes.get_last_error())
        previous_bitmap = gdi.SelectObject(memory_dc, bitmap)
        if not previous_bitmap or previous_bitmap == ctypes.c_void_p(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        pixels = (ctypes.c_uint32 * (32 * 32)).from_address(bits.value)
        for y in range(32):
            for x in range(32):
                arrow = 1 <= y <= 24 and 1 <= x <= min(13, y * 3 // 5 + 1)
                pixels[y * 32 + x] = 0xff00aaff if arrow else 0
        opaque = sum(pixel >> 24 != 0 for pixel in pixels)
        bitmap_hash = hashlib.sha256(bytes(pixels)).hexdigest()
        size, source, blend = w.SIZE(32, 32), w.POINT(0, 0), Blend(0, 0, 255, 1)
        updated = api.UpdateLayeredWindow(overlay, None, None, ctypes.byref(size), memory_dc,
                                          ctypes.byref(source), 0, ctypes.byref(blend), 2)
        if not updated:
            raise ctypes.WinError(ctypes.get_last_error())
        if not api.SetWindowPos(overlay, None, 40, 40, 32, 32, 0x10 | 0x40):
            raise ctypes.WinError(ctypes.get_last_error())
        position = w.POINT(44, 44)
        resolved = int(api.ChildWindowFromPointEx(viewport, position, 7) or 0)
        real_child = int(api.RealChildWindowFromPoint(viewport, position) or 0)
        screen = w.POINT(position.x, position.y)
        if not api.ClientToScreen(viewport, ctypes.byref(screen)):
            raise ctypes.WinError(ctypes.get_last_error())
        packed = (screen.x & 0xffff) | ((screen.y & 0xffff) << 16)
        hit = api.SendMessageW(overlay, WM_NCHITTEST, 0, packed)
        activate = api.SendMessageW(overlay, WM_MOUSEACTIVATE, root, 0x201 << 16)
        before_messages = focus()
        api.SendMessageW(resolved, 0x201, 1, (44 << 16) | 44)
        api.SendMessageW(resolved, 0x202, 0, (44 << 16) | 44)
        after_messages = focus()
        blocker = create('HydraPointerProbeBlocker', viewport, WS_CHILD | WS_VISIBLE, 0, (40, 40, 32, 32))
        if not api.SetWindowPos(blocker, None, 40, 40, 32, 32, 0x10 | 0x40):
            raise ctypes.WinError(ctypes.get_last_error())
        blocked = int(api.ChildWindowFromPointEx(viewport, position, 7) or 0)
        if not api.DestroyWindow(blocker):
            raise ctypes.WinError(ctypes.get_last_error())
        point = w.POINT(40, 40)
        api.ClientToScreen(viewport, ctypes.byref(point))
        rect = w.RECT()
        api.GetWindowRect(overlay, ctypes.byref(rect))
        report.update(root=root, viewport=viewport, target=target, indicator=overlay,
                      style=api.GetWindowLongPtrW(overlay, -16) & 0xffffffff,
                      extendedStyle=api.GetWindowLongPtrW(overlay, -20) & 0xffffffff,
                      parent=int(api.GetParent(overlay) or 0), dpi=api.GetDpiForWindow(overlay),
                      visible=bool(api.IsWindowVisible(overlay)), hitTest=hit, mouseActivate=activate,
                      resolvedChild=resolved, realChild=real_child, blocker=blocker, blockedChild=blocked,
                      expectedScreenPoint=[point.x, point.y], rect=[rect.left, rect.top, rect.right, rect.bottom],
                      initialFocus=initial_focus, beforeMessages=before_messages, afterMessages=after_messages,
                      updateLayeredWindow=updated, bitmapOpaquePixels=opaque, bitmapSha256=bitmap_hash)
        assert report['style'] & (WS_CHILD | WS_DISABLED) == WS_CHILD | WS_DISABLED
        assert report['extendedStyle'] & extended == extended
        assert report['parent'] == viewport and report['visible']
        assert hit == -1 and activate == 3
        assert resolved == target and blocked == blocker
        assert initial_focus == before_messages == after_messages
        assert messages['pointerDown'].get(str(target)) == 1 and messages['pointerUp'].get(str(target)) == 1
        assert messages['pointerDown'].get(str(overlay), 0) == 0
        assert messages['focus'].get(str(overlay), 0) == 0 and messages['activation'].get(str(overlay), 0) == 0
        assert updated and 0 < opaque < len(pixels)
        assert [rect.left, rect.top] == [point.x, point.y]
        api.ShowWindow(overlay, 0)
        report['visibleAfterHide'] = bool(api.IsWindowVisible(overlay))
        assert not report['visibleAfterHide']
        assert not callback_errors, callback_errors
    except Exception as error:
        report['error'] = str(error) or type(error).__name__
    finally:
        if memory_dc and previous_bitmap:
            gdi.SelectObject(memory_dc, previous_bitmap)
        if bitmap and not gdi.DeleteObject(bitmap):
            callback_errors.append('The pointer bitmap remained allocated')
        if memory_dc and not gdi.DeleteDC(memory_dc):
            callback_errors.append('The pointer device context remained allocated')
        for handle in reversed(handles):
            if api.IsWindow(handle) and not api.DestroyWindow(handle):
                callback_errors.append(str(ctypes.WinError(ctypes.get_last_error())))
        report['remainingWindows'] = [handle for handle in handles if api.IsWindow(handle)]
        for name in reversed(classes):
            if not api.UnregisterClassW(name, instance):
                callback_errors.append(str(ctypes.WinError(ctypes.get_last_error())))
        api.SetThreadDpiAwarenessContext(dpi_context)
    if report['remainingWindows'] or callback_errors:
        report['error'] = f'Native window cleanup failed: {callback_errors}'
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--temporary-root', type=Path, required=True)
    parser.add_argument('--child-desktop', help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.child_desktop:
        report = child(args.child_desktop)
        print(json.dumps(report))
        return 1 if report.get('error') else 0
    temporary_root = args.temporary_root.resolve(strict=True)
    windows = shared.worker_fixture.Windows()
    home = Path(tempfile.mkdtemp(prefix='pointer-', dir=temporary_root)).resolve(strict=True)
    job, process = shared.Job(), None
    stop = threading.Event()
    violations = []
    initial_foreground = windows.foreground()
    report = {'status': 'failed', 'desktop': windows.desktop_name, 'home': str(home), 'initialForeground': initial_foreground}

    def monitor():
        try:
            while not stop.is_set():
                members = set(job.members())
                owner = w.DWORD()
                handle = windows.foreground()
                windows.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
                if owner.value in members:
                    violations.append({'foreground': handle, 'pid': owner.value})
                @windows.callback
                def visit(handle, _):
                    owner = w.DWORD()
                    windows.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
                    if owner.value in members and windows.api.IsWindowVisible(handle):
                        violations.append({'visibleOnInputDesktop': int(handle), 'pid': owner.value})
                    return True
                windows.api.EnumWindows(visit, 0)
                stop.wait(.01)
        except Exception as error:
            violations.append({'monitorError': str(error)})

    observer = threading.Thread(target=monitor, daemon=True)
    try:
        shared.worker_fixture.verify_desktop(windows, home)
        environment = {'SystemRoot': os.environ['SystemRoot'], 'TEMP': str(home), 'TMP': str(home)}
        command = [sys.executable, '-I', '-B', str(Path(__file__).resolve()), '--temporary-root', str(home),
                   '--child-desktop', windows.desktop_name]
        process = shared.worker_fixture.PrivateProcess(command, home, environment, windows.desktop_name, before_resume=job.assign)
        process.stdin.close()
        observer.start()
        report['exitCode'] = process.wait(15)
        report['stdout'], report['stderr'] = process.stdout.read(64 * 1024), process.stderr.read(16 * 1024)
        report['probe'] = json.loads(report['stdout']) if report['stdout'] else None
        deadline = time.monotonic() + 3
        while job.members() and time.monotonic() < deadline:
            time.sleep(.02)
        report['remainingProcesses'] = job.members()
        if report['exitCode'] != 0 or report['probe'] is None or report['remainingProcesses'] or violations:
            raise RuntimeError('The private native pointer-window probe did not pass')
        report['status'] = 'passed'
    except Exception as error:
        report['error'] = str(error)
    finally:
        stop.set()
        if observer.ident is not None:
            observer.join(3)
        report['cleanupTerminatedPids'] = job.members()
        job.close()
        if process is not None:
            if process.poll() is None:
                process.wait(5)
            process.stdin.close()
            process.stdout.close()
            process.stderr.close()
            process.release()
        report.update(violations=violations, finalForeground=windows.foreground())
        report['privateWindowsRemaining'] = windows.inventory((report.get('probe') or {}).get('pid', 0))
        windows.close()
        if home.parent != temporary_root or home.is_symlink():
            raise RuntimeError('Refusing cleanup outside the disposable pointer probe directory')
        shutil.rmtree(home)
        report['homeRemoved'] = not home.exists()
        if report['cleanupTerminatedPids'] or report['privateWindowsRemaining'] or violations or not report['homeRemoved']:
            report['status'] = 'failed'
            report.setdefault('error', 'The pointer probe did not leave the private desktop and process tree clean')
    print(json.dumps(report))
    return 0 if report['status'] == 'passed' else 1


if __name__ == '__main__':
    sys.exit(main())
