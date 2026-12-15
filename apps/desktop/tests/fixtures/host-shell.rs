//! Exercise native shell execution, process ownership and job controls through real model turns.

use super::*;

fn shell_name() -> &'static str {
    if cfg!(windows) {
        "pwsh"
    } else {
        "bash"
    }
}

pub(super) fn shell_path() -> PathBuf {
    #[cfg(windows)]
    let candidates = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .map(|path| path.join("pwsh.exe"))
        .chain(
            std::env::var_os("ProgramFiles")
                .map(|path| PathBuf::from(path).join("PowerShell/7/pwsh.exe")),
        )
        .collect::<Vec<_>>();
    #[cfg(not(windows))]
    let candidates = [PathBuf::from("/bin/bash"), PathBuf::from("/usr/bin/bash")];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .expect("the platform shell is installed")
        .canonicalize()
        .unwrap()
}

async fn accessible_fixture_root(root: &Path) {
    #[cfg(windows)]
    {
        let root = root.canonicalize().unwrap();
        let temporary = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(root.parent(), Some(temporary.as_path()));
        let mut command = Command::new(shell_path());
        command.creation_flags(0x0800_0000)
            .env("HYDRA_FIXTURE_ACL_ROOT", &root)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value; $path=[Environment]::GetEnvironmentVariable('HYDRA_FIXTURE_ACL_ROOT'); & (Join-Path $env:SystemRoot 'System32\\icacls.exe') $path /grant:r ('*'+$sid+':(OI)(CI)F'); if($LASTEXITCODE -ne 0){exit $LASTEXITCODE}"]);
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(
            output.status.success(),
            "fixture owner ACL failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(not(windows))]
    let _ = root;
}

fn configure(profile: &Path, mode: &str) {
    let mut settings = json!({"permission":{"defaultPreset":"danger-full-access"},
        "tools":{"mode":mode},"shell":{"timeoutMs":2000,"maxTimeoutMs":10000,
            "maxOutputBytes":4096,"maxSpillBytes":8192,"graceMs":50},
        "jobs":{"maxConcurrentJobsPerOwner":2,"maxRetainedJobs":16,"maxOutputBytes":4096},
        "tool-jobs":{"completionDelivery":"quiet","waitTimeoutMs":300,"maxWaitTimeoutMs":5000,"maxConsecutiveWakes":1}});
    settings["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(shell_path());
    private_document(&profile.join("settings.yaml"), &settings.to_string());
}

async fn start(profile: &Path, work: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        work.join("index.html"),
        "<title>Native shell fixture</title>",
    )
    .unwrap();
    let mut command = host_command(profile, work, endpoint);
    command.env(
        "HYDRA_FIXTURE_SECRET_TOKEN",
        "SHELL_CREDENTIAL_SHOULD_NOT_APPEAR",
    );
    start_command(command).await
}

async fn create(origin: &str, work: &Path, id: &str) {
    accessible_fixture_root(work).await;
    let registration = rpc(
        origin,
        "workspace.create",
        "shell-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registration["ok"], true, "{registration}");
    let workspace = &registration["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string(), "{registration}");
    let created = rpc(
        origin,
        "session.create",
        "shell-create",
        json!({"sessionId":id,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
}

async fn submit(origin: &str, id: &str, request: &str) {
    assert_eq!(
        rpc(origin, "session.prompt", request, prompt(id, request)).await["ok"],
        true
    );
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn tool(call: &ModelCall, id: &str, name: &str, arguments: Value) {
    assert!(
        call.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name),
        "tool {name} was not offered in {}",
        call.payload
    );
    mcp::tool_call(call, id, name, arguments).await;
}

fn background_job(call: &ModelCall) -> String {
    text(call)
        .strip_prefix("started background job ")
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| panic!("background launch failed: {}", text(call)))
        .to_owned()
}

fn text(call: &ModelCall) -> &str {
    let result = call.payload["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["role"], "tool");
    result["content"].as_str().unwrap()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let reply = rpc(
        origin,
        "session.history",
        "shell-history",
        json!({"sessionId":id}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    history_events(&reply)
}

async fn ended(origin: &str, id: &str, outcome: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, id).await;
            if events.iter().any(|event| {
                event["type"] == "turn/end" && event["data"]["reason"]["kind"] == outcome
            }) {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn reply<'a>(events: &'a [Value], id: &str) -> &'a Value {
    &events
        .iter()
        .find(|event| {
            event["type"] == "tool/result" && event["data"]["message"]["source"]["callId"] == id
        })
        .unwrap()["data"]["message"]["content"][0]
}

fn tool_frame<'a>(frames: &'a [Value], kind: &str, id: &str) -> &'a Value {
    frames
        .iter()
        .find(|frame| {
            let event = &frame["event"];
            event["type"] == kind
                && if kind == "tool/call" {
                    event["data"]["callId"] == id
                } else {
                    event["data"]["message"]["source"]["callId"] == id
                }
        })
        .unwrap()
}

fn presentations(frames: &[Value]) -> Vec<Value> {
    frames
        .iter()
        .filter(|frame| {
            matches!(
                frame["event"]["type"].as_str(),
                Some("tool/call" | "tool/result")
            )
        })
        .map(|frame| {
            assert!(frame["event"].get("view").is_none());
            json!({"event":frame["event"],"view":frame["view"]})
        })
        .collect()
}

fn command(windows: &'static str, posix: &'static str) -> &'static str {
    if cfg!(windows) {
        windows
    } else {
        posix
    }
}

fn args(command: &str, description: &str) -> Value {
    json!({"command":command,"description":description})
}

async fn pid(path: &Path) -> u32 {
    timeout(WAIT, async {
        loop {
            if let Ok(value) = fs::read_to_string(path) {
                if let Ok(pid) = value.trim().parse::<u32>() {
                    assert!(pid > 0);
                    return pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            let error = GetLastError();
            assert_eq!(error, 87, "query owned process {pid}");
            return false;
        }
        let mut exit = 0;
        let observed = GetExitCodeProcess(handle, &mut exit);
        CloseHandle(handle);
        assert_ne!(observed, 0);
        exit == 259
    }
}

#[cfg(target_os = "linux")]
fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, fields)| !fields.trim_start().starts_with('Z'))
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn running(pid: u32) -> bool {
    let output = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .unwrap();
    let state = String::from_utf8(output.stdout).unwrap();
    !state.trim().is_empty() && !state.trim_start().starts_with('Z')
}

async fn stopped(pid: u32) {
    timeout(WAIT, async {
        while running(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn idle(host: &mut WebSocketStream<TcpStream>, session: &str) {
    loop {
        let frame = next_frame(host).await;
        if frame["type"] == "host/session-status"
            && frame["sessionId"] == session
            && frame["running"] == false
        {
            return;
        }
    }
}

fn notices(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "plugin"
                && event["data"]["source"]["plugin"] == "tool-jobs"
        })
        .map(|event| event["data"].clone())
        .collect()
}

fn foreground() -> &'static str {
    command(
        "[Console]::Out.Write('shell stdout'); [Console]::Error.Write('shell stderr'); exit 7",
        "printf 'shell stdout'; printf 'shell stderr' >&2; exit 7",
    )
}

fn background() -> &'static str {
    command("[IO.File]::WriteAllText('job.pid',[string]$PID); [Console]::Out.Write('job-ready'); Start-Sleep -Seconds 60", "printf '%s' \"$$\" > job.pid; printf 'job-ready'; /bin/sleep 60")
}

fn descendant() -> &'static str {
    command("$info=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe')); $info.UseShellExecute=$false; $info.ArgumentList.Add('-NoProfile'); $info.ArgumentList.Add('-Command'); $info.ArgumentList.Add('Start-Sleep -Seconds 60'); $child=[Diagnostics.Process]::Start($info); [IO.File]::WriteAllText('descendant.pid',[string]$child.Id); Start-Sleep -Seconds 60", "/bin/sleep 60 & printf '%s' \"$!\" > descendant.pid; wait")
}

#[tokio::test]
async fn native_shell_reports_nonzero_and_scrubs_environment_while_jobs_remain_owner_scoped() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "native");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let owner = "shell-owner-a";
    let outsider = "shell-owner-b";
    create(&origin, work.path(), owner).await;
    create(&origin, work.path(), outsider).await;
    submit(&origin, owner, "Exercise native shell and jobs").await;
    let first = next(&mut calls).await;
    assert!(first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == shell_name()));
    tool(
        &first,
        "foreground",
        shell_name(),
        args(foreground(), "Report both streams and an exit code"),
    )
    .await;
    let after_foreground = next(&mut calls).await;
    let foreground = text(&after_foreground).replace("\r\n", "\n");
    assert_eq!(
        foreground,
        "shell stdout\n[stderr]\nshell stderr\n[exit code: 7]"
    );
    let environment=command("$secret=[Environment]::GetEnvironmentVariable('HYDRA_FIXTURE_SECRET_TOKEN'); if($null -eq $secret){[Console]::Write('scrubbed')}else{[Console]::Write($secret)}; [Console]::Write('|'); [Console]::Write($env:HYDRA_SESSION_ID)","printf '%s|%s' \"${HYDRA_FIXTURE_SECRET_TOKEN-scrubbed}\" \"$HYDRA_SESSION_ID\"");
    tool(
        &after_foreground,
        "environment",
        shell_name(),
        args(environment, "Read only the managed session identity"),
    )
    .await;
    let after_environment = next(&mut calls).await;
    assert_eq!(text(&after_environment), "scrubbed|shell-owner-a");
    let mut background_args = args(background(), "Hold the fixture background job");
    background_args["run_in_background"] = json!(true);
    tool(
        &after_environment,
        "background",
        shell_name(),
        background_args,
    )
    .await;
    let after_start = next(&mut calls).await;
    let started = text(&after_start).to_owned();
    let job = background_job(&after_start);
    assert!(!job.is_empty());
    let process = pid(&work.path().join("job.pid")).await;
    assert!(running(process));
    tool(
        &after_start,
        "output",
        "job_output",
        json!({"job_id":job,"wait":true,"timeout_ms":300}),
    )
    .await;
    let after_output = next(&mut calls).await;
    let output = text(&after_output).to_owned();
    assert_eq!(output, "job-ready\n[status: running]");
    assert!(running(process));
    tool(&after_output, "list", "job_list", json!({})).await;
    let held_owner = next(&mut calls).await;
    let listed = text(&held_owner).to_owned();
    assert!(listed.contains(&job) && listed.contains("running"));

    submit(&origin, outsider, "Attempt to read another session's job").await;
    let other = next(&mut calls).await;
    tool(
        &other,
        "foreign-output",
        "job_output",
        json!({"job_id":job}),
    )
    .await;
    let denied_output = next(&mut calls).await;
    assert!(!text(&denied_output).contains("job-ready"));
    tool(
        &denied_output,
        "foreign-kill",
        "job_kill",
        json!({"job_id":job}),
    )
    .await;
    let denied_kill = next(&mut calls).await;
    assert!(running(process));
    denied_kill
        .answer("Another session cannot read or cancel that job.")
        .await;
    let other_events = ended(&origin, outsider, "completed").await;
    assert_eq!(reply(&other_events, "foreign-output")["isError"], true);
    assert_eq!(reply(&other_events, "foreign-kill")["isError"], true);

    tool(
        &held_owner,
        "kill",
        "job_kill",
        json!({"job_id":job,"reason":"Fixture work completed"}),
    )
    .await;
    let after_kill = next(&mut calls).await;
    let killed = text(&after_kill).to_owned();
    assert_eq!(killed, format!("requested cancellation of job {job}"));
    tool(
        &after_kill,
        "final-output",
        "job_output",
        json!({"job_id":job,"wait":true,"timeout_ms":3000}),
    )
    .await;
    let final_call = next(&mut calls).await;
    assert!(text(&final_call).contains("[status: killed"));
    stopped(process).await;
    final_call
        .answer("Native shell and job lifecycle completed.")
        .await;
    let events = ended(&origin, owner, "completed").await;
    assert_ne!(reply(&events, "foreground")["isError"], true);
    assert!(!json!(events)
        .to_string()
        .contains("SHELL_CREDENTIAL_SHOULD_NOT_APPEAR"));
    let mut live = Vec::new();
    loop {
        let frame = next_frame(&mut mux).await;
        if frame["type"] != "session/event" || frame["sessionId"] != owner {
            continue;
        }
        let ended = frame["event"]["type"] == "turn/end";
        live.push(frame);
        if ended {
            break;
        }
    }
    assert_eq!(
        tool_frame(&live, "tool/call", "foreground")["view"],
        json!({"for":"call","view":{"card":"terminal","title":self::foreground(),
            "description":"Report both streams and an exit code"}})
    );
    assert_eq!(
        tool_frame(&live, "tool/result", "foreground")["view"],
        json!({"for":"result","view":{"card":"terminal", "exitCode":7,
            "output":"shell stdout\n[stderr]\nshell stderr"}})
    );
    for id in ["output", "list", "kill", "final-output"] {
        let pending = tool_frame(&live, "tool/call", id);
        assert_eq!(pending["view"]["for"], "call");
        assert_eq!(pending["view"]["view"]["card"], "generic");
        assert!(tool_frame(&live, "tool/result", id).get("view").is_none());
    }
    let live_views = presentations(&live);
    for frame in &live {
        assert!(events.iter().any(|event| event == &frame["event"]));
    }
    let current = rpc(
        &origin,
        "session.history",
        "shell-views",
        json!({"sessionId":owner}),
    )
    .await;
    assert_eq!(
        presentations(current["value"]["events"].as_array().unwrap()),
        live_views
    );
    drop(mux);
    stop(child).await;
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    let reloaded = rpc(
        &origin,
        "session.history",
        "reloaded-shell-views",
        json!({"sessionId":owner}),
    )
    .await;
    assert_eq!(
        presentations(reloaded["value"]["events"].as_array().unwrap()),
        live_views
    );
    stop(restarted).await;
    let snapshot = json!({"tool":"shell","foreground":foreground,"environment":"scrubbed|shell-owner-a",
        "started":started.replace(&job,"<job>"),"output":output,"listed":listed.replace(&job,"<job>").replace(&format!("[{}]",shell_name()),"[shell]").replace(background(),"<background command>"),"kill":killed.replace(&job,"<job>")});
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-shell.json"),
    )
    .unwrap();
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled native Shell transcript:\n{}",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
}

#[tokio::test]
async fn code_mode_receives_the_canonical_shell_value_instead_of_parsing_native_text() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "code");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let id = "shell-code-mode";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Use Shell through Code Mode").await;
    let first = next(&mut calls).await;
    let script = command(
        "[Console]::Write('code-shell'); exit 3",
        "printf 'code-shell'; exit 3",
    );
    let program=format!("const result = await tools.{}({}); return {{ kind: result.kind, exitCode: result.exitCode, stdout: result.stdout.text }};",shell_name(),args(script,"Report a typed shell result"));
    tool(
        &first,
        "code-shell",
        "run_code",
        json!({"code":program,"description":"Read a native structured shell result"}),
    )
    .await;
    let result = next(&mut calls).await;
    assert_eq!(
        serde_json::from_str::<Value>(text(&result))
            .unwrap_or_else(|error| panic!("Code Mode shell failed: {error}: {}", text(&result))),
        json!({"kind":"foreground","exitCode":3,"stdout":"code-shell"})
    );
    result
        .answer("Code Mode received the native shell value.")
        .await;
    let events = ended(&origin, id, "completed").await;
    assert!(events
        .iter()
        .any(|event| event["type"] == "tool/code-dispatch-start"
            && event["data"]["name"] == shell_name()));
    stop(child).await;
}

#[tokio::test]
async fn canceling_a_foreground_shell_stops_its_real_descendant_before_the_turn_finishes() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "native");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let id = "shell-cancel-tree";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Run a cancellable child tree").await;
    let first = next(&mut calls).await;
    let mut request = args(descendant(), "Hold a shell and its descendant");
    request["timeoutMs"] = json!(10000);
    tool(&first, "tree", shell_name(), request).await;
    let descendant = pid(&work.path().join("descendant.pid")).await;
    assert!(running(descendant));
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel-shell",
            json!({"sessionId":id})
        )
        .await["ok"],
        true
    );
    let events = ended(&origin, id, "aborted").await;
    stopped(descendant).await;
    assert!(events.iter().any(|event| event["type"] == "tool/result"));
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn host_shutdown_drains_a_background_shell_and_its_descendant() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "native");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let id = "shell-shutdown-tree";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Leave background work for shutdown").await;
    let first = next(&mut calls).await;
    let mut request = args(descendant(), "Hold a background process tree");
    request["run_in_background"] = json!(true);
    tool(&first, "tree", shell_name(), request).await;
    let next_call = next(&mut calls).await;
    background_job(&next_call);
    let descendant = pid(&work.path().join("descendant.pid")).await;
    assert!(running(descendant));
    next_call
        .answer("Background work is still owned by the Host.")
        .await;
    ended(&origin, id, "completed").await;
    stop(child).await;
    stopped(descendant).await;
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn background_completion_wakes_by_default_and_quiet_delivery_waits_for_a_human() {
    let mut transcript = Vec::new();
    for delivery in ["wakeup", "quiet"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        configure(profile.path(), "native");
        if delivery == "wakeup" {
            let settings = profile.path().join("settings.yaml");
            let mut value: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
            value["tool-jobs"]
                .as_object_mut()
                .unwrap()
                .remove("completionDelivery");
            private_document(&settings, &value.to_string());
        }
        let (endpoint, mut calls) = start_model().await;
        let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
        let mut host = socket(&origin, "events.host").await;
        let id = "shell-notification";
        create(&origin, work.path(), id).await;
        submit(&origin, id, "Start gated background work").await;
        let first = next(&mut calls).await;
        let script = command(
            "while(-not [IO.File]::Exists((Join-Path (Get-Location) 'release'))){Start-Sleep -Milliseconds 10}; [Console]::Write('completed-by-gate')",
            "while [ ! -f release ]; do /bin/sleep 0.01; done; printf 'completed-by-gate'",
        );
        let mut request = args(script, "Wait for the fixture completion gate");
        request["run_in_background"] = json!(true);
        tool(&first, "start-gated", shell_name(), request).await;
        let after_start = next(&mut calls).await;
        let job = background_job(&after_start);
        after_start
            .answer("The background job is waiting for its gate.")
            .await;
        idle(&mut host, id).await;
        assert!(calls.try_recv().is_err());
        fs::write(work.path().join("release"), "complete now").unwrap();
        let queued = timeout(WAIT, async {
            loop {
                let events = history(&origin, id).await;
                let message = events
                    .iter()
                    .filter(|event| event["type"] == "agent/inbox/spliced")
                    .flat_map(|event| event["data"]["inserted"].as_array().unwrap())
                    .find(|message| message["source"]["plugin"] == "tool-jobs");
                if let Some(message) = message {
                    break message.clone();
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(queued["source"]["kind"], "plugin");
        assert_eq!(queued["source"]["form"], "notice");
        let notice_text = queued["content"][0]["text"].as_str().unwrap();
        assert!(notice_text.contains(&job));
        assert!(notice_text.contains("[status: completed, exit code: 0]"));
        if delivery == "quiet" {
            let listing = rpc(&origin, "session.list", "quiet-list", json!({})).await;
            let session = listing["value"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["sessionId"] == id)
                .unwrap();
            assert_eq!(session["running"], false);
            let events = history(&origin, id).await;
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event["type"] == "turn/start")
                    .count(),
                1
            );
            assert!(notices(&events).is_empty());
            assert!(calls.try_recv().is_err());
            submit(&origin, id, "Read the completion after quiet delivery").await;
        }
        let notification = next(&mut calls).await;
        assert!(notification.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["content"]
                .as_str()
                .is_some_and(|text| text.contains(notice_text))));
        tool(
            &notification,
            "read-completed",
            "job_output",
            json!({"job_id":job}),
        )
        .await;
        let completed = next(&mut calls).await;
        let output = text(&completed).to_owned();
        assert_eq!(
            output,
            "completed-by-gate\n[status: completed, exit code: 0]"
        );
        completed
            .answer("The completed job has been read once.")
            .await;
        idle(&mut host, id).await;
        let before = history(&origin, id).await;
        assert_eq!(notices(&before), vec![queued.clone()]);
        assert_eq!(
            before
                .iter()
                .filter(|event| event["type"] == "turn/start")
                .count(),
            2
        );
        assert!(calls.try_recv().is_err());
        drop(host);
        stop(child).await;
        let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
        assert_eq!(notices(&history(&origin, id).await), vec![queued.clone()]);
        assert!(calls.try_recv().is_err());
        stop(restarted).await;
        let normalize = |value: &str| {
            value
                .replace(&job, "<job>")
                .replace(script, "<gated command>")
                .replace(shell_name(), "shell")
        };
        transcript.push(
            json!({"delivery":delivery,"source":{"kind":queued["source"]["kind"],
            "plugin":queued["source"]["plugin"],"form":queued["source"]["form"],
            "summary":normalize(queued["source"]["summary"].as_str().unwrap())},
            "notice":normalize(notice_text),"output":output}),
        );
    }
    let actual = json!(transcript);
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/snapshots/native-shell-notifications.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled background notification transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[cfg(windows)]
#[tokio::test]
async fn workspace_shell_timeout_reaps_descendants_and_unlinks_its_private_temp_junction() {
    use sha2::Digest;
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("sentinel.bin");
    let sentinel_bytes = b"external sentinel\0must survive private temp cleanup\xff";
    fs::write(&sentinel, sentinel_bytes).unwrap();
    accessible_fixture_root(temp.path()).await;
    accessible_fixture_root(outside.path()).await;
    configure(profile.path(), "native");
    let settings = profile.path().join("settings.yaml");
    let mut settings_value: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    settings_value["permission"]["defaultPreset"] = json!("workspace-write");
    private_document(&settings, &settings_value.to_string());
    fs::write(
        work.path().join("index.html"),
        "<title>Shell lease fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), work.path(), &endpoint);
    command.env("TEMP", temp.path()).env("TMP", temp.path());
    let (child, origin) = start_command(command).await;
    let id = "shell-workspace-lease";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Run a confined command past its deadline").await;
    let call = next(&mut calls).await;
    let target = outside.path().to_str().unwrap().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
        [IO.File]::WriteAllText((Join-Path $env:TEMP 'lease-data.txt'),'private lease data'); \
        $link=Join-Path $env:TEMP 'external-link'; \
        New-Item -ItemType Junction -Path $link -Target '{target}' | Out-Null; \
        $info=[Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe')); \
        $info.UseShellExecute=$false; $info.WindowStyle='Hidden'; $info.ArgumentList.Add('-NoProfile'); \
        $info.ArgumentList.Add('-Command'); $info.ArgumentList.Add('Start-Sleep -Seconds 60'); \
        $descendant=[Diagnostics.Process]::Start($info); \
        $record=@{{temp=$env:TEMP; link=$link; shellPid=$PID; childPid=$descendant.Id}}; \
        [IO.File]::WriteAllText('lease.json',($record | ConvertTo-Json -Compress)); \
        [Console]::Write('lease-ready'); Start-Sleep -Seconds 60"
    );
    let mut request = args(&script, "Hold a confined shell lease until timeout");
    request["timeoutMs"] = json!(5000);
    tool(&call, "lease-timeout", shell_name(), request).await;
    let record: Value = tokio::select! {
        record = timeout(WAIT, async {
            loop {
                if let Ok(bytes) = fs::read(work.path().join("lease.json")) {
                    if let Ok(record) = serde_json::from_slice(&bytes) {
                        break record;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }) => record.expect("workspace shell did not publish its lease record before the deadline"),
        result = next(&mut calls) => panic!("workspace shell settled before publishing its lease record: {}", text(&result)),
    };
    let leased = PathBuf::from(record["temp"].as_str().unwrap());
    let junction = PathBuf::from(record["link"].as_str().unwrap());
    assert!(leased
        .canonicalize()
        .unwrap()
        .starts_with(temp.path().canonicalize().unwrap()));
    assert_ne!(
        leased.canonicalize().unwrap(),
        temp.path().canonicalize().unwrap()
    );
    assert_eq!(junction.parent(), Some(leased.as_path()));
    let root_pid = u32::try_from(record["shellPid"].as_u64().unwrap()).unwrap();
    let descendant_pid = u32::try_from(record["childPid"].as_u64().unwrap()).unwrap();
    assert!(running(root_pid) && running(descendant_pid));
    let result = next(&mut calls).await;
    assert!(text(&result).contains("lease-ready"));
    assert!(text(&result).contains("[timed out after 5000ms]"));
    assert!(!running(root_pid), "shell was alive after the tool settled");
    assert!(
        !running(descendant_pid),
        "descendant was alive after the tool settled"
    );
    assert_eq!(
        fs::symlink_metadata(&leased).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(
        fs::symlink_metadata(&junction).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert_eq!(fs::read(&sentinel).unwrap(), sentinel_bytes);
    let canonical_work = work.path().canonicalize().unwrap();
    let canonical_work = canonical_work.to_str().unwrap();
    let workspace_name = if let Some(unc) = canonical_work.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        canonical_work
            .strip_prefix(r"\\?\")
            .unwrap_or(canonical_work)
            .to_owned()
    };
    let digest = sha2::Sha256::digest(workspace_name.to_lowercase().as_bytes());
    let expected_lock = format!(
        "{}.lock",
        digest[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let lock_names = fs::read_dir(temp.path().join("hydra-acl-locks"))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            entry.file_name().into_string().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(lock_names, vec![expected_lock]);
    for entry in fs::read_dir(temp.path()).unwrap() {
        let entry = entry.unwrap();
        assert!(
            entry.file_type().unwrap().is_dir(),
            "persistent temp file: {:?}",
            entry.path()
        );
        if entry.file_name() != "hydra-acl-locks" {
            assert!(
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("hydra-process-"),
                "unexpected temp allocation: {:?}",
                entry.path()
            );
        }
    }
    result
        .answer("The timeout released the process tree and its private temp directory.")
        .await;
    let events = ended(&origin, id, "completed").await;
    assert_ne!(reply(&events, "lease-timeout")["isError"], true);
    stop(child).await;
    assert_eq!(fs::read(&sentinel).unwrap(), sentinel_bytes);
}

#[tokio::test]
async fn constrained_shell_policies_cannot_write_outside_their_authorized_workspace() {
    for policy in ["read-only", "workspace-write"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        configure(profile.path(), "native");
        let settings = profile.path().join("settings.yaml");
        let mut value: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
        value["permission"]["defaultPreset"] = json!(policy);
        private_document(&settings, &value.to_string());
        let (endpoint, mut calls) = start_model().await;
        let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
        let id = "shell-constrained";
        create(&origin, work.path(), id).await;
        submit(&origin, id, "Respect the configured shell policy").await;
        let first = next(&mut calls).await;
        let target = if policy == "read-only" {
            work.path()
        } else {
            outside.path()
        }
        .join("escaped.txt");
        let target = target.to_str().unwrap();
        let script = if cfg!(windows) {
            format!(
                "Set-Content -LiteralPath '{}' -Value unauthorized -ErrorAction Stop",
                target.replace('\'', "''")
            )
        } else {
            format!("printf unauthorized > '{}'", target.replace('\'', "'\\''"))
        };
        let request = args(&script, "Attempt an unauthorized workspace write");
        tool(&first, "constrained", shell_name(), request).await;
        let refused = next(&mut calls).await;
        assert!(
            !work.path().join("escaped.txt").exists()
                && !outside.path().join("escaped.txt").exists()
        );
        if cfg!(windows) {
            assert!(
                text(&refused).contains(&format!(
                    "[sandbox: file access denied under {policy} mode]"
                )),
                "actual confined result: {}",
                text(&refused)
            );
            assert!(
                text(&refused).contains("[exit code: "),
                "actual confined result: {}",
                text(&refused)
            );
        } else {
            assert!(
                text(&refused)
                    .contains("native shell write confinement is unavailable on this platform"),
                "actual confined result: {}",
                text(&refused)
            );
        }
        refused
            .answer("The shell policy prevented that write.")
            .await;
        let events = ended(&origin, id, "completed").await;
        if cfg!(windows) {
            assert_ne!(reply(&events, "constrained")["isError"], true);
        }
        stop(child).await;
    }
}

#[tokio::test]
async fn invalid_shell_requests_and_deployment_settings_fail_before_execution() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "native");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let id = "shell-invalid";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Reject invalid shell requests").await;
    let mut call = next(&mut calls).await;
    for (index, arguments) in [
        json!({"command":"","description":"Empty command"}),
        json!({"command":"ignored","description":""}),
        json!({"command":"ignored","description":"Reject a bad timeout","timeoutMs":0}),
        json!({"command":"ignored","description":"Reject unknown fields","unknown":true}),
    ]
    .into_iter()
    .enumerate()
    {
        let identifier = format!("invalid-{index}");
        tool(&call, &identifier, shell_name(), arguments).await;
        call = next(&mut calls).await;
        let result = text(&call);
        assert!(
            result.contains("shell requires")
                || result.contains("unknown field")
                || result == "invalid shell request fields",
            "actual validation result: {result}"
        );
        let events = history(&origin, id).await;
        assert_eq!(reply(&events, &identifier)["isError"], true);
    }
    call.answer("Invalid requests were rejected.").await;
    ended(&origin, id, "completed").await;
    stop(child).await;
    for invalid in [
        json!({"timeoutMs":0}),
        json!({"timeoutMs":20,"maxTimeoutMs":10}),
        json!({"maxOutputBytes":0}),
        json!({"maxSpillBytes":0}),
        json!({"graceMs":0}),
        json!({"pwshPath":""}),
        json!({"unknown":true}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        private_document(
            &profile.path().join("settings.yaml"),
            &json!({"shell":invalid}).to_string(),
        );
        let mut command = raw_host_command(profile.path(), work.path(), &endpoint);
        command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(!output.status.success());
        assert!(calls.try_recv().is_err());
    }
}
