//! Operator-owned, bundle-revision-bound tool grants for confined external plugins.

use clap::{Arg, Command};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use super::{documents, external, mcp};

pub(super) const FILE: &str = "external-tool-policy.json";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policies {
    version: u32,
    plugins: BTreeMap<String, Grant>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    bundle_sha256: String,
    tools: BTreeMap<String, mcp::ToolApproval>,
}

impl Policies {
    pub fn read(profile: &Path) -> io::Result<Self> {
        let files = WorkspaceFiles::open(profile.to_owned())?;
        let Some(record) = files.snapshot(&files.root.join(FILE), 64 * 1024)? else {
            return Ok(Self {
                version: 1,
                plugins: BTreeMap::new(),
            });
        };
        let saved: Self = serde_json::from_slice(&record.bytes)
            .map_err(|_| invalid("invalid external tool policy document"))?;
        if saved.version != 1
            || saved.plugins.len() > 32
            || saved.plugins.iter().any(|(id, grant)| {
                !valid_id(id)
                    || !valid_digest(&grant.bundle_sha256)
                    || grant.tools.len() > 128
                    || grant.tools.keys().any(|name| !mcp::valid_name(name))
            })
        {
            return Err(invalid("unsupported external tool policy document"));
        }
        Ok(saved)
    }

    pub fn for_bundle(&self, id: &str, digest: &str) -> mcp::PluginPolicy {
        mcp::PluginPolicy {
            tool_approval: self
                .plugins
                .get(id)
                .filter(|grant| grant.bundle_sha256 == digest)
                .map(|grant| grant.tools.clone())
                .unwrap_or_default(),
            ..mcp::PluginPolicy::default()
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() <= 22 && mcp::valid_name(id)
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn command() -> Command {
    Command::new("hydra plugins")
        .about("Manage native Host plugin settings")
        .no_binary_name(true)
        .subcommand_required(true)
        .subcommand(external_command())
}

pub(super) fn external_command() -> Command {
    Command::new("external")
        .about("Inspect confined external bundles and their operator tool grants")
        .subcommand_required(true)
        .subcommand(
            Command::new("list").about("Show enabled bundle revisions without starting plugins"),
        )
        .subcommand(
            Command::new("policy")
                .about("Set one raw tool's approval for an inspected bundle revision")
                .arg(Arg::new("id").required(true))
                .arg(Arg::new("tool").required(true))
                .arg(
                    Arg::new("approval")
                        .required(true)
                        .value_parser(["ask", "allow", "deny"]),
                )
                .arg(
                    Arg::new("bundle-sha256")
                        .long("bundle-sha256")
                        .required(true),
                ),
        )
        .subcommand(
            Command::new("revoke")
                .about("Remove all operator tool grants for a plugin")
                .arg(Arg::new("id").required(true)),
        )
}

pub(super) fn run(args: Vec<OsString>) -> io::Result<ExitCode> {
    let matches = match command().try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => {
            let failed = error.use_stderr();
            error.print()?;
            return Ok(if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            });
        }
    };
    let profile = env::var_os("HYDRA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| invalid("plugin management requires an absolute HYDRA_HOME"))?;
    super::profile_format::guard_plugin_management(&profile)?;
    let (_, external) = matches.subcommand().expect("external command is required");
    let (operation, options) = external
        .subcommand()
        .expect("external operation is required");
    if operation == "list" {
        let saved = Policies::read(&profile)?;
        let entries: Vec<_> = external::scan(&profile)?
            .into_iter()
            .map(|server| {
                let id = server.name().strip_prefix("external_").expect("managed external name");
                let policy = saved.for_bundle(id, server.revision());
                json!({"id":id,"bundleSha256":server.revision(),"toolApproval":policy.tool_approval})
            })
            .collect();
        let mut out = io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &json!({"entries":entries}))?;
        writeln!(out)?;
        return Ok(ExitCode::SUCCESS);
    }
    let id = options
        .get_one::<String>("id")
        .expect("plugin ID is required");
    if !valid_id(id) {
        return Err(invalid("invalid external plugin ID"));
    }
    let files = WorkspaceFiles::open(profile.clone())?;
    let directory = files.open_private_directory(&files.root, false)?;
    let _management = super::plugin_bundles::management_lock(&files)?;
    let mut saved = Policies::read(&profile)?;
    if operation == "revoke" {
        saved.plugins.remove(id);
    } else {
        let tool = options.get_one::<String>("tool").expect("tool is required");
        let digest = options
            .get_one::<String>("bundle-sha256")
            .expect("bundle revision is required");
        if !mcp::valid_name(tool) || !valid_digest(digest) {
            return Err(invalid("invalid external tool name or bundle SHA-256"));
        }
        let server = external::scan(&profile)?
            .into_iter()
            .find(|server| server.name() == format!("external_{id}"))
            .ok_or_else(|| invalid("enabled external plugin is not installed"))?;
        if server.revision() != digest {
            return Err(invalid(
                "external plugin bundle changed; inspect its current SHA-256",
            ));
        }
        let approval = match options.get_one::<String>("approval").map(String::as_str) {
            Some("allow") => mcp::ToolApproval::Allow,
            Some("deny") => mcp::ToolApproval::Deny,
            Some("ask") => mcp::ToolApproval::Ask,
            _ => unreachable!("clap validates the approval value"),
        };
        let mut tools = saved.for_bundle(id, digest).tool_approval;
        if approval == mcp::ToolApproval::Ask {
            tools.remove(tool);
        } else {
            tools.insert(tool.clone(), approval);
        }
        if tools.len() > 128 {
            return Err(invalid("external plugin tool policy limit is 128"));
        }
        if tools.is_empty() {
            saved.plugins.remove(id);
        } else {
            saved.plugins.insert(
                id.clone(),
                Grant {
                    bundle_sha256: digest.clone(),
                    tools,
                },
            );
        }
        if saved.plugins.len() > 32 {
            return Err(invalid("external plugin policy limit is 32"));
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&saved)?;
    bytes.push(b'\n');
    if bytes.len() > 64 * 1024 {
        return Err(invalid("external tool policy document is too large"));
    }
    documents::publish(&directory, FILE, &bytes)?;
    Ok(ExitCode::SUCCESS)
}

fn invalid(message: &'static str) -> io::Error {
    documents::invalid(message)
}

/// Remove a plugin's grants while the caller holds the native bundle management lock.
pub(super) fn forget(profile: &Path, id: &str) -> io::Result<()> {
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let directory = files.open_private_directory(profile, false)?;
    let mut saved = Policies::read(profile)?;
    if saved.plugins.remove(id).is_none() {
        return Ok(());
    }
    let mut bytes = serde_json::to_vec_pretty(&saved)?;
    bytes.push(b'\n');
    documents::publish(&directory, FILE, &bytes)
}
