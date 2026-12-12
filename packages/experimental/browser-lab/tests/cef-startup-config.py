"""Execute the worker's actual startup callback against a std-only command recorder, without CEF."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--output', type=Path, required=True)
args = parser.parse_args()
args.output.mkdir(parents=True, exist_ok=True)
source = Path(__file__).parent.parent / 'cef-worker/src/browser.rs'
text = source.read_text(encoding='utf-8')
start_feature = text.index('fn append_feature(')
feature = text[start_feature:text.index('\n\nwrap_app!', start_feature)]
start = text.index('{', text.index('fn on_before_command_line_processing(')) + 1
end = text.index('\n        }\n    }\n}', start)
body = text[start:end]
switch = '            command_line.append_switch(Some(&CefString::from("disable-default-apps")));\n'
assert body.count(switch) == 1
harness = r'''
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf};
struct CefString(String);
impl From<&str> for CefString { fn from(value: &str) -> Self { Self(value.into()) } }
impl From<&CefString> for CefString { fn from(value: &CefString) -> Self { Self(value.to_string()) } }
impl CefString { fn to_string(&self) -> String { self.0.clone() } }
#[derive(Default, Debug, PartialEq)]
struct CommandLine { switches: Vec<String>, values: RefCell<BTreeMap<String, String>> }
impl CommandLine {
    fn append_switch(&mut self, value: Option<&CefString>) { self.switches.push(value.unwrap().to_string()); }
    fn append_switch_with_value(&self, key: Option<&CefString>, value: Option<&CefString>) {
        self.values.borrow_mut().insert(key.unwrap().to_string(), value.unwrap().to_string());
    }
    fn switch_value(&self, name: Option<&CefString>) -> CefString {
        CefString(self.values.borrow().get(&name.unwrap().to_string()).cloned().unwrap_or_default())
    }
}
mod protected_host {
    pub fn port() -> Option<u16> {
        std::env::var("HYDRA_CEF_STARTUP_TEST_PORT").ok().map(|port| port.parse().unwrap())
    }
}
mod profile_data {
    pub fn extension_directory() -> Option<std::path::PathBuf> {
        std::env::var_os("HYDRA_CEF_STARTUP_TEST_HELPER").map(std::path::PathBuf::from)
    }
}
$FEATURE$
struct WorkerApp { retry_network_sandbox: bool }
impl WorkerApp {
    fn configure(&self, process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) { $BODY$ }
}
fn main() {
    let mut expected = CommandLine::default();
    expected.switches.push("disable-default-apps".into());
    expected.values.get_mut().insert("enable-features".into(), "NetworkServiceSandbox".into());
    if let Ok(port) = std::env::var("HYDRA_CEF_STARTUP_TEST_PORT") {
        expected.values.get_mut().insert("host-resolver-rules".into(), format!("MAP *:{port} ^NOTFOUND"));
    }
    if std::env::var("HYDRA_CEF_LAB_TEST_MEDIA_DEVICES").as_deref() == Ok("1") {
        expected.switches.push("use-fake-device-for-media-stream".into());
    }
    if let Some(helper) = std::env::var_os("HYDRA_CEF_STARTUP_TEST_HELPER") {
        expected.values.get_mut().insert("load-extension".into(), PathBuf::from(helper).to_string_lossy().into_owned());
    }
    let app = WorkerApp { retry_network_sandbox: false };
    let mut main_process = CommandLine::default();
    app.configure(None, Some(&mut main_process));
    assert_eq!(main_process, expected, "unexpected browser startup switches");
    let mut empty_type = CommandLine::default();
    app.configure(Some(&CefString::from("")), Some(&mut empty_type));
    assert_eq!(empty_type, expected);
    let mut renderer = CommandLine::default();
    app.configure(Some(&CefString::from("renderer")), Some(&mut renderer));
    assert_eq!(renderer, CommandLine::default());
    app.configure(None, None);
    let mut repair = CommandLine::default();
    repair.values.get_mut().insert("enable-features".into(), "ExistingFeature".into());
    repair.values.get_mut().insert("disable-features".into(), "ExistingDisabledFeature".into());
    WorkerApp { retry_network_sandbox: true }.configure(None, Some(&mut repair));
    expected.values.get_mut().insert("enable-features".into(), "ExistingFeature,NetworkServiceSandbox".into());
    expected.values.get_mut().insert("disable-features".into(), "ExistingDisabledFeature,PersistFailedLaunchState".into());
    assert_eq!(repair, expected);
}
'''
flags = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0
records = []
for variant, callback in (
    ('candidate', body),
    ('removed-switch-negative-control', body.replace(switch, '')),
    ('wrong-port-negative-control', body.replace('MAP *:{port} ^NOTFOUND', 'MAP *:1 ^NOTFOUND')),
):
    rust = args.output / (variant + '.rs')
    executable = args.output / (variant + ('.exe' if os.name == 'nt' else ''))
    rust.write_text(harness.replace('$FEATURE$', feature).replace('$BODY$', callback), encoding='utf-8')
    build = subprocess.run(['rustc', '--edition', '2024', str(rust), '-o', str(executable)],
                           capture_output=True, text=True, creationflags=flags)
    (args.output / (variant + '.build.log')).write_text(build.stdout + build.stderr, encoding='utf-8')
    assert build.returncode == 0, build.stderr
    for fixture, helper, port in (
        ('plain', False, None),
        ('owned-helper-and-fake-media', True, None),
        ('protected-host', False, '43219'),
        ('protected-host-with-helper-and-fake-media', True, '54321'),
    ):
        environment = dict(os.environ)
        for key in ('HYDRA_CEF_LAB_TEST_MEDIA_DEVICES', 'HYDRA_CEF_STARTUP_TEST_HELPER', 'HYDRA_CEF_STARTUP_TEST_PORT'):
            environment.pop(key, None)
        if port is not None:
            environment['HYDRA_CEF_STARTUP_TEST_PORT'] = port
        if helper:
            environment.update(HYDRA_CEF_LAB_TEST_MEDIA_DEVICES='1', HYDRA_CEF_STARTUP_TEST_HELPER='D:/owned Hydra helper')
        run = subprocess.run([str(executable)], env=environment, capture_output=True, text=True, creationflags=flags)
        (args.output / (variant + '.' + fixture + '.log')).write_text(run.stdout + run.stderr, encoding='utf-8')
        expected_success = variant == 'candidate' or (variant == 'wrong-port-negative-control' and port is None)
        assert (run.returncode == 0) == expected_success, (variant, fixture, run.stderr)
        if not expected_success:
            assert 'unexpected browser startup switches' in run.stderr, (variant, fixture, run.stderr)
        records.append({'variant': variant, 'fixture': fixture, 'exitCode': run.returncode})
result = {'status': 'passed', 'scope': 'Exact Rust callback configuration only; no CEF/Cargo/desktop or mandatory-policy runtime proof.',
          'source': str(source), 'callbackSha256': hashlib.sha256(body.encode()).hexdigest(), 'cases': records}
(args.output / 'result.json').write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
print(json.dumps(result, indent=2))
