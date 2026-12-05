"""Inspect only the supplied worker's HWNDs from its verified non-input Windows desktop."""

import argparse
import ctypes
from ctypes import wintypes as w
import json
import time


def inspect(worker, expected_desktop):
    api = ctypes.WinDLL('user32', use_last_error=True)
    kernel = ctypes.WinDLL('kernel32')
    callback_type = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    class GuiInfo(ctypes.Structure):
        _fields_ = [('size', w.DWORD), ('flags', w.DWORD), ('active', w.HWND), ('focused', w.HWND),
                    ('capture', w.HWND), ('menu', w.HWND), ('move', w.HWND), ('caret', w.HWND), ('rect', w.RECT)]
    signatures = {
        'GetThreadDesktop': ([w.DWORD], w.HANDLE),
        'GetUserObjectInformationW': ([w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.POINTER(w.DWORD)], w.BOOL),
        'EnumWindows': ([callback_type, w.LPARAM], w.BOOL),
        'EnumChildWindows': ([w.HWND, callback_type, w.LPARAM], w.BOOL),
        'GetWindowThreadProcessId': ([w.HWND, ctypes.POINTER(w.DWORD)], w.DWORD),
        'GetGUIThreadInfo': ([w.DWORD, ctypes.POINTER(GuiInfo)], w.BOOL),
        'GetClassNameW': ([w.HWND, w.LPWSTR, ctypes.c_int], ctypes.c_int),
        'GetWindowRect': ([w.HWND, ctypes.POINTER(w.RECT)], w.BOOL),
        'IsWindowVisible': ([w.HWND], w.BOOL),
        'GetParent': ([w.HWND], w.HWND),
        'GetWindowLongPtrW': ([w.HWND, ctypes.c_int], ctypes.c_ssize_t),
        'IsChild': ([w.HWND, w.HWND], w.BOOL),
        'ScreenToClient': ([w.HWND, ctypes.POINTER(w.POINT)], w.BOOL),
        'ChildWindowFromPointEx': ([w.HWND, w.POINT, w.UINT], w.HWND),
        'RealChildWindowFromPoint': ([w.HWND, w.POINT], w.HWND),
        'SendMessageTimeoutW': ([w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT, ctypes.POINTER(ctypes.c_size_t)], ctypes.c_ssize_t),
    }
    for name, (arguments, result) in signatures.items():
        function = getattr(api, name)
        function.argtypes, function.restype = arguments, result

    def desktop(thread):
        name, size = ctypes.create_unicode_buffer(256), w.DWORD()
        if not api.GetUserObjectInformationW(api.GetThreadDesktop(thread), 2, name, ctypes.sizeof(name), ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        return name.value

    current = desktop(kernel.GetCurrentThreadId())
    if current != expected_desktop or not current.startswith('HydraCefShutdown-'):
        raise RuntimeError('Refusing to inspect outside the supplied private desktop')
    windows, errors = {}, []

    @callback_type
    def record(handle, _):
        owner = w.DWORD()
        thread = api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
        if owner.value != worker:
            return True
        try:
            if desktop(thread) != expected_desktop:
                raise RuntimeError('A worker HWND is outside the private desktop')
            name, rect = ctypes.create_unicode_buffer(128), w.RECT()
            if not api.GetClassNameW(handle, name, len(name)) or not api.GetWindowRect(handle, ctypes.byref(rect)):
                raise ctypes.WinError(ctypes.get_last_error())
            windows[int(handle)] = {'handle': int(handle), 'pid': owner.value, 'thread': thread, 'class': name.value,
                                    'visible': bool(api.IsWindowVisible(handle)), 'parent': int(api.GetParent(handle) or 0),
                                    'rect': [rect.left, rect.top, rect.right, rect.bottom],
                                    'style': api.GetWindowLongPtrW(handle, -16) & 0xffffffff,
                                    'extendedStyle': api.GetWindowLongPtrW(handle, -20) & 0xffffffff}
        except Exception as error:
            errors.append(str(error))
        return True

    @callback_type
    def visit(handle, _):
        record(handle, 0)
        api.EnumChildWindows(handle, record, 0)
        return True

    if not api.EnumWindows(visit, 0) or errors:
        raise RuntimeError('Private HWND enumeration failed: ' + repr(errors))
    roots = [item for item in windows.values() if item['class'] == 'HydraCefLab']
    if len(roots) != 1:
        raise RuntimeError('The private worker has no unique CEF root')
    gui = GuiInfo()
    gui.size = ctypes.sizeof(gui)
    if not api.GetGUIThreadInfo(roots[0]['thread'], ctypes.byref(gui)):
        raise ctypes.WinError(ctypes.get_last_error())
    gui_state = {'active': int(gui.active or 0), 'focused': int(gui.focused or 0), 'capture': int(gui.capture or 0)}
    indicators = [item for item in windows.values() if item['class'] == 'HydraAgentPointer']
    for item in indicators:
        handle, parent = item['handle'], item['parent']
        assert item['visible'] and api.IsChild(roots[0]['handle'], handle)
        assert item['style'] & 0x48000000 == 0x48000000
        assert item['extendedStyle'] & 0x08080024 == 0x08080024
        assert parent in windows and windows[parent]['class'].lower() == 'static'
        assert windows[parent]['parent'] == roots[0]['handle'] and windows[parent]['visible']
        screen = w.POINT(item['rect'][0] + 3, item['rect'][1] + 6)
        packed = (screen.x & 0xffff) | ((screen.y & 0xffff) << 16)
        hit = ctypes.c_size_t()
        if not api.SendMessageTimeoutW(handle, 0x84, 0, packed, 2, 1000, ctypes.byref(hit)):
            raise RuntimeError('The indicator hit-test did not reply')
        item['hitTest'] = ctypes.c_ssize_t(hit.value).value
        assert item['hitTest'] == -1
        point = w.POINT(screen.x, screen.y)
        if not api.ScreenToClient(parent, ctypes.byref(point)):
            raise ctypes.WinError(ctypes.get_last_error())
        target = int(api.ChildWindowFromPointEx(parent, point, 7) or 0)
        item['resolvedChild'] = target
        item['realChild'] = int(api.RealChildWindowFromPoint(parent, point) or 0)
        assert target and target != handle and target in windows
        assert windows[target]['pid'] == worker and api.IsChild(parent, target)
        item['gui'] = gui_state
        assert handle not in item['gui'].values()
    return {'desktop': current, 'workerPid': worker, 'root': roots[0], 'gui': gui_state, 'indicators': indicators}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--worker', type=int, required=True)
    parser.add_argument('--desktop', required=True)
    parser.add_argument('--expect', choices=('visible', 'absent'), required=True)
    args = parser.parse_args()
    deadline, absent_since = time.monotonic() + 4, None
    while True:
        report = inspect(args.worker, args.desktop)
        valid = len(report['indicators']) == (1 if args.expect == 'visible' else 0)
        if valid:
            absent_since = absent_since or time.monotonic()
            if args.expect == 'visible' or time.monotonic() - absent_since >= .3:
                print(json.dumps(report))
                return
        else:
            absent_since = None
        if time.monotonic() >= deadline:
            raise RuntimeError('The indicator did not reach ' + args.expect + ': ' + json.dumps(report))
        time.sleep(.04)


if __name__ == '__main__':
    main()
