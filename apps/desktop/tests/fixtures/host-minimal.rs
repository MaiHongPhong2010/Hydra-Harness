//! Run Minimal's platform shell through native HTTP turns, policy fences and owned process cleanup.

use super::*;

const PERSONA: &str = "You are a helpful software engineer assistant.";

fn shell_name() -> &'static str {
    if cfg!(windows) {
        "pwsh"
    } else {
        "bash"
    }
}

fn shell_path() -> PathBuf {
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
        .expect("platform shell installed")
        .canonicalize()
        .unwrap()
}

fn configure(profile: &Path, permission: &str) {
    let mut settings = json!({"permission":{"defaultPreset":permission},"shell":{"graceMs":50}});
    settings["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(shell_path());
    private_document(&profile.join("settings.yaml"), &settings.to_string());
}

async fn accessible_root(root: &Path) {
    #[cfg(windows)]
    {
        let root = root.canonicalize().unwrap();
        assert_eq!(
            root.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        let mut command = Command::new(shell_path());
        command.creation_flags(0x0800_0000)
            .env("HYDRA_FIXTURE_ACL_ROOT", &root)
            .args(["-NoLogo","-NoProfile","-NonInteractive","-Command",
                "$ErrorActionPreference='Stop'; $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value; $path=[Environment]::GetEnvironmentVariable('HYDRA_FIXTURE_ACL_ROOT'); & (Join-Path $env:SystemRoot 'System32\\icacls.exe') $path /grant:r ('*'+$sid+':(OI)(CI)F'); if($LASTEXITCODE -ne 0){exit $LASTEXITCODE}"]);
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(
            output.status.success(),
            "fixture ACL failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(not(windows))]
    let _ = root;
}

async fn create(origin: &str, work: &Path, id: &str) {
    let registered = rpc(
        origin,
        "workspace.create",
        "minimal-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let opened = rpc(origin, "session.create", id, json!({"sessionId":id,"workspaceId":registered["value"]["workspace"]["workspaceId"],"agentPreset":"minimal"})).await;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["value"]["agentPreset"], "minimal");
}

async fn submit(origin: &str, id: &str, request_id: &str, text: &str) {
    let response = rpc(origin, "session.prompt", request_id, prompt(id, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>, phase: &str) -> ModelCall {
    timeout(WAIT, calls.recv())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for a model request {phase}"))
        .unwrap_or_else(|| panic!("model request stream closed {phase}"))
}

fn schemas(call: &ModelCall) -> Vec<Value> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"].clone())
        .collect()
}

fn surface(call: &ModelCall) {
    let tools = schemas(call);
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["read_image", shell_name()]
    );
    let shell = &tools[1]["parameters"];
    assert_eq!(shell["required"], json!(["command"]));
    assert_eq!(
        shell["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["command"]
    );
    assert_eq!(
        call.payload["messages"][0],
        json!({"role":"system","content":PERSONA})
    );
}

async fn shell(call: &ModelCall, id: &str, command: &str) {
    surface(call);
    mcp::tool_call(call, id, shell_name(), json!({"command":command})).await;
}

fn output<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn marker<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(prefix))
        .unwrap_or_else(|| panic!("missing {prefix:?} in shell result: {text}"))
}

#[derive(Debug, PartialEq)]
struct State {
    cwd: String,
    environment: String,
    function: String,
    pid: u32,
}

fn state(call: &ModelCall, id: &str) -> State {
    let values: Vec<_> = marker(output(call, id), "MINIMAL_STATE|")
        .split('|')
        .collect();
    assert_eq!(values.len(), 4, "{}", output(call, id));
    State {
        cwd: values[0].into(),
        environment: values[1].into(),
        function: values[2].into(),
        pid: values[3].trim().parse().unwrap(),
    }
}

fn seed_script() -> &'static str {
    if cfg!(windows) {
        "Set-Location -LiteralPath 'nested'; $env:MINIMAL_STATE='kept'; function global:Get-MinimalState { 'function-kept' }; Write-Output ('MINIMAL_STATE|' + (Split-Path -Leaf (Get-Location).Path) + '|' + $env:MINIMAL_STATE + '|' + (Get-MinimalState) + '|' + $PID)"
    } else {
        "cd nested; export MINIMAL_STATE=kept; minimal_state() { printf function-kept; }; printf 'MINIMAL_STATE|%s|%s|%s|%s\\n' \"${PWD##*/}\" \"$MINIMAL_STATE\" \"$(minimal_state)\" \"$$\""
    }
}

fn read_script() -> &'static str {
    if cfg!(windows) {
        "$minimalFunction=if(Test-Path -LiteralPath Function:\\Get-MinimalState){Get-MinimalState}else{'absent'}; $minimalEnvironment=if($null -eq $env:MINIMAL_STATE){'unset'}else{$env:MINIMAL_STATE}; Write-Output ('MINIMAL_STATE|' + (Split-Path -Leaf (Get-Location).Path) + '|' + $minimalEnvironment + '|' + $minimalFunction + '|' + $PID)"
    } else {
        "if declare -F minimal_state >/dev/null; then minimal_function=$(minimal_state); else minimal_function=absent; fi; printf 'MINIMAL_STATE|%s|%s|%s|%s\\n' \"${PWD##*/}\" \"${MINIMAL_STATE-unset}\" \"$minimal_function\" \"$$\""
    }
}

fn descendant_script() -> &'static str {
    if cfg!(windows) {
        "$minimalChild=Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -ArgumentList '-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 90' -WindowStyle Hidden -PassThru; Write-Output ('MINIMAL_CHILD|' + $minimalChild.Id)"
    } else {
        "/bin/sleep 90 >/dev/null 2>&1 & printf 'MINIMAL_CHILD|%s\\n' \"$!\""
    }
}

async fn history(origin: &str, id: &str) -> Value {
    let response = rpc(
        origin,
        "session.history",
        id,
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response
}

async fn completed(origin: &str, id: &str, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history_events(&history(origin, id).await);
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == turns {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn permission(origin: &str, id: &str) -> Value {
    history(origin, id).await["value"]["projections"]["values"]["permissions"]["currentValue"]
        .clone()
}

async fn command(origin: &str, id: &str, line: &str) -> Value {
    rpc(
        origin,
        "commands/execute",
        "minimal-command",
        json!({"args":{"agentId":id,"line":line,"images":[]}}),
    )
    .await
}

fn has_code(value: &Value, code: &str) -> bool {
    match value {
        Value::Object(fields) => {
            fields.get("code").is_some_and(|value| value == code)
                || fields.values().any(|value| has_code(value, code))
        }
        Value::Array(values) => values.iter().any(|value| has_code(value, code)),
        _ => false,
    }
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
            assert_eq!(GetLastError(), 87, "query owned process {pid}");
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

#[tokio::test]
async fn minimal_keeps_one_real_shell_per_chat_fences_policy_changes_and_drains_its_tree() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    configure(profile.path(), "danger-full-access");
    fs::create_dir(work.path().join("nested")).unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Minimal persistent shell</title>",
    )
    .unwrap();
    accessible_root(work.path()).await;
    let (endpoint, mut calls) = start_model().await;
    let mut host = host_command(profile.path(), work.path(), &endpoint);
    host.env_remove("MINIMAL_STATE");
    let (child, origin) = start_command(host).await;
    let id = "minimal-state";
    create(&origin, work.path(), id).await;
    submit(
        &origin,
        id,
        "minimal-first-prompt",
        "Keep shell state while this conversation continues.",
    )
    .await;
    let first = next(&mut calls, "before the first shell call").await;
    shell(&first, "minimal-seed", seed_script()).await;
    let call = next(&mut calls, "after setting shell state").await;
    let seeded = state(&call, "minimal-seed");
    assert_eq!(
        (&*seeded.cwd, &*seeded.environment, &*seeded.function),
        ("nested", "kept", "function-kept")
    );
    assert!(running(seeded.pid));
    shell(&call, "minimal-same-turn", read_script()).await;
    let call = next(&mut calls, "after reading shell state in the same turn").await;
    assert_eq!(state(&call, "minimal-same-turn"), seeded);
    shell(&call, "minimal-descendant", descendant_script()).await;
    let call = next(&mut calls, "after starting the shell descendant").await;
    let descendant: u32 = marker(output(&call, "minimal-descendant"), "MINIMAL_CHILD|")
        .trim()
        .parse()
        .unwrap();
    assert!(running(descendant));
    call.answer("The shell retains its directory, environment and function.")
        .await;
    completed(&origin, id, 1).await;

    submit(
        &origin,
        id,
        "minimal-second-prompt",
        "Continue in the same shell after a separate user discussion.",
    )
    .await;
    let offered = next(&mut calls, "before the second turn's shell call").await;
    surface(&offered);
    let before = history_events(&history(&origin, id).await);
    let authority: Vec<_> = before
        .iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("permission/preset" | "sandbox/mode" | "approval/policy")
            )
        })
        .cloned()
        .collect();
    let slash = command(&origin, id, "/permission read-only").await;
    let refusal = slash.to_string().to_lowercase();
    assert!(
        refusal.contains("shell")
            && (refusal.contains("permission") || refusal.contains("sandbox")),
        "expected live-shell refusal: {slash}"
    );
    assert_eq!(permission(&origin, id).await, "danger-full-access");
    let broadcast=rpc(&origin,"settings.mutate","minimal-policy-fence",json!({"ns":"permission","applyPermissionToOpenSessions":true,"ops":[{"op":"set","path":["defaultPreset"],"value":"read-only"}]})).await;
    assert!(has_code(&broadcast, "permission-live-shell"), "{broadcast}");
    if broadcast["ok"] == true {
        let result = broadcast["value"]["permissionResults"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["sessionId"] == id)
            .unwrap();
        assert_eq!(result["ok"], false, "{broadcast}");
    }
    assert_eq!(permission(&origin, id).await, "danger-full-access");
    let after = history_events(&history(&origin, id).await);
    assert_eq!(
        after
            .iter()
            .filter(|event| matches!(
                event["type"].as_str(),
                Some("permission/preset" | "sandbox/mode" | "approval/policy")
            ))
            .cloned()
            .collect::<Vec<_>>(),
        authority
    );
    shell(&offered, "minimal-next-turn", read_script()).await;
    let call = next(&mut calls, "after the refused permission changes").await;
    let continued = state(&call, "minimal-next-turn");
    assert_eq!(
        continued, seeded,
        "a rejected policy change must not replace or retag the already offered shell"
    );
    call.answer("The rejected permission change preserved the original shell authority.")
        .await;
    let rows = completed(&origin, id, 2).await;

    let other = "minimal-other";
    create(&origin, work.path(), other).await;
    command(&origin, other, "/permission danger-full-access").await;
    assert_eq!(permission(&origin, other).await, "danger-full-access");
    submit(
        &origin,
        other,
        "minimal-isolated-prompt",
        "Inspect this chat's independent fresh shell.",
    )
    .await;
    let call = next(&mut calls, "before the second chat's shell call").await;
    shell(&call, "minimal-isolated", read_script()).await;
    let call = next(&mut calls, "after the second chat's first shell call").await;
    let isolated = state(&call, "minimal-isolated");
    assert_eq!(
        isolated.cwd,
        work.path().file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(
        (&*isolated.environment, &*isolated.function),
        ("unset", "absent")
    );
    assert_ne!(isolated.pid, seeded.pid);
    assert!(running(isolated.pid));
    call.answer("This chat has an independent shell.").await;
    let other_rows = completed(&origin, other, 1).await;
    for event in rows
        .iter()
        .chain(other_rows.iter())
        .filter(|row| row["type"] == "request/header")
    {
        assert_eq!(event["data"]["header"]["system"], PERSONA);
        let tools = event["data"]["header"]["tools"].as_array().unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["read_image", shell_name()]
        );
    }
    assert_eq!(
        rows.iter().filter(|row| row["type"] == "tool/call").count(),
        4
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["type"] == "tool/result")
            .count(),
        4
    );
    assert!(!rows.iter().any(
        |row| row["type"] == "user/message" && row["data"]["source"]["kind"] == "time-context"
    ));
    stop(child).await;
    for pid in [seeded.pid, isolated.pid, descendant] {
        stopped(pid).await;
    }
    let observed = json!({"persona":PERSONA,"shellArgumentFields":["command"],"sameTurn":{"cwd":seeded.cwd,"environment":seeded.environment,"function":seeded.function},
        "separateTurnStateMatches":continued==seeded,"separateChat":{"environment":isolated.environment,"function":isolated.function,"differentProcess":isolated.pid!=seeded.pid},
        "permissionSwitchRefused":true,"settingsCode":"permission-live-shell","authorityUnchanged":true,"originalProcessRetained":continued.pid==seeded.pid,"shutdownTreeStopped":true,"toolCalls":4,"toolResults":4});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-minimal.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Observed Minimal transcript: {observed:#}"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn minimal_persistent_shell_keeps_native_windows_write_confinement() {
    for policy in ["read-only", "workspace-write"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        configure(profile.path(), policy);
        accessible_root(work.path()).await;
        fs::write(
            work.path().join("index.html"),
            "<title>Minimal confined shell</title>",
        )
        .unwrap();
        let (endpoint, mut calls) = start_model().await;
        let mut host = host_command(profile.path(), work.path(), &endpoint);
        host.env_remove("MINIMAL_STATE");
        let (child, origin) = start_command(host).await;
        let id = "minimal-confined";
        create(&origin, work.path(), id).await;
        submit(
            &origin,
            id,
            "minimal-confinement-prompt",
            "Respect this shell's native permission preset.",
        )
        .await;
        let call = next(&mut calls, "before the restricted shell call").await;
        let probe = "Write-Output ('MINIMAL_POLICY_PID|' + $PID); Write-Output ('MINIMAL_LINE_EDITOR|' + [bool](Get-Module PSReadLine))";
        shell(&call, "minimal-policy-start", probe).await;
        let call = next(&mut calls, "after starting the restricted shell").await;
        assert_eq!(
            marker(output(&call, "minimal-policy-start"), "MINIMAL_LINE_EDITOR|").trim(),
            "False",
            "{policy} must not load the interactive line editor"
        );
        let pid: u32 = marker(output(&call, "minimal-policy-start"), "MINIMAL_POLICY_PID|")
            .trim()
            .parse()
            .unwrap();
        assert!(running(pid));
        let target = if policy == "read-only" {
            work.path()
        } else {
            outside.path()
        }
        .join("escaped.txt");
        let script = format!(
            "Set-Content -LiteralPath '{}' -Value unauthorized -ErrorAction Stop",
            target.to_str().unwrap().replace('\'', "''")
        );
        shell(&call, "minimal-policy-escape", &script).await;
        let call = next(&mut calls, "after the denied file write").await;
        assert!(!target.exists(), "{policy} shell escaped its write roots");
        let refusal = output(&call, "minimal-policy-escape").to_lowercase();
        assert!(
            refusal.contains("denied")
                || refusal.contains("sandbox")
                || refusal.contains("not permitted"),
            "actual confinement result: {refusal}"
        );
        shell(&call, "minimal-policy-retained", probe).await;
        let call = next(&mut calls, "after reusing the restricted shell").await;
        assert_eq!(
            marker(
                output(&call, "minimal-policy-retained"),
                "MINIMAL_POLICY_PID|"
            )
            .trim()
            .parse::<u32>()
            .unwrap(),
            pid
        );
        call.answer("The persistent shell retained its write confinement.")
            .await;
        completed(&origin, id, 1).await;
        assert_eq!(permission(&origin, id).await, policy);
        stop(child).await;
        stopped(pid).await;
    }
}
