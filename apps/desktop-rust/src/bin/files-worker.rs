//! One bounded Files request on stdin, confined by the shared Unix workspace backend.
#[cfg(target_os = "linux")]
#[path = "../files.rs"]
mod files;
#[cfg(target_os = "linux")]
#[path = "../files_request.rs"]
mod files_request;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use serde::Deserialize;
    use serde_json::json;
    use std::{io::{self, Read, Write}, path::PathBuf};
    const PROTOCOL: &str = "hydra-files/1";
    const MAX_FRAME_BYTES: u64 = 8 * 1024 * 1024;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        protocol: String,
        root: PathBuf,
        request: files_request::Request,
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["--protocol"] {
        println!("{PROTOCOL}");
        return std::process::ExitCode::SUCCESS;
    }
    let result = (|| -> io::Result<_> {
        if !args.is_empty() { return Err(io::Error::other("The Files worker accepts requests on stdin")); }
        let mut input = Vec::new();
        io::stdin().take(MAX_FRAME_BYTES + 1).read_to_end(&mut input)?;
        if input.len() as u64 > MAX_FRAME_BYTES { return Err(io::Error::other("Files request exceeds 8 MiB")); }
        let request: Request = serde_json::from_slice(&input).map_err(io::Error::other)?;
        if request.protocol != PROTOCOL { return Err(io::Error::other("Incompatible Files worker protocol")); }
        request.request.execute(&files::WorkspaceFiles::open(request.root)?)
    })();
    let result = match result {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    };
    let mut output = serde_json::to_vec(&json!({ "protocol": PROTOCOL, "result": result })).expect("serializable Files result");
    if output.len() as u64 > MAX_FRAME_BYTES {
        output = serde_json::to_vec(&json!({ "protocol": PROTOCOL, "result": { "ok": false, "error": "Files response exceeds 8 MiB" } })).unwrap();
    }
    match io::stdout().write_all(&output) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("The Files worker requires Linux");
    std::process::ExitCode::FAILURE
}
