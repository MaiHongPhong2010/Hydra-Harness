//! Local image handles use immutable attachment paths without granting another session access.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

const KEY: &str = "HYDRA_MAPPED_IMAGE_FIXTURE_KEY";
const SECRET: &str = "fixture-mapped-image-key";

fn png(second: bool) -> Vec<u8> {
    let pixels = if second {
        vec![0, 0, 255, 255, 255, 0]
    } else {
        vec![255, 0, 0, 0, 255, 0]
    };
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::from_raw(2, 1, pixels).unwrap())
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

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

async fn accessible_root(root: &Path) {
    #[cfg(windows)]
    {
        let root = root.canonicalize().unwrap();
        assert_eq!(
            root.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        let mut command = Command::new(shell_path());
        command.creation_flags(0x0800_0000).env("HYDRA_FIXTURE_ACL_ROOT",root).args(["-NoLogo","-NoProfile","-NonInteractive","-Command",
            "$ErrorActionPreference='Stop'; $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value; $path=[Environment]::GetEnvironmentVariable('HYDRA_FIXTURE_ACL_ROOT'); & (Join-Path $env:SystemRoot 'System32\\icacls.exe') $path /grant:r ('*'+$sid+':(OI)(CI)F'); if($LASTEXITCODE -ne 0){exit $LASTEXITCODE}"]);
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(
            output.status.success(),
            "fixture ACL: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(not(windows))]
    let _ = root;
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

#[cfg(not(windows))]
async fn shell_permission(origin: &str, id: &str, preset: &str) {
    request(
        origin,
        "commands/execute",
        json!({"args":{"agentId":id,"line":format!("/permission {preset}"),"images":[]}}),
    )
    .await;
    let view = request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(
        view["projections"]["values"]["permissions"]["currentValue"],
        preset
    );
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>Mapped normalized images</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY);
    start_command(command).await
}

async fn create(origin: &str, id: &str, workspace: &Value) {
    request(
        origin,
        "session.create",
        json!({"sessionId":id,"workspaceId":workspace,"agentPreset":"standard"}),
    )
    .await;
}

async fn submit(origin: &str, id: &str, text: &str, images: &[(&str, &str)]) {
    let mut input = prompt(id, text);
    input["content"]
        .as_array_mut()
        .unwrap()
        .extend(images.iter().map(
            |(data, name)| json!({"type":"image","mediaType":"image/png","data":data,"name":name}),
        ));
    request(origin, "session.prompt", input).await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        call.authorization.as_deref(),
        Some("Bearer fixture-mapped-image-key")
    );
    call
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    request(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn ended(origin: &str, id: &str, count: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == count {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn texts(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            if let Some(text) = message["content"].as_str() {
                return vec![text];
            }
            message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect()
        })
        .collect()
}

fn identity(attachment: &Value) -> String {
    format!(
        "{} ({})",
        json!(attachment["name"].as_str().unwrap()),
        attachment["attachmentId"].as_str().unwrap()
    )
}

fn access_text(attachment: &Value, path: &Path) -> String {
    format!(" Normalized copy (read-only; may be resized or re-encoded): {} ({}x{}px, {}). Source dimensions, format, and byte size may differ. Copy to a writable path ending in .png before editing.",json!(path.to_str().unwrap()),attachment["width"],attachment["height"],attachment["mediaType"].as_str().unwrap())
}

fn mapped_path(call: &ModelCall, attachment: &Value) -> PathBuf {
    let preview = texts(call)
        .into_iter()
        .flat_map(str::lines)
        .find(|text| text.starts_with(&format!("Image {}; request preview ", identity(attachment))))
        .unwrap();
    let (_, rest) = preview
        .split_once(" Normalized copy (read-only; may be resized or re-encoded): ")
        .unwrap();
    let quoted = serde_json::Deserializer::from_str(rest)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap();
    let path = PathBuf::from(quoted.as_str().unwrap());
    assert_eq!(
        preview,
        format!(
            "Image {}; request preview 2x1px.{}",
            identity(attachment),
            access_text(attachment, &path)
        )
    );
    assert!(path.is_absolute());
    assert!(path.extension().is_none());
    path
}

fn expected_offload(attachment: &Value, path: &Path) -> String {
    format!(
        "[image omitted to fit request image limits; {}.{}]",
        identity(attachment),
        access_text(attachment, path)
    )
}

fn tool<'a>(rows: &'a [Value], id: &str) -> &'a Value {
    rows.iter()
        .find(|row| {
            row["type"] == "tool/result" && row["data"]["message"]["source"]["callId"] == id
        })
        .unwrap()
}

async fn invoke(call: ModelCall, id: &str, name: &str, args: Value) {
    assert!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == name));
    mcp::tool_call(&call, id, name, args).await;
}

fn copy_command(path: &Path) -> String {
    #[cfg(not(windows))]
    let quoted = path.to_str().unwrap().replace('\'', "'\"'\"'");
    #[cfg(windows)]
    {
        let quoted = path.to_str().unwrap().replace('\'', "''");
        format!("$ErrorActionPreference='Stop'; Copy-Item -LiteralPath '{quoted}' -Destination 'editable.png'; if([Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path (Get-Location) 'editable.png'))) -ne [Convert]::ToBase64String([IO.File]::ReadAllBytes('{quoted}'))){{throw 'COPY_BYTES_CHANGED'}}; (Get-Item -LiteralPath 'editable.png').IsReadOnly=$false; [IO.File]::AppendAllText((Join-Path (Get-Location) 'editable.png'),'EDITABLE'); Write-Output 'MAP_COPY_EDIT_OK'; try{{[IO.File]::WriteAllText('{quoted}','MUTATION'); throw 'IMMUTABLE_WRITE_SUCCEEDED'}}catch{{if($_.Exception.Message -eq 'IMMUTABLE_WRITE_SUCCEEDED'){{throw}}; Write-Output 'MAP_READONLY_OK'}}")
    }
    #[cfg(not(windows))]
    format!("/bin/cp '{quoted}' editable.png && /usr/bin/cmp '{quoted}' editable.png && /bin/chmod u+w editable.png && printf EDITABLE >> editable.png && printf 'MAP_COPY_EDIT_OK\\n' && if printf MUTATION > '{quoted}' 2>/dev/null; then printf IMMUTABLE_WRITE_SUCCEEDED; exit 1; else printf 'MAP_READONLY_OK\\n'; fi")
}

#[tokio::test]
async fn normalized_local_paths_are_stable_read_only_and_authorized_by_committed_session_references(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    accessible_root(work.path()).await;
    let (endpoint, mut calls) = start_model().await;
    let mut config = json!({"llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,"apiKeyEnv":KEY,
        "models":[{"id":MODEL_ID,"input":["text","image"],"contextWindow":1_000_000}],"maxRequestImages":1,"imageOffloadCountQuantum":1,"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"permission":{"defaultPreset":"workspace-write"},"shell":{"timeoutMs":10000,"maxTimeoutMs":10000,"graceMs":50},"compaction-basic":{"auto":false}});
    config["shell"][if cfg!(windows) {
        "pwshPath"
    } else {
        "bashPath"
    }] = json!(shell_path());
    private_document(&profile.path().join("settings.yaml"), &config.to_string());
    private_document(&profile.path().join(".env"), &format!("{KEY}={SECRET}\n"));
    let bytes = png(false);
    let data = STANDARD.encode(&bytes);
    let newer = STANDARD.encode(png(true));
    fs::write(work.path().join("source.png"), &bytes).unwrap();
    let (child, origin) = start(profile.path(), assets.path()).await;
    let workspace = request(&origin, "workspace.create", json!({"path":work.path()})).await;
    let workspace = &workspace["workspace"]["workspaceId"];
    let id = "mapped-owner";
    create(&origin, id, workspace).await;
    submit(&origin, id, "Inspect source.png.", &[(&data, "source.png")]).await;
    let first = next(&mut calls).await;
    let rows = history(&origin, id).await;
    let original = rows
        .iter()
        .find(|row| row["type"] == "user/message" && row["data"]["source"]["kind"] == "user")
        .unwrap()
        .clone();
    let attachment = original["data"]["content"][1]["attachment"].clone();
    let path = mapped_path(&first, &attachment);
    let digest = attachment["attachmentId"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    assert_eq!(
        path.canonicalize().unwrap(),
        profile
            .path()
            .join("attachments/v1/objects")
            .join(&digest[..2])
            .join(digest)
            .canonicalize()
            .unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    first.answer("Normalized path is available.").await;
    ended(&origin, id, 1).await;
    submit(
        &origin,
        id,
        "Keep the older image recoverable while inspecting a newer image.",
        &[(&newer, "newer.png")],
    )
    .await;
    let omitted = next(&mut calls).await;
    let omission = expected_offload(&attachment, &path);
    assert!(texts(&omitted).iter().any(|text| text.contains(&omission)));
    omitted
        .answer("The older image keeps its normalized path.")
        .await;
    ended(&origin, id, 2).await;
    fs::remove_file(work.path().join("source.png")).unwrap();
    submit(
        &origin,
        id,
        "Read the advertised normalized path after source deletion.",
        &[],
    )
    .await;
    invoke(
        next(&mut calls).await,
        "mapped-read",
        "read_image",
        json!({"file_path":path}),
    )
    .await;
    let read = next(&mut calls).await;
    let rows = history(&origin, id).await;
    let result = tool(&rows, "mapped-read");
    assert_eq!(
        result["data"]["message"]["content"][0]["isError"], false,
        "{result:#}"
    );
    assert_eq!(
        result["data"]["message"]["content"][0]["content"][1]["attachment"],
        attachment
    );
    assert_eq!(mapped_path(&read, &attachment), path);
    read.answer("Exact attachment recovered.").await;
    ended(&origin, id, 3).await;
    submit(
        &origin,
        id,
        "Copy the normalized file to editable.png and preserve its read-only original.",
        &[],
    )
    .await;
    let copy = next(&mut calls).await;
    let arguments = json!({
        "command": copy_command(&path),
        "description": "Copy normalized image to a writable workspace file"
    });
    #[cfg(not(windows))]
    let copy = {
        // Prove the restricted shell refuses the write before the owner changes policy.
        invoke(
            copy,
            "mapped-copy-unavailable",
            shell_name(),
            arguments.clone(),
        )
        .await;
        let refused = next(&mut calls).await;
        let rows = history(&origin, id).await;
        let result = tool(&rows, "mapped-copy-unavailable");
        assert_eq!(result["data"]["message"]["content"][0]["isError"], true);
        assert!(
            result
                .to_string()
                .contains("native shell write confinement is unavailable on this platform"),
            "{result:#}"
        );
        assert!(!work.path().join("editable.png").exists());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        shell_permission(&origin, id, "danger-full-access").await;
        refused
    };
    invoke(copy, "mapped-copy", shell_name(), arguments).await;
    let copied = next(&mut calls).await;
    let rows = history(&origin, id).await;
    let result = tool(&rows, "mapped-copy");
    assert_eq!(
        result["data"]["message"]["content"][0]["isError"], false,
        "{result:#}"
    );
    assert!(json!(result).to_string().contains("MAP_COPY_EDIT_OK"));
    assert!(json!(result).to_string().contains("MAP_READONLY_OK"));
    assert_eq!(
        fs::read(work.path().join("editable.png")).unwrap(),
        [bytes.as_slice(), b"EDITABLE"].concat()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    copied.answer("Writable workspace copy created.").await;
    ended(&origin, id, 4).await;
    #[cfg(not(windows))]
    shell_permission(&origin, id, "workspace-write").await;
    let saved = history(&origin, id).await;
    let foreign = "mapped-foreign";
    create(&origin, foreign, workspace).await;
    submit(&origin, foreign, "Attempt a foreign normalized path.", &[]).await;
    invoke(
        next(&mut calls).await,
        "foreign-read",
        "read_image",
        json!({"file_path":path}),
    )
    .await;
    let refused = next(&mut calls).await;
    let foreign_rows = history(&origin, foreign).await;
    let result = tool(&foreign_rows, "foreign-read");
    assert_eq!(result["data"]["message"]["content"][0]["isError"], true);
    assert_eq!(result["data"]["error"]["code"], "IMAGE_PATH_UNAVAILABLE");
    refused.answer("Foreign image path refused.").await;
    ended(&origin, foreign, 1).await;
    let unmapped = "unbound-filesystem";
    request(
        &origin,
        "session.create",
        json!({"sessionId":unmapped,"cwd":assets.path(),"agentPreset":"standard"}),
    )
    .await;
    submit(
        &origin,
        unmapped,
        "Inspect images without mapped filesystem access.",
        &[(&data, "source.png"), (&newer, "newer.png")],
    )
    .await;
    let limited = next(&mut calls).await;
    let no_path = super::image_offload::expected_placeholder(&attachment);
    assert!(
        texts(&limited).iter().any(|text| text.contains(&no_path)),
        "{:?}",
        texts(&limited)
    );
    for text in texts(&limited).into_iter().filter(|text| {
        text.contains("image omitted to fit request image limits;") || text.starts_with("Image ")
    }) {
        assert!(!text.contains("Normalized copy (read-only;"));
        assert!(!text.contains(profile.path().to_str().unwrap()));
        assert!(!text.contains(path.to_str().unwrap()));
    }
    limited
        .answer("No local normalized path is advertised.")
        .await;
    ended(&origin, unmapped, 1).await;
    stop(child).await;
    let (child, origin) = start(profile.path(), assets.path()).await;
    assert_eq!(history(&origin, id).await, saved);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    submit(
        &origin,
        id,
        "Continue with the stable normalized path after restart.",
        &[],
    )
    .await;
    let replay = next(&mut calls).await;
    assert_eq!(mapped_path(&replay, &attachment), path);
    assert!(texts(&replay).iter().any(|text| text.contains(&omission)));
    replay.answer("Mapped image path survived restart.").await;
    let rows = ended(&origin, id, 5).await;
    assert_eq!(
        rows.iter()
            .find(|row| row["seq"] == original["seq"])
            .unwrap(),
        &original
    );
    assert_eq!(
        request(
            &origin,
            "session.attachment",
            json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
        )
        .await,
        json!({"attachment":attachment,"data":data})
    );
    stop(child).await;
    let observed = json!({"path":"extensionless normalized attachment CAS object","previewAndOffloadSharePath":true,"normalizedMetadata":{"width":2,"height":1,"mediaType":"image/png"},
        "readAfterSourceDeletion":"same attachment","foreignRead":"IMAGE_PATH_UNAVAILABLE","workspaceCopyEditable":true,"originalReadOnly":true,"originalBytesUnchanged":true,
        "unboundPathAdvertised":false,"restartPathStable":true,"sourceEventUnchanged":true,"attachmentBytesExact":true,"finalText":"Mapped image path survived restart."});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-mapped-images.json")).unwrap();
    assert_eq!(
        observed, expected,
        "Actual mapped image transcript: {observed:#}"
    );
}
