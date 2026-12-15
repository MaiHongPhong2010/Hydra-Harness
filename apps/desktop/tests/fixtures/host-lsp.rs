//! Query an explicitly configured stdio language server through real native tools.

use super::*;
use std::sync::OnceLock;

const TOOL: &str = "lsp";
const MODULE: &str = "hydra-native:lsp";

const SERVER: &str = r###"
use std::{fs::OpenOptions,io::{self,BufRead,Read,Write}};
fn token<'a>(body:&'a str,key:&str)->Option<&'a str>{
 let key=format!("\"{key}\"");let at=body.find(&key)?+key.len();
 let rest=body[at..].trim_start().strip_prefix(':')?.trim_start();
 if rest.starts_with('"'){
  let mut escaped=false;
  for(i,ch)in rest.char_indices().skip(1){
   if escaped{escaped=false;continue}
   if ch=='\\'{escaped=true;continue}
   if ch=='"'{return Some(&rest[..i+1])}
  }
  None
 }else{let end=rest.find(|ch:char|!ch.is_ascii_digit()).unwrap_or(rest.len());(end>0).then_some(&rest[..end])}
}
fn reply(id:&str,result:&str){
 let text=format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
 let mut out=io::stdout().lock();write!(out,"Content-Length: {}\r\n\r\n{}",text.len(),text).unwrap();out.flush().unwrap();
}
fn main(){
 assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(),["--stdio"]);
 let mut audit=OpenOptions::new().create(true).append(true).open("lsp-fixture-audit.jsonl").unwrap();
 let mut input=io::stdin().lock();
 loop{
  let mut size=0;
  loop{
   let mut line=String::new();if input.read_line(&mut line).unwrap()==0{return}
   if line=="\r\n"||line=="\n"{break}
   if let Some(value)=line.strip_prefix("Content-Length:"){size=value.trim().parse::<usize>().unwrap()}
  }
  assert!(size>0&&size<1024*1024);
  let mut bytes=vec![0;size];input.read_exact(&mut bytes).unwrap();let body=String::from_utf8(bytes).unwrap();
  writeln!(audit,"{body}").unwrap();audit.flush().unwrap();
  let method=token(&body,"method").unwrap_or("");
  if method=="\"exit\""{return}
  let Some(id)=token(&body,"id")else{continue};
  if method=="\"initialize\""{reply(id,r#"{"capabilities":{"definitionProvider":true,"referencesProvider":true,"implementationProvider":true,"hoverProvider":true}}"#);continue}
  if method=="\"shutdown\""{reply(id,"null");continue}
  let uri=token(&body,"uri").unwrap();
  let range=r#"{"start":{"line":1,"character":2},"end":{"line":1,"character":5}}"#;
  let result=match method{
   "\"textDocument/definition\""=>format!(r#"[{{"uri":{uri},"range":{range}}}]"#),
   "\"textDocument/references\""=>format!(r#"[{{"uri":{uri},"range":{range}}},{{"uri":{uri},"range":{{"start":{{"line":3,"character":4}},"end":{{"line":3,"character":6}}}}}}]"#),
   "\"textDocument/implementation\""=>format!(r#"[{{"targetUri":{uri},"targetRange":{range},"targetSelectionRange":{range}}}]"#),
   "\"textDocument/hover\""=>format!(r#"{{"contents":{{"kind":"markdown","value":"Fixture hover"}},"range":{range}}}"#),
   _=>panic!("unexpected request {method}")
  };
  reply(id,&result);
 }
}
"###;

fn server() -> &'static Path {
    static SERVER: OnceLock<tempfile::TempDir> = OnceLock::new();
    let directory = SERVER.get_or_init(|| {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("server.rs");
        fs::write(&source, self::SERVER).unwrap();
        let executable = directory
            .path()
            .join(format!("lsp-fixture{}", std::env::consts::EXE_SUFFIX));
        let mut compiler =
            std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        compiler
            .args(["--edition=2021", "--crate-name", "lsp_fixture"])
            .arg(&source)
            .arg("-o")
            .arg(&executable);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            compiler.creation_flags(0x0800_0000);
        }
        let result = compiler.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        directory
    });
    // Keep the private directory alive for all users of this absolute executable.
    static EXECUTABLE: OnceLock<std::path::PathBuf> = OnceLock::new();
    EXECUTABLE.get_or_init(|| {
        directory
            .path()
            .join(format!("lsp-fixture{}", std::env::consts::EXE_SUFFIX))
    })
}

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    let value = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(value["ok"], true, "{value}");
    value["value"].clone()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let page = call(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn finished(origin: &str, id: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin, id).await;
            if events.last().is_some_and(|e| e["type"] == "turn/end") {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn advertised(call: &ModelCall) -> bool {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL)
}

fn audit(work: &Path) -> Vec<Value> {
    fs::read_to_string(work.join("lsp-fixture-audit.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn lsp_stdio_queries_are_workspace_scoped_and_replay_the_rendered_results() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.ts");
    fs::write(&outside_file, "export const outside = true;\n").unwrap();
    for name in ["main.ts", "view.tsx", "module.js", "view.jsx", "notes.txt"] {
        fs::write(work.path().join(name), "const face = '😀';\nface;\n").unwrap();
    }
    fs::write(web.path().join("index.html"), "<title>Native LSP</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch.env("HYDRA_LSP_COMMAND", server());
    let (child, origin) = start_command(launch).await;
    let workspace = call(&origin, "workspace.create", json!({"path":work.path()})).await;
    let id = "lsp-native";
    call(&origin, "session.create", json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"standard"})).await;
    call(
        &origin,
        "session.prompt",
        prompt(id, "Inspect symbols through the selected LSP server."),
    )
    .await;
    let mut model = next(&mut calls).await;
    assert!(advertised(&model));
    let definition = model.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == TOOL)
        .unwrap();
    assert_eq!(
        definition["function"]["parameters"]["properties"]["operation"]["enum"],
        json!([
            "goToDefinition",
            "findReferences",
            "goToImplementation",
            "hover"
        ])
    );
    let mut rendered = Vec::new();
    for (operation, file) in [
        ("goToDefinition", "main.ts"),
        ("findReferences", "view.tsx"),
        ("goToImplementation", "module.js"),
        ("hover", "view.jsx"),
    ] {
        mcp::tool_call(
            &model,
            operation,
            TOOL,
            json!({"operation":operation,"file_path":file,"line":2,"character":3}),
        )
        .await;
        model = next(&mut calls).await;
        let text = result(&model, operation);
        rendered.push(json!({"operation":operation,"text":text}));
    }
    let allowed_queries = audit(work.path()).len();
    for (tag, file, line) in [
        ("unsupported", "notes.txt", 2),
        ("outside", outside_file.to_str().unwrap(), 2),
        ("invalid-position", "main.ts", 0),
    ] {
        mcp::tool_call(
            &model,
            tag,
            TOOL,
            json!({"operation":"hover","file_path":file,"line":line,"character":3}),
        )
        .await;
        model = next(&mut calls).await;
        assert_ne!(result(&model, tag), "Fixture hover");
        assert_eq!(
            audit(work.path()).len(),
            allowed_queries,
            "{tag} reached the server"
        );
    }
    model.answer("The selected symbol queries completed.").await;
    let events = finished(&origin, id).await;
    let results: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "tool/result")
        .collect();
    assert_eq!(results.len(), 7);
    let errors = results
        .iter()
        .filter(|e| e["data"]["message"]["content"][0]["isError"] == true)
        .count();
    assert_eq!(errors, 3);
    let protocol = audit(work.path());
    let methods: Vec<_> = protocol
        .iter()
        .filter_map(|row| row["method"].as_str())
        .collect();
    for method in [
        "initialize",
        "initialized",
        "textDocument/didOpen",
        "textDocument/didClose",
        "shutdown",
        "exit",
    ] {
        assert_eq!(
            methods.iter().filter(|value| **value == method).count(),
            4,
            "{method}"
        );
    }
    let queries: Vec<_> = protocol
        .iter()
        .filter(|row| {
            matches!(
                row["method"].as_str(),
                Some(
                    "textDocument/definition"
                        | "textDocument/references"
                        | "textDocument/implementation"
                        | "textDocument/hover"
                )
            )
        })
        .collect();
    for query in &queries {
        assert_eq!(query["params"]["position"], json!({"line":1,"character":2}));
    }
    assert_eq!(queries[1]["params"]["context"]["includeDeclaration"], true);
    let languages: Vec<_> = protocol
        .iter()
        .filter(|row| row["method"] == "textDocument/didOpen")
        .map(|row| row["params"]["textDocument"]["languageId"].clone())
        .collect();
    let actual = json!({"tool":TOOL,"results":rendered,"languages":languages,
        "protocolQueries":queries.len(),"invalidQueriesRejected":errors,"lifecycleClosed":true});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-lsp.json")).unwrap()
    );
    stop(child).await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch.env("HYDRA_LSP_COMMAND", server());
    let (child, origin) = start_command(launch).await;
    assert_eq!(history(&origin, id).await, events);
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn lsp_opt_in_and_plugin_enablement_control_tool_admission() {
    for configured in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        fs::write(
            web.path().join("index.html"),
            "<title>LSP admission</title>",
        )
        .unwrap();
        if configured {
            private_document(
                &profile.path().join("settings.yaml"),
                &json!({"plugins":{"enabled":{MODULE:false}}}).to_string(),
            );
        }
        let (endpoint, mut calls) = start_model().await;
        let mut launch = host_command(profile.path(), web.path(), &endpoint);
        launch.env_remove("HYDRA_LSP_COMMAND");
        if configured {
            launch.env("HYDRA_LSP_COMMAND", server());
        }
        let (child, origin) = start_command(launch).await;
        let id = "lsp-disabled";
        call(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":web.path(),"agentPreset":"standard"}),
        )
        .await;
        call(
            &origin,
            "session.prompt",
            prompt(id, "Inspect tool admission."),
        )
        .await;
        let model = next(&mut calls).await;
        assert!(!advertised(&model));
        model.answer("No language server was admitted.").await;
        finished(&origin, id).await;
        assert!(!web.path().join("lsp-fixture-audit.jsonl").exists());
        stop(child).await;
    }
}

#[tokio::test]
async fn lsp_code_presentation_queries_the_same_workspace_service() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("main.ts"), "const value = 1;\nvalue;\n").unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>LSP Code Mode</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut launch = host_command(profile.path(), web.path(), &endpoint);
    launch.env("HYDRA_LSP_COMMAND", server());
    let (child, origin) = start_command(launch).await;
    let workspace = call(&origin, "workspace.create", json!({"path":work.path()})).await;
    let id = "lsp-code";
    call(
        &origin,
        "session.create",
        json!({
            "sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":"code"
        }),
    )
    .await;
    call(
        &origin,
        "session.prompt",
        prompt(id, "Inspect the hover through Code Mode."),
    )
    .await;
    let model = next(&mut calls).await;
    assert!(!advertised(&model));
    assert!(model.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "run_code"));
    mcp::tool_call(&model, "code-lsp", "run_code", json!({
        "code":"return JSON.stringify(await tools.lsp({operation:'hover',file_path:'main.ts',line:2,character:3}));",
        "description":"Read a symbol using the selected native LSP service"
    })).await;
    let model = next(&mut calls).await;
    assert!(result(&model, "code-lsp").contains("Fixture hover"));
    let protocol = audit(work.path());
    assert_eq!(
        protocol
            .iter()
            .filter(|row| row["method"] == "textDocument/hover")
            .count(),
        1
    );
    model
        .answer("Code Mode used the configured language server.")
        .await;
    finished(&origin, id).await;
    stop(child).await;
}
