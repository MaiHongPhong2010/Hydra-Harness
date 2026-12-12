//! Bounded, query-scoped Language Server Protocol processes and JSON-RPC framing.

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use serde_json::{json, Value};
use std::{env, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    process::Command,
    sync::watch,
};

const MAX_HEADER: usize = 16 * 1024;
const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_STDERR: usize = 64 * 1024;
const MAX_MESSAGES: usize = 1024;

fn scrub(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    [
        "HYDRA_",
        "CODEX_",
        "DSH_",
        "OPENAI_",
        "ANTHROPIC_",
        "GOOGLE_",
        "VSCODE_",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        || ["KEY", "TOKEN", "SECRET", "PASSWORD"]
            .iter()
            .any(|part| name.contains(part))
        || matches!(name.as_str(), "NODE_OPTIONS" | "NODE_PATH")
}

async fn write(input: &mut (impl AsyncWrite + Unpin), value: Value) -> Result<(), String> {
    let data = serde_json::to_vec(&value).map_err(|_| "Cannot encode LSP message")?;
    if data.len() > MAX_FRAME {
        return Err("LSP request exceeds the message limit".into());
    }
    input
        .write_all(format!("Content-Length: {}\r\n\r\n", data.len()).as_bytes())
        .await
        .map_err(|_| "Cannot write LSP message header")?;
    input
        .write_all(&data)
        .await
        .map_err(|_| "Cannot write LSP message")?;
    input
        .flush()
        .await
        .map_err(|_| "Cannot flush LSP message")
        .map_err(str::to_owned)
}

async fn read(output: &mut (impl AsyncBufRead + Unpin)) -> Result<Value, String> {
    let mut total = 0;
    let mut length = None;
    loop {
        let mut line = Vec::new();
        let count = (&mut *output)
            .take((MAX_HEADER + 1 - total) as u64)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| "Cannot read LSP header")?;
        total += count;
        if count == 0 {
            return Err("Language server closed its output".into());
        }
        if total > MAX_HEADER {
            return Err("LSP header exceeds the message limit".into());
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        let line = std::str::from_utf8(&line).map_err(|_| "Invalid LSP header encoding")?;
        let (name, value) = line
            .trim_end_matches(['\r', '\n'])
            .split_once(':')
            .ok_or("Invalid LSP message header")?;
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            if length.is_some()
                || value.is_empty()
                || !value.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err("Invalid LSP Content-Length".into());
            }
            let value = value
                .parse::<usize>()
                .map_err(|_| "Invalid LSP Content-Length")?;
            if value == 0 || value > MAX_FRAME {
                return Err("LSP response exceeds the message limit".into());
            }
            length = Some(value);
        }
    }
    let length = length.ok_or("Missing LSP Content-Length")?;
    let mut body = vec![0; length];
    output
        .read_exact(&mut body)
        .await
        .map_err(|_| "Truncated LSP message")?;
    let value: Value = serde_json::from_slice(&body).map_err(|_| "Invalid LSP JSON message")?;
    if !value.is_object() || value["jsonrpc"] != "2.0" {
        return Err("Invalid LSP JSON-RPC message".into());
    }
    Ok(value)
}

async fn server_request(
    input: &mut (impl AsyncWrite + Unpin),
    event: &Value,
    folder: &Value,
) -> Result<(), String> {
    let id = &event["id"];
    if !id.is_string() && !id.is_i64() && !id.is_u64() {
        return Err("Invalid LSP server request ID".into());
    }
    let response = match event["method"].as_str() {
        Some("workspace/configuration") => {
            let items = event["params"]["items"]
                .as_array()
                .ok_or("Invalid LSP configuration request")?;
            if items.len() > MAX_MESSAGES {
                return Err("Too many LSP configuration items".into());
            }
            json!({"jsonrpc":"2.0","id":id,"result":items.iter().map(|_|json!({})).collect::<Vec<_>>()})
        }
        Some("workspace/workspaceFolders") => json!({"jsonrpc":"2.0","id":id,"result":[folder]}),
        Some(
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create",
        ) => json!({"jsonrpc":"2.0","id":id,"result":null}),
        Some("workspace/applyEdit") => {
            json!({"jsonrpc":"2.0","id":id,"result":{"applied":false,"failureReason":"This LSP query cannot apply workspace edits"}})
        }
        _ => {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Client method is unavailable"}})
        }
    };
    write(input, response).await
}

async fn response(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    id: u64,
    folder: &Value,
    seen: &mut usize,
) -> Result<Value, String> {
    loop {
        *seen += 1;
        if *seen > MAX_MESSAGES {
            return Err("Language server exceeded the message limit".into());
        }
        let event = read(output).await?;
        if event.get("method").is_some() {
            if event.get("id").is_some() {
                server_request(input, &event, folder).await?;
            }
            continue;
        }
        if event["id"] != id {
            return Err("Unexpected LSP response ID".into());
        }
        if event.get("error").is_some() {
            return Err("Language server rejected the query".into());
        }
        return event
            .get("result")
            .cloned()
            .ok_or_else(|| "LSP response has no result".into());
    }
}

async fn dialog(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
    folder: &Value,
    uri: &str,
    language: &str,
    text: &str,
    method: &str,
    position: Value,
) -> Result<Value, String> {
    let mut seen = 0;
    write(input, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "processId":null,"clientInfo":{"name":"Hydra Harness"},"rootUri":folder["uri"],
        "workspaceFolders":[folder],"capabilities":{"workspace":{"configuration":true,"workspaceFolders":true},
            "textDocument":{"hover":{"contentFormat":["markdown","plaintext"]}}},"initializationOptions":{"hostInfo":"Hydra Harness"}
    }})).await?;
    let initialized = response(input, output, 1, folder, &mut seen).await?;
    if !initialized["capabilities"].is_object() {
        return Err("Invalid LSP initialization result".into());
    }
    write(
        input,
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    )
    .await?;
    write(
        input,
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":language,"version":1,"text":text
        }}}),
    )
    .await?;
    let mut params = json!({"textDocument":{"uri":uri}});
    if method != "textDocument/documentSymbol" {
        params["position"] = position;
    }
    if method == "textDocument/references" {
        params["context"] = json!({"includeDeclaration":true});
    }
    write(
        input,
        json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}),
    )
    .await?;
    let result = response(input, output, 2, folder, &mut seen).await;
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        write(input, json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}})).await?;
        write(input, json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":null})).await?;
        response(input, output, 3, folder, &mut seen).await?;
        Ok::<_, String>(())
    }).await;
    let _ = tokio::time::timeout(
        Duration::from_millis(25),
        write(input, json!({"jsonrpc":"2.0","method":"exit"})),
    )
    .await;
    result
}

async fn stderr(mut output: impl AsyncRead + Unpin) -> Result<(), String> {
    let mut bytes = [0; 4096];
    let mut total = 0;
    loop {
        let count = output
            .read(&mut bytes)
            .await
            .map_err(|_| "Cannot drain LSP stderr")?;
        if count == 0 {
            return Ok(());
        }
        total += count;
        if total > MAX_STDERR {
            return Err("Language server exceeded the stderr limit".into());
        }
    }
}

/// Run a transient document query and reap its managed server before returning.
#[allow(clippy::too_many_arguments)]
pub(super) async fn query(
    executable: &Path,
    cwd: &Path,
    uri: &str,
    language: &str,
    text: &str,
    method: &str,
    position: Value,
    mut cancel: watch::Receiver<bool>,
    timeout: Duration,
) -> Result<Value, String> {
    if *cancel.borrow() {
        return Err("LSP query cancelled".into());
    }
    if text.len() > MAX_TEXT
        || timeout.is_zero()
        || executable.as_os_str().is_empty()
        || !matches!(
            method,
            "textDocument/definition"
                | "textDocument/implementation"
                | "textDocument/references"
                | "textDocument/hover"
                | "textDocument/documentSymbol"
        )
    {
        return Err("Invalid LSP query or document size".into());
    }
    if method != "textDocument/documentSymbol"
        && !["line", "character"].iter().all(|field| {
            position[*field]
                .as_u64()
                .is_some_and(|n| n <= u32::MAX as u64)
        })
    {
        return Err("Invalid LSP document position".into());
    }
    let root = reqwest::Url::from_directory_path(cwd)
        .map_err(|_| "LSP workspace must be an absolute directory")?;
    let document = reqwest::Url::parse(uri).map_err(|_| "Invalid LSP document URI")?;
    if document.scheme() != "file" {
        return Err("LSP document must use a file URI".into());
    }
    let folder =
        json!({"uri":root.as_str(),"name":cwd.file_name().unwrap_or_default().to_string_lossy()});
    let mut command = Command::new(executable);
    command
        .arg("--stdio")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in env::vars_os() {
        if scrub(&name) {
            command.env_remove(name);
        }
    }
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    command
        .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
        .wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    command.wrap(KillOnDrop);
    let deadline = tokio::time::Instant::now()
        .checked_add(timeout)
        .ok_or("Invalid LSP timeout")?;
    let mut child: Box<dyn ChildWrapper> = command
        .spawn()
        .map_err(|_| "Cannot start the configured language server")?;
    let mut input = child
        .inner_mut()
        .stdin()
        .take()
        .expect("LSP stdin is piped");
    let mut output = BufReader::new(
        child
            .inner_mut()
            .stdout()
            .take()
            .expect("LSP stdout is piped"),
    );
    let errors = child
        .inner_mut()
        .stderr()
        .take()
        .expect("LSP stderr is piped");
    let result = {
        let work = dialog(
            &mut input,
            &mut output,
            &folder,
            uri,
            language,
            text,
            method,
            position,
        );
        let drain = async {
            stderr(errors).await?;
            // EOF on stderr is independent of replies on stdout.
            std::future::pending::<Result<Value, String>>().await
        };
        tokio::select! {
            biased;
            _ = cancel.wait_for(|stop| *stop) => Err("LSP query cancelled".into()),
            _ = tokio::time::sleep_until(deadline) => Err("LSP query timed out".into()),
            error = drain => error,
            result = work => result,
        }
    };
    drop(input);
    if result.is_ok() {
        let _ = tokio::time::timeout(Duration::from_millis(100), child.wait()).await;
    }
    let _ = child.start_kill();
    child
        .wait()
        .await
        .map_err(|_| "Cannot reap the language server")?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn transient_reference_query_obeys_initialization_configuration_and_shutdown_order() {
        let (client, server) = tokio::io::duplex(16384);
        let (reader, mut writer) = tokio::io::split(client);
        let mut reader = BufReader::new(reader);
        let folder = json!({"uri":"file:///fixture/","name":"fixture"});
        let server = async move {
            let (reader, mut writer) = tokio::io::split(server);
            let mut reader = BufReader::new(reader);
            let initialize = read(&mut reader).await.unwrap();
            assert_eq!(initialize["method"], "initialize");
            assert_eq!(
                initialize["params"]["capabilities"]["workspace"]["configuration"],
                true
            );
            write(&mut writer, json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{"referencesProvider":true}}})).await.unwrap();
            assert_eq!(read(&mut reader).await.unwrap()["method"], "initialized");
            let opened = read(&mut reader).await.unwrap();
            assert_eq!(opened["method"], "textDocument/didOpen");
            assert_eq!(opened["params"]["textDocument"]["text"], "const tên = 1;");
            let query = read(&mut reader).await.unwrap();
            assert_eq!(query["method"], "textDocument/references");
            assert_eq!(query["params"]["context"]["includeDeclaration"], true);
            write(&mut writer, json!({"jsonrpc":"2.0","id":"settings","method":"workspace/configuration","params":{"items":[{"section":"typescript"}]}})).await.unwrap();
            assert_eq!(
                read(&mut reader).await.unwrap(),
                json!({"jsonrpc":"2.0","id":"settings","result":[{}]})
            );
            write(&mut writer, json!({"jsonrpc":"2.0","id":2,"result":[]}))
                .await
                .unwrap();
            assert_eq!(
                read(&mut reader).await.unwrap()["method"],
                "textDocument/didClose"
            );
            assert_eq!(read(&mut reader).await.unwrap()["method"], "shutdown");
            write(&mut writer, json!({"jsonrpc":"2.0","id":3,"result":null}))
                .await
                .unwrap();
            assert_eq!(read(&mut reader).await.unwrap()["method"], "exit");
        };
        let work = dialog(
            &mut writer,
            &mut reader,
            &folder,
            "file:///fixture/file.ts",
            "typescript",
            "const tên = 1;",
            "textDocument/references",
            json!({"line":0,"character":6}),
        );
        let (result, ()) = tokio::join!(work, server);
        assert_eq!(result.unwrap(), json!([]));
    }

    #[test]
    fn secrets_and_harness_injection_are_scrubbed_but_runtime_paths_remain() {
        for name in [
            "HYDRA_HOME",
            "DSH_HOME",
            "OPENAI_API_KEY",
            "SECRET",
            "AccessToken",
            "db_PASSWORD",
            "NODE_OPTIONS",
            "NODE_PATH",
        ] {
            assert!(scrub(name.as_ref()), "{name}");
        }
        for name in ["PATH", "SystemRoot", "HOME", "TEMP"] {
            assert!(!scrub(name.as_ref()), "{name}");
        }
    }

    #[tokio::test]
    async fn frame_bytes_preserve_unicode_and_reject_duplicate_or_oversized_headers() {
        let (mut send, recv) = tokio::io::duplex(1024);
        let value = json!({"jsonrpc":"2.0","id":1,"result":"Chào 🌍"});
        write(&mut send, value.clone()).await.unwrap();
        assert_eq!(read(&mut BufReader::new(recv)).await.unwrap(), value);
        for frame in [
            "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}".to_owned(),
            format!("Content-Length: {}\r\n\r\n", MAX_FRAME + 1),
            "Content-Length: 4\r\n\r\n{}".to_owned(),
            "Content-Length: 2\r\n\r\n{}".to_owned(),
        ] {
            let (mut send, recv) = tokio::io::duplex(1024);
            send.write_all(frame.as_bytes()).await.unwrap();
            drop(send);
            assert!(read(&mut BufReader::new(recv)).await.is_err());
        }
    }

    #[tokio::test]
    async fn configuration_requests_are_answered_and_workspace_edits_are_refused() {
        let (mut send, recv) = tokio::io::duplex(4096);
        server_request(
            &mut send,
            &json!({"id":"config","method":"workspace/configuration","params":{"items":[{},{}]}}),
            &Value::Null,
        )
        .await
        .unwrap();
        let mut recv = BufReader::new(recv);
        assert_eq!(
            read(&mut recv).await.unwrap(),
            json!({"jsonrpc":"2.0","id":"config","result":[{},{}]})
        );
        server_request(
            &mut send,
            &json!({"id":9,"method":"workspace/applyEdit"}),
            &Value::Null,
        )
        .await
        .unwrap();
        assert_eq!(read(&mut recv).await.unwrap()["result"]["applied"], false);
    }
}
