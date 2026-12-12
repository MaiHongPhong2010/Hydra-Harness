"""Run Desktop permission policy write/restore smokes on an unswitched private Windows desktop."""

import argparse
import ctypes
from ctypes import wintypes as w
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('cef_worker', Path(__file__).with_name('cef-worker-shutdown.py'))
worker_fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker_fixture)


class BasicLimits(ctypes.Structure):
    _fields_ = [('process_time', ctypes.c_int64), ('job_time', ctypes.c_int64), ('flags', w.DWORD),
                ('minimum', ctypes.c_size_t), ('maximum', ctypes.c_size_t), ('active', w.DWORD),
                ('affinity', ctypes.c_size_t), ('priority', w.DWORD), ('scheduling', w.DWORD)]


class Limits(ctypes.Structure):
    _fields_ = [('basic', BasicLimits), ('io', ctypes.c_uint64 * 6),
                ('process_memory', ctypes.c_size_t), ('job_memory', ctypes.c_size_t),
                ('peak_process', ctypes.c_size_t), ('peak_job', ctypes.c_size_t)]


class Job:
    def __init__(self):
        self.api = ctypes.WinDLL('kernel32', use_last_error=True)
        self.api.CreateJobObjectW.argtypes = [ctypes.c_void_p, w.LPCWSTR]
        self.api.CreateJobObjectW.restype = w.HANDLE
        self.api.SetInformationJobObject.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD]
        self.api.QueryInformationJobObject.argtypes = [w.HANDLE, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.c_void_p]
        self.api.AssignProcessToJobObject.argtypes = [w.HANDLE, w.HANDLE]
        self.api.CloseHandle.argtypes = [w.HANDLE]
        self.handle = self.api.CreateJobObjectW(None, None)
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())
        limits = Limits()
        limits.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not self.api.SetInformationJobObject(self.handle, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
            self.close()
            raise ctypes.WinError(ctypes.get_last_error())

    def assign(self, process):
        if not self.api.AssignProcessToJobObject(self.handle, process):
            raise ctypes.WinError(ctypes.get_last_error())

    def members(self):
        buffer = ctypes.create_string_buffer(8 + 8 * 1024)
        if not self.api.QueryInformationJobObject(self.handle, 3, buffer, len(buffer), None):
            raise ctypes.WinError(ctypes.get_last_error())
        count = w.DWORD.from_buffer(buffer, 4).value
        return list((ctypes.c_size_t * count).from_buffer(buffer, 8))

    def close(self):
        if self.handle:
            self.api.CloseHandle(self.handle)
            self.handle = None


def identity_source():
    return '''import ctypes, ctypes.wintypes as w, json, sys
api=ctypes.WinDLL('user32',use_last_error=True); kernel=ctypes.WinDLL('kernel32')
api.GetThreadDesktop.argtypes=[w.DWORD]; api.GetThreadDesktop.restype=w.HANDLE
api.GetUserObjectInformationW.argtypes=[w.HANDLE,ctypes.c_int,ctypes.c_void_p,w.DWORD,ctypes.POINTER(w.DWORD)]
name=ctypes.create_unicode_buffer(256); size=w.DWORD()
if not api.GetUserObjectInformationW(api.GetThreadDesktop(kernel.GetCurrentThreadId()),2,name,ctypes.sizeof(name),ctypes.byref(size)): raise ctypes.WinError(ctypes.get_last_error())
if name.value!=sys.argv[1] or name.value.lower()=='default': raise RuntimeError('Unverified private desktop')
security=ctypes.WinDLL('advapi32',use_last_error=True)
kernel.GetCurrentProcess.restype=w.HANDLE; kernel.CloseHandle.argtypes=[w.HANDLE]
security.OpenProcessToken.argtypes=[w.HANDLE,w.DWORD,ctypes.POINTER(w.HANDLE)]
security.GetTokenInformation.argtypes=[w.HANDLE,ctypes.c_int,ctypes.c_void_p,w.DWORD,ctypes.POINTER(w.DWORD)]
security.GetSidSubAuthorityCount.argtypes=[ctypes.c_void_p]; security.GetSidSubAuthorityCount.restype=ctypes.POINTER(w.BYTE)
security.GetSidSubAuthority.argtypes=[ctypes.c_void_p,w.DWORD]; security.GetSidSubAuthority.restype=ctypes.POINTER(w.DWORD)
token=w.HANDLE(); needed=w.DWORD(); elevated=w.DWORD()
if not security.OpenProcessToken(kernel.GetCurrentProcess(),8,ctypes.byref(token)): raise RuntimeError('OpenProcessToken: '+str(ctypes.WinError(ctypes.get_last_error())))
try:
    if not security.GetTokenInformation(token,20,ctypes.byref(elevated),ctypes.sizeof(elevated),ctypes.byref(needed)): raise ctypes.WinError(ctypes.get_last_error())
    security.GetTokenInformation(token,25,None,0,ctypes.byref(needed))
    level=ctypes.create_string_buffer(needed.value)
    if not security.GetTokenInformation(token,25,level,len(level),ctypes.byref(needed)): raise ctypes.WinError(ctypes.get_last_error())
    sid=ctypes.c_void_p.from_buffer(level).value
    integrity=security.GetSidSubAuthority(sid,security.GetSidSubAuthorityCount(sid)[0]-1)[0]
finally: kernel.CloseHandle(token)
print(json.dumps({'desktop':name.value,'pid':kernel.GetCurrentProcessId(),'elevated':bool(elevated.value),'integrity':integrity}))
'''


def benign_chain(windows, node, directory):
    source = identity_source()
    node_source = "const {spawnSync}=require('node:child_process'); const child=spawnSync(process.argv[1],['-I','-c',process.argv[2],process.argv[3]],{encoding:'utf8',windowsHide:true,env:{SystemRoot:process.env.SystemRoot}});process.stdout.write(child.stdout);process.stderr.write(child.stderr);process.exit(child.status??1)"
    parent = source + '''import subprocess
from pathlib import Path
probe = Path('standard-user-write-probe')
probe.mkdir()
(probe / 'data').write_text('private profile')
assert (probe / 'data').read_text() == 'private profile'
(probe / 'data').unlink()
probe.rmdir()
child=subprocess.run([sys.argv[2],'-e',sys.argv[3],sys.executable,sys.argv[4],sys.argv[1]],capture_output=True,text=True,creationflags=subprocess.CREATE_NO_WINDOW,timeout=10)
print(child.stdout.strip())
if child.returncode: raise RuntimeError(child.stderr)
'''
    job = Job()
    process = None
    try:
        process = worker_fixture.PrivateProcess([sys.executable, '-I', '-c', parent, windows.desktop_name,
                                                str(node), node_source, source], directory,
                                               {'SystemRoot': os.environ['SystemRoot']}, windows.desktop_name,
                                               before_resume=job.assign, standard_user=True)
        process.stdin.close()
        code = process.wait(15)
        output, error = process.stdout.read(8192), process.stderr.read(8192)
        records = [json.loads(line) for line in output.splitlines()]
        deadline = time.monotonic() + 5
        while job.members() and time.monotonic() < deadline:
            time.sleep(.05)
        remaining = job.members()
        if code != 0 or len(records) != 2 or any(item['desktop'] != windows.desktop_name or item['elevated']
                                               or item['integrity'] != 0x2000 for item in records) or remaining:
            raise RuntimeError(f'Benign private job chain failed: {code} {output} {error} remaining={remaining}')
        return {'exitCode': code, 'identities': records, 'remainingProcesses': [],
                'standardUser': process.standard_user, 'privilegesReduced': process.privileges_reduced}
    finally:
        job.close()
        if process is not None:
            if process.poll() is None:
                process.wait(5)
            process.stdin.close()
            process.stdout.close()
            process.stderr.close()
            process.release()


def phase(windows, command, environment, home, restore, scenario='site-permissions'):
    job = Job()
    process = None
    stop = threading.Event()
    stdout, stderr, violations, private_windows = [], [], [], {}
    foreground = windows.foreground()
    report = {'phase': ('restore' if restore else 'write') if scenario == 'site-permissions' else 'agent-input',
              'initialForeground': foreground}

    def read(stream, lines):
        while line := stream.readline(8 * 1024 * 1024 + 1):
            if sum(map(len, lines)) < 8 * 1024 * 1024:
                lines.append(line)

    def monitor():
        try:
            while not stop.is_set():
                members = set(job.members())
                handle = windows.foreground()
                owner = w.DWORD()
                windows.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
                if owner.value in members:
                    violations.append({'foreground': handle, 'pid': owner.value})
                @windows.callback
                def current(handle, _):
                    owner = w.DWORD()
                    windows.api.GetWindowThreadProcessId(handle, ctypes.byref(owner))
                    if owner.value in members and windows.api.IsWindowVisible(handle):
                        violations.append({'visibleOnInputDesktop': int(handle), 'pid': owner.value})
                    return True
                windows.api.EnumWindows(current, 0)
                for pid in members:
                    for window in windows.inventory(pid):
                        private_windows[window['handle']] = {**window, 'pid': pid}
                stop.wait(.02)
        except OSError as error:
            violations.append({'monitorError': str(error)})

    readers = []
    started = time.monotonic()
    try:
        process = worker_fixture.PrivateProcess(command, home, environment, windows.desktop_name,
                                                before_resume=job.assign, standard_user=True)
        process.stdin.close()
        report['desktopPid'] = process.pid
        report['standardUser'] = process.standard_user
        report['privilegesReduced'] = process.privileges_reduced
        readers = [threading.Thread(target=read, args=(process.stdout, stdout), daemon=True),
                   threading.Thread(target=read, args=(process.stderr, stderr), daemon=True),
                   threading.Thread(target=monitor, daemon=True)]
        for thread in readers:
            thread.start()
        deadline = time.monotonic() + 100
        while process.poll() is None and not violations and time.monotonic() < deadline:
            time.sleep(.05)
        if violations:
            raise RuntimeError('An owned process exposed a window on the input desktop')
        report['exitCode'] = process.wait(1)
        remaining_deadline = time.monotonic() + 5
        while job.members() and time.monotonic() < remaining_deadline:
            time.sleep(.05)
        report['remainingProcesses'] = job.members()
        report['seconds'] = round(time.monotonic() - started, 4)
    except Exception as error:
        report['error'] = str(error)
    finally:
        stop.set()
        if readers:
            readers[-1].join(3)
        report['cleanupTerminatedPids'] = job.members()
        job.close()
        if process is not None:
            if process.poll() is None:
                process.wait(5)
            for thread in readers:
                thread.join(3)
            if any(thread.is_alive() for thread in readers):
                raise RuntimeError('Desktop pipes did not reach EOF after owned process cleanup')
            process.stdout.close()
            process.stderr.close()
            process.release()
        report.update(stdout=''.join(stdout), stderr=''.join(stderr), violations=violations,
                      privateWindows=list(private_windows.values()), finalForeground=windows.foreground())
    summaries = []
    for line in stdout:
        try:
            value = json.loads(line)
        except ValueError:
            continue
        if isinstance(value, dict) and 'browser' in value:
            summaries.append(value)
    report['summary'] = summaries[-1] if summaries else None
    if report.get('exitCode') != 0 or report.get('remainingProcesses', ['unmeasured']) or report['summary'] is None:
        report.setdefault('error', 'Desktop did not pass and close all owned processes normally')
    else:
        summary = report['summary']
        if summary.get('ok') is not True or summary.get('hostExited') is not True:
            report['error'] = 'Desktop did not return normal Host shutdown evidence'
        if scenario == 'site-permissions':
            policy = summary.get('browser', {}).get('sitePermissionPolicy', {})
            if policy.get('phase') != report['phase']:
                report['error'] = 'Desktop did not return the expected Site Permissions policy evidence'
            if not restore and not all(policy.get(key) is True for key in ('takeoverCancelled', 'lateGrantIgnored', 'sameTab')):
                report['error'] = 'Desktop did not verify same-tab takeover and stale replies'
            if not restore:
                diagnostics = policy.get('locationDiagnostics', [])
                states = {'allowed': (4, 'granted'), 'not-determined': (3, 'prompt'),
                          'denied-by-system': (0, 'denied'), 'not-declared-by-app': (1, 'denied'),
                          'denied-by-user': (2, 'denied')}
                if len(diagnostics) != 3:
                    report['error'] = 'Desktop omitted the real worker location capability and CEF ALLOW evidence'
                for diagnostic in diagnostics:
                    system = diagnostic.get('systemLocation', {})
                    expected = states.get(system.get('status'))
                    if (diagnostic.get('origin') != policy.get('origin') or diagnostic.get('chromium') != '158.0.8127.89'
                            or diagnostic.get('geolocation') != 1
                            or diagnostic.get('geolocationWithOptions') != {'precise': 1, 'approximate': 1}
                            or 'error' in system or expected is None or system.get('value') != expected[0]
                            or diagnostic.get('expectedState') != expected[1]):
                        report['error'] = 'Desktop returned invalid CEF ALLOW or Windows location capability evidence'
        else:
            pointer = summary.get('browser', {}).get('agentPointer', {})
            if (not isinstance(pointer, dict) or not pointer.get('revoked') or not pointer.get('inventories')
                    or pointer.get('assignedTabId') == pointer.get('userTabId')
                    or pointer.get('pages', {}).get('user', {}).get('events') != []):
                report['error'] = 'Desktop did not return assigned-tab input and revocation evidence'
            if scenario == 'pointer-indicator' and not pointer.get('nativeIndicator', {}).get('parity'):
                report['error'] = 'Desktop did not return real native indicator and page evidence'
            if scenario == 'pointer-indicator':
                native = pointer.get('nativeIndicator', {})
                stages = native.get('stages', [])
                expected = ['personal-before-input', 'personal-after-input', 'assigned-before-fresh-input',
                            'assigned-visible', 'personal-after-visible-pointer', 'taken-over',
                            'restored-before-fresh-input', 'recovered-visible', 'visible-taken-over',
                            'new-owner-before-input', 'new-owner-visible', 'navigated', 'new-document-visible', 'closed-tab']
                if [stage.get('stage') for stage in stages] != expected:
                    report['error'] = 'Desktop omitted a required native pointer ownership stage'
        if report['cleanupTerminatedPids']:
            report['error'] = 'Owned processes required forced cleanup'
    return report


def permission_diagnostics(home):
    """Read persisted permission values and Windows location policy without changing consent."""
    import winreg

    report = {'preferences': [], 'windowsLocation': {}}
    for path in home.rglob('Preferences'):
        item = {'path': str(path.relative_to(home))}
        try:
            preferences = json.loads(path.read_text(encoding='utf-8'))
            profile = preferences['profile']
            item['exceptions'] = {key: value for key, value in profile.get('content_settings', {}).get('exceptions', {}).items()
                                  if 'geolocation' in key or key == 'notifications'}
            item['defaults'] = {key: value for key, value in profile.get('default_content_setting_values', {}).items()
                                if 'geolocation' in key or key == 'notifications'}
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            item['error'] = str(error)
        report['preferences'].append(item)
    for name, hive, path, value in (
        ('userConsent', winreg.HKEY_CURRENT_USER, r'Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location', 'Value'),
        ('machineConsent', winreg.HKEY_LOCAL_MACHINE, r'Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location', 'Value'),
        ('disabledByPolicy', winreg.HKEY_LOCAL_MACHINE, r'Software\Policies\Microsoft\Windows\LocationAndSensors', 'DisableLocation'),
        ('serviceStart', winreg.HKEY_LOCAL_MACHINE, r'SYSTEM\CurrentControlSet\Services\lfsvc', 'Start'),
    ):
        try:
            with winreg.OpenKey(hive, path) as key:
                report['windowsLocation'][name] = winreg.QueryValueEx(key, value)[0]
        except FileNotFoundError:
            report['windowsLocation'][name] = 'unset'
        except OSError as error:
            report['windowsLocation'][name] = {'error': str(error)}
    return report


def prepare_standard_user_home(home, temporary_root):
    """Grant only the fixture user's SID access to a new, empty, direct child before reducing privileges."""
    if home.resolve(strict=True).parent != temporary_root.resolve(strict=True) or home.is_symlink() or any(home.iterdir()):
        raise ValueError('Expected an empty disposable Desktop home under the temporary root')
    if ctypes.windll.shell32.IsUserAnAdmin():
        system = Path(os.environ['SystemRoot']) / 'System32'
        sid = worker_fixture.current_user_sid()
        # Elevated default ACLs may grant Administrators without granting the restricted user.
        for options in (('/grant', f'*{sid}:(OI)(CI)F'), ('/setintegritylevel', '(OI)(CI)M')):
            subprocess.run([str(system / 'icacls.exe'), str(home), *options],
                           check=True, capture_output=True, text=True, creationflags=subprocess.CREATE_NO_WINDOW)


def main(scenario='site-permissions'):
    parser = argparse.ArgumentParser(description=__doc__ if scenario == 'site-permissions' else
                                     'Run assigned-tab input and takeover acceptance on a private Windows desktop.')
    for name in ('desktop', 'entry', 'host', 'node', 'worker', 'temporary-root'):
        parser.add_argument('--' + name, type=Path, required=name in ('node', 'temporary-root'))
    parser.add_argument('--probe-only', action='store_true')
    args = parser.parse_args()
    if not args.probe_only:
        for name in ('desktop', 'entry', 'host', 'worker'):
            if getattr(args, name) is None:
                parser.error('--' + name + ' is required outside --probe-only')
    for name, value in vars(args).items():
        if isinstance(value, Path):
            setattr(args, name, value.resolve(strict=True))
    windows = worker_fixture.Windows()
    home = Path(tempfile.mkdtemp(prefix='hcf-', dir=args.temporary_root)).resolve(strict=True)
    report = {'status': 'failed', 'home': str(home), 'desktop': windows.desktop_name, 'phases': []}
    try:
        prepare_standard_user_home(home, args.temporary_root)
        temporary = home / 'tmp'
        temporary.mkdir()
        worker_fixture.verify_desktop(windows, args.temporary_root)
        report['benignChain'] = benign_chain(windows, args.node, home)
        if args.probe_only:
            report['status'] = 'probe-passed'
        else:
            with socket.socket() as listener:
                listener.bind(('127.0.0.1', 0))
                port = listener.getsockname()[1]
            environment = {key: value for key, value in os.environ.items()
                           if not key.upper().startswith(('HYDRA_', 'WEBVIEW2_', 'ELECTRON_'))
                           and key.upper() not in ('NODE_OPTIONS', 'NODE_PATH')
                           and not any(word in key.upper() for word in ('KEY', 'TOKEN', 'SECRET', 'PASSWORD'))}
            environment.update(HYDRA_HOME=str(home), HYDRA_AGENTS_HOME=str(home / 'agents'),
                               HYDRA_DESKTOP_CEF_LAB_WORKER=str(args.worker),
                               TEMP=str(temporary), TMP=str(temporary))
            if scenario == 'site-permissions':
                environment.update(HYDRA_CEF_LAB_SMOKE_SITE_PERMISSION_POLICY='1', HYDRA_CEF_LAB_SMOKE_POLICY_PORT=str(port))
            else:
                environment['HYDRA_CEF_LAB_SMOKE_AGENT_INPUT'] = '1'
            if scenario == 'pointer-indicator':
                environment.update(HYDRA_CEF_LAB_SMOKE_POINTER_INSPECTOR=str(Path(__file__).with_name('cef-pointer-inspect.py')),
                                   HYDRA_CEF_LAB_SMOKE_POINTER_PYTHON=sys.executable,
                                   HYDRA_CEF_LAB_SMOKE_PRIVATE_DESKTOP=windows.desktop_name)
            command = [str(args.desktop), '--node', str(args.node), '--entry', str(args.entry), '--host', str(args.host), '--smoke-browser']
            report['command'] = command
            report['artifacts'] = {}
            for name, path in (('desktop', args.desktop), ('entry', args.entry), ('host', args.host),
                               ('worker', args.worker), ('workerDll', args.worker.with_suffix('.dll'))):
                with path.open('rb') as stream:
                    report['artifacts'][name] = {'path': str(path), 'sha256': hashlib.file_digest(stream, 'sha256').hexdigest()}
            report['hostFiles'] = {}
            for path in args.host.parent.glob('*.cjs'):
                with path.open('rb') as stream:
                    report['hostFiles'][path.name] = hashlib.file_digest(stream, 'sha256').hexdigest()
            for restore in ((False, True) if scenario == 'site-permissions' else (False,)):
                environment['HYDRA_CEF_LAB_SMOKE_POLICY_RESTORE'] = '1' if restore else '0'
                result = phase(windows, command, environment, home, restore, scenario)
                report['phases'].append(result)
                if result.get('error'):
                    raise RuntimeError(result['error'])
            if scenario == 'site-permissions':
                write, restored = [result['summary']['browser']['sitePermissionPolicy'] for result in report['phases']]
                if write['origin'] != restored['origin'] or write['persisted'] != restored['persisted']:
                    raise RuntimeError('Desktop did not restore the same origin and persisted rule')
                report['profile'] = json.loads((home / 'desktop-cef-lab/native/cef-hydra-profile.json').read_text())
            report['status'] = 'passed'
    except Exception as error:
        report['error'] = str(error)
    finally:
        windows.close()
        if scenario == 'site-permissions' and not args.probe_only:
            report['permissionDiagnostics'] = permission_diagnostics(home)
        if home.parent != args.temporary_root or home.is_symlink():
            raise RuntimeError('Refusing cleanup outside the disposable Desktop home')
        for attempt in range(51):
            try:
                shutil.rmtree(home)
                break
            except OSError:
                if attempt == 50:
                    report['status'] = 'failed'
                    report.setdefault('error', 'Disposable Desktop home remained locked after owned job cleanup')
                    break
                time.sleep(.1)
        report['homeRemoved'] = not home.exists()
    print(json.dumps(report))
    return 0 if report['status'] in ('passed', 'probe-passed') else 1


if __name__ == '__main__':
    sys.exit(main())
