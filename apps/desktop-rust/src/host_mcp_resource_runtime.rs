//! Resource requests share MCP connection retirement, cancellation and response limits.

use super::super::mcp_resources::{Operation, Request};
use super::*;
use rmcp::model::{PaginatedRequestParams, ReadResourceRequestParams};

impl Runtime {
    /// Invoke a resource operation on the caller's already selected server definition.
    pub async fn resource(
        &self,
        server: &Arc<Server>,
        request: &Request,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, &'static str> {
        if request.server != server.name() {
            return Err("MCP resource server does not match the selected definition");
        }
        let slot = self.slot(server).await?;
        let mut retired = slot.retired.subscribe();
        let mut client = connect(&slot, &self.oauth, cancel, &mut retired).await?;
        let service = client.as_ref().expect("the slot has a live client");
        let deadline = Duration::from_millis(server.tool_call_timeout_ms);
        let response = cancellable(
            cancel,
            &mut retired,
            deadline,
            invoke(service, &request.operation),
        )
        .await;
        match response {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) | Err(error) => {
                close(&mut client).await;
                Err(error)
            }
        }
    }
}

async fn invoke(service: &Client, operation: &Operation) -> Result<Value, &'static str> {
    let (templates, cursor) = match operation {
        Operation::Read { uri } => {
            // Peer performs one resources/read; RunningService drives interactive MRTR follow-ups.
            let result = service
                .peer()
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .map_err(|_| "Unable to read MCP resource")?;
            return encode(result);
        }
        Operation::List { cursor } => (false, cursor),
        Operation::Templates { cursor } => (true, cursor),
    };
    let key = if templates {
        "resourceTemplates"
    } else {
        "resources"
    };
    if service
        .peer_info()
        .is_none_or(|info| info.capabilities.resources.is_none())
    {
        return Ok(json!({key:[]}));
    }
    let mut result = list_page(service, templates, cursor.clone()).await?;
    if cursor.is_some() {
        return Ok(result);
    }
    for pages in 1..=MAX_PAGES {
        let next = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(next) = next else {
            return Ok(result);
        };
        if pages == MAX_PAGES {
            return Err("MCP resource pagination exceeds the Host limit");
        }
        let page = list_page(service, templates, Some(next)).await?;
        merge_page(&mut result, page, key)?;
    }
    unreachable!("the last allowed page either finishes or reports its remaining cursor")
}

async fn list_page(
    service: &Client,
    templates: bool,
    cursor: Option<String>,
) -> Result<Value, &'static str> {
    let params = cursor.map(|cursor| PaginatedRequestParams::default().with_cursor(Some(cursor)));
    if templates {
        encode(
            service
                .list_resource_templates(params)
                .await
                .map_err(|_| "Unable to list MCP resource templates")?,
        )
    } else {
        encode(
            service
                .list_resources(params)
                .await
                .map_err(|_| "Unable to list MCP resources")?,
        )
    }
}

fn encode(value: impl serde::Serialize) -> Result<Value, &'static str> {
    let value = serde_json::to_value(value).map_err(|_| "Cannot encode MCP resource result")?;
    within_limit(&value)?;
    Ok(value)
}

fn within_limit(value: &Value) -> Result<(), &'static str> {
    if value.to_string().len() > MAX_RESPONSE_BYTES {
        return Err("MCP resource result exceeds the Host limit");
    }
    Ok(())
}

/// Preserve the first result's metadata and each complete resource entry while consuming cursors.
fn merge_page(result: &mut Value, mut page: Value, key: &str) -> Result<(), &'static str> {
    let items = page
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or("Invalid MCP resource list result")?;
    result
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or("Invalid MCP resource list result")?
        .append(items);
    let result = result
        .as_object_mut()
        .ok_or("Invalid MCP resource list result")?;
    match page.get("nextCursor") {
        Some(cursor) => {
            result.insert("nextCursor".into(), cursor.clone());
        }
        None => {
            result.remove("nextCursor");
        }
    }
    within_limit(&Value::Object(result.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_pages_preserves_resource_metadata_and_opaque_cursors() {
        let mut result = json!({"_meta":{"origin":"first"},"resources":[
            {"uri":"docs://first","name":"First","annotations":{"audience":["user"]},"_meta":{"opaque":[1,2]}}
        ],"nextCursor":""});
        let second = json!({"resources":[{"uri":"docs://second","name":"Second","icons":[{"src":"data:image/png;base64,AQID"}]}],"nextCursor":"page+/= 3"});
        let entry = second["resources"][0].clone();
        merge_page(&mut result, second, "resources").unwrap();
        assert_eq!(result["resources"][1], entry);
        assert_eq!(result["_meta"], json!({"origin":"first"}));
        assert_eq!(result["resources"][0]["_meta"], json!({"opaque":[1,2]}));
        assert_eq!(result["nextCursor"], "page+/= 3");
        merge_page(&mut result, json!({"resources":[]}), "resources").unwrap();
        assert!(result.get("nextCursor").is_none());
    }

    #[test]
    fn resource_budget_counts_the_complete_canonical_json() {
        assert!(
            within_limit(&json!({"contents":[{"blob":"A".repeat(MAX_RESPONSE_BYTES)}]})).is_err()
        );
        let value = json!({"contents":[{"uri":"docs://binary","blob":"AQIDBA==","mimeType":"application/octet-stream","_meta":{"tag":true}}]});
        assert_eq!(encode(value.clone()).unwrap(), value);
    }
}
