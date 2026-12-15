//! Resolve authored preset authority and retain compositions selected by live agents.

use super::super::composition_runtime::Environment;
use super::*;

pub(super) fn catalog_for(
    profile: &Path,
    settings: &Settings,
    environment: &Arc<Environment>,
    root: Option<&str>,
) -> Result<agent_presets::Catalog, Value> {
    let trusted = root
        .map(|root| settings.workspace_trust(root))
        .transpose()
        .map_err(|_| internal("workspace preset trust is unavailable"))?
        .flatten()
        == Some(true);
    agent_presets::Catalog::open(profile, root.map(Path::new), root.is_none() || trusted)
        .map(|catalog| catalog.with_environment(Arc::clone(environment)))
        .map_err(|error| error.response())
}

pub(super) fn resolve_composition(
    profile: &Path,
    settings: &Settings,
    environment: &Arc<Environment>,
    session: &str,
    seed: &mut SessionSeed,
) -> Result<(), Value> {
    if seed.preset_composition.is_some() || seed.agent_preset.is_none() {
        return Ok(());
    }
    let registry = workspace::Owned::open(profile)
        .map_err(|_| internal("workspace preset registry is unavailable"))?;
    let root = registry.session_root(session, &seed.cwd);
    seed.preset_composition = Some(
        catalog_for(profile, settings, environment, root)?
            .resolve(seed.agent_preset.as_deref().unwrap())
            .map_err(|error| error.response())?,
    );
    Ok(())
}

pub(super) fn validate_default(
    profile: &Path,
    settings: &Settings,
    environment: &Arc<Environment>,
    root: Option<&str>,
    id: &str,
) -> io::Result<()> {
    let catalog = catalog_for(profile, settings, environment, root).map_err(|error| {
        io::Error::other(
            error["error"]["message"]
                .as_str()
                .unwrap_or("Agent preset catalog is unavailable"),
        )
    })?;
    catalog.resolve(id).map(|_| ()).map_err(io::Error::other)
}

pub(super) fn addressed(
    profile: &Path,
    settings: &Settings,
    environment: &Arc<Environment>,
    payload: &Value,
) -> Result<(agent_presets::Catalog, Option<(String, String)>), Value> {
    let workspace = match payload.get("workspaceId") {
        None => None,
        Some(value) => {
            let id = value
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| bad_request("expected a workspace ID"))?;
            let registry = workspace::Owned::open(profile)
                .map_err(|_| internal("workspace preset registry is unavailable"))?;
            let item = registry
                .select(id)
                .ok_or_else(|| workspace_settings_missing(id))?;
            Some((id.to_owned(), item.path().to_owned()))
        }
    };
    let catalog = catalog_for(
        profile,
        settings,
        environment,
        workspace.as_ref().map(|(_, root)| root.as_str()),
    )?;
    Ok((catalog, workspace))
}

#[derive(Clone, Copy)]
enum Operation {
    Copy,
    Remove,
    Document,
}

impl Chat {
    pub async fn agent_preset_copy(self: &Arc<Self>, payload: &Value) -> Value {
        self.authored_preset_operation(payload, Operation::Copy)
            .await
    }
    pub async fn agent_preset_remove(self: &Arc<Self>, payload: &Value) -> Value {
        self.authored_preset_operation(payload, Operation::Remove)
            .await
    }
    /// Internal result for the Host's own platform opener; no caller supplies the returned directory.
    pub async fn agent_preset_document(self: &Arc<Self>, payload: &Value) -> Value {
        self.authored_preset_operation(payload, Operation::Document)
            .await
    }
    async fn authored_preset_operation(
        self: &Arc<Self>,
        payload: &Value,
        operation: Operation,
    ) -> Value {
        let Some(fields) = payload.as_object() else {
            return bad_request("invalid Agent preset request");
        };
        let allowed = match operation {
            Operation::Copy => &["workspaceId", "from", "agentPreset", "name", "composition"][..],
            _ => &["workspaceId", "agentPreset"][..],
        };
        if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
            return bad_request("unknown Agent preset request field");
        }
        let Some(id) = payload["agentPreset"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
        else {
            return bad_request("expected an Agent preset ID");
        };
        if matches!(operation, Operation::Copy)
            && (payload["from"].as_str().is_none_or(str::is_empty)
                || payload.get("name").is_some_and(|value| !value.is_string())
                || payload
                    .get("composition")
                    .is_some_and(|value| !value.is_string()))
        {
            return bad_request(
                "copy requires a source preset ID and optional name and composition strings",
            );
        }
        let chat = Arc::clone(self);
        let payload = payload.clone();
        let id = id.to_owned();
        self.managed(async move {
            let _disk=chat.disk.lock().await;
            let environment=match chat.composition_environment(){
                Ok(environment)=>environment,
                Err(_)=>return internal("Agent preset composition environment is unavailable"),
            };
            let profile=chat.profile.clone();let settings=Arc::clone(&chat.settings);let owner=Arc::clone(&chat.owner);
            let result=tokio::task::spawn_blocking(move || {
                let _owner=owner;
                let (catalog,workspace)=match addressed(&profile,&settings,&environment,&payload) {Ok(value)=>value,Err(error)=>return error};
                match operation {
                    Operation::Copy=>match if let Some(composition)=payload["composition"].as_str() {
                        catalog.copy_edited(payload["from"].as_str().unwrap(),&id,payload["name"].as_str(),composition)
                    } else {catalog.copy(payload["from"].as_str().unwrap(),&id,payload["name"].as_str())} {
                        Ok(())=>ok(json!({"agentPreset":id})),Err(error)=>error.response()
                    },
                    Operation::Document=>match catalog.authoring_directory(&id) {
                        Ok(path)=>ok(json!({"path":path})),Err(error)=>error.response()
                    },
                    Operation::Remove=>{
                        let descriptor=if let Some((workspace,root))=&workspace {
                            match workspace_config::describe(&settings,workspace,root,workspace_config::Layer::Local) {
                                Ok(value)=>value["namespaces"].as_array().and_then(|rows|rows.iter().find(|row|row["ns"]==agent_presets::NAMESPACE)).cloned().unwrap_or(Value::Null),
                                Err(_)=>return internal("workspace preset defaults are unavailable"),
                            }
                        }else{let snapshot=settings.snapshot();settings.descriptor(&snapshot,Namespace::AgentPresets)};
                        if workspace.is_some()&&descriptor["base"]["default"]==id {return failure("agent-preset-read-only","This preset remains an inherited default; change the lower settings layer first.",json!({"agentPreset":id,"reason":"inherited default"}))}
                        if let Err(error)=catalog.remove(&id) {return error.response()}
                        if descriptor["user"]["default"]==id {
                            let edit=Edit::Paths(vec![PathOp::Unset{path:vec!["default".into()]}]);
                            let revision=descriptor["revision"].as_f64();
                            let changed=if let Some((workspace,root))=&workspace {
                                workspace_config::write(&settings,workspace,root,workspace_config::Layer::Local,Namespace::AgentPresets,edit,revision).map(|_|())
                            }else{settings.write(Namespace::AgentPresets,edit,revision).map(|_|())};
                            if changed.is_err() {return internal("preset removed but its selected default could not be cleared")}
                        }
                        ok(json!({}))
                    }
                }
            }).await;
            result.unwrap_or_else(|_|internal("Agent preset operation did not complete"))
        }).await
    }
}
