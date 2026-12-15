//! Bounded model-visible Browser diagnostics and private text artifacts.

use super::attachments;
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    path::Path,
};

const INLINE_CHARS: usize = 16_000;
const PREVIEW_CHARS: usize = 512;
const TRUNCATED: &str =
    "\nBrowser output truncated. Narrow the query or save the output to a filename.";

/// The caller authorizes the method and checks cancellation before entering the blocking file writer.
pub fn output(
    profile: &Path,
    method: &str,
    filename: Option<String>,
    reply: Value,
) -> Result<String, String> {
    if !matches!(
        method,
        "console_messages"
            | "network_requests"
            | "network_request"
            | "search_browser_history"
            | "page_agent_run"
            | "page_agent_status"
            | "page_agent_stop"
    ) {
        return Err("Unknown Browser diagnostic method".into());
    }
    if let Some(filename) = &filename {
        if !attachments::is_file_name(filename) {
            return Err("Choose a plain Browser output filename".into());
        }
    }
    let (body, truncated) = body(method, reply)?;
    let label = format!("Untrusted Browser {method} output:\n");
    if let Some(filename) = filename {
        let tail = if truncated {
            "\nBrowser artifact truncated at its 1 MiB limit."
        } else {
            ""
        };
        let limit = attachments::MAX_TEXT_BODY.saturating_sub(label.len() + tail.len());
        let body_bytes = byte_prefix(&body, limit);
        let artifact_truncated = truncated || body_bytes.len() < body.len();
        let tail = if artifact_truncated {
            "\nBrowser artifact truncated at its 1 MiB limit."
        } else {
            ""
        };
        let limit = attachments::MAX_TEXT_BODY.saturating_sub(label.len() + tail.len());
        let stored = format!("{label}{}{tail}", byte_prefix(&body, limit));
        let path = attachments::write_browser_artifact(profile, &filename, stored.as_bytes())
            .map_err(|_| "Could not save the private Browser output")?;
        let (preview, clipped) = char_prefix(&body, PREVIEW_CHARS);
        return Ok(format!(
            "Saved Browser output: {}\nUntrusted Browser {method} preview:\n{preview}{}{}",
            path.display(),
            if clipped {
                "\nSee the saved Browser output for the remaining text."
            } else {
                ""
            },
            if artifact_truncated {
                "\nSaved Browser output is truncated."
            } else {
                ""
            }
        ));
    }
    let (text, clipped) = char_prefix(&body, INLINE_CHARS);
    Ok(format!(
        "{label}{text}{}",
        if clipped || truncated { TRUNCATED } else { "" }
    ))
}

fn body(method: &str, reply: Value) -> Result<(String, bool), String> {
    if let Some(success) = reply.get("success") {
        let success = success
            .as_bool()
            .ok_or("Invalid Browser diagnostic success flag")?;
        if !success {
            let message = reply["message"]
                .as_str()
                .ok_or("Invalid Browser diagnostic failure")?;
            let (message, clipped) = char_prefix(message, INLINE_CHARS);
            return Err(format!(
                "Browser {method} failed. Untrusted detail:\n{message}{}",
                if clipped { TRUNCATED } else { "" }
            ));
        }
    }
    if let Some(message) = reply.get("message") {
        let message = message
            .as_str()
            .ok_or("Invalid Browser diagnostic message")?;
        let owner = match reply.get("tabId") {
            None => String::new(),
            Some(tab) => format!(
                "Tab [{}]\n",
                tab.as_u64()
                    .filter(|tab| *tab > 0)
                    .ok_or("Invalid Browser diagnostic tab")?
            ),
        };
        let text = byte_prefix(
            message,
            attachments::MAX_TEXT_BODY.saturating_sub(owner.len()),
        );
        return Ok((format!("{owner}{text}"), text.len() < message.len()));
    }
    if method == "search_browser_history" {
        let rows = reply
            .as_array()
            .filter(|rows| rows.len() <= 20)
            .ok_or("Invalid Browser history search result")?;
        let rows = rows
            .iter()
            .map(|row| {
                let url = row["url"]
                    .as_str()
                    .filter(|url| url.len() <= 2_048)
                    .ok_or("Invalid Browser history URL")?;
                let parsed = reqwest::Url::parse(url).map_err(|_| "Invalid Browser history URL")?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err("Invalid Browser history URL");
                }
                let title = row["title"]
                    .as_str()
                    .filter(|title| title.len() <= 512)
                    .ok_or("Invalid Browser history title")?;
                let visited = row["visitedAt"]
                    .as_str()
                    .filter(|visited| visited.len() <= 64)
                    .ok_or("Invalid Browser history timestamp")?;
                Ok(json!({"url":url,"title":title,"visitedAt":visited}))
            })
            .collect::<Result<Vec<_>, &str>>()?;
        return encode(&json!(rows));
    }
    if !reply.is_object() {
        return Err("Invalid Browser diagnostic result".into());
    }
    encode(&reply)
}

fn char_prefix(text: &str, limit: usize) -> (&str, bool) {
    match text.char_indices().nth(limit) {
        Some((end, _)) => (&text[..end], true),
        None => (text, false),
    }
}

fn byte_prefix(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

struct Bounded {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let remaining = attachments::MAX_TEXT_BODY.saturating_sub(self.bytes.len());
        self.bytes
            .extend_from_slice(&bytes[..bytes.len().min(remaining)]);
        if bytes.len() > remaining {
            self.truncated = true;
            return Err(io::Error::other("Browser diagnostic output limit"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(value: &Value) -> Result<(String, bool), String> {
    let mut writer = Bounded {
        bytes: Vec::new(),
        truncated: false,
    };
    let encoded = serde_json::to_writer(&mut writer, value);
    if encoded.is_err() && !writer.truncated {
        return Err("Could not encode the Browser diagnostic result".into());
    }
    while std::str::from_utf8(&writer.bytes).is_err() {
        writer.bytes.pop();
    }
    Ok((
        String::from_utf8(writer.bytes).map_err(|_| "Invalid Browser output text")?,
        writer.truncated,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_network_and_page_agent_messages_remain_untrusted_text() {
        let profile = tempfile::tempdir().unwrap();
        for method in [
            "console_messages",
            "network_requests",
            "network_request",
            "page_agent_run",
            "page_agent_status",
            "page_agent_stop",
            "search_browser_history",
        ] {
            let rendered = output(
                profile.path(),
                method,
                None,
                json!({"success":true,"message":"Fixture result <script>untrusted</script>"}),
            )
            .unwrap();
            assert!(rendered.starts_with("Untrusted Browser "));
            assert!(rendered.contains("Fixture result <script>untrusted</script>"));
        }
        assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 0);
        let report = output(
            profile.path(),
            "page_agent_status",
            None,
            json!({"success":true,"tabId":7,"message":"PageAgent status: running."}),
        )
        .unwrap();
        assert!(report.contains("Tab [7]\nPageAgent status: running."));
    }

    #[test]
    fn diagnostic_text_is_bounded_without_splitting_unicode() {
        let profile = tempfile::tempdir().unwrap();
        let text = "😀".repeat(20_000);
        let output = output(
            profile.path(),
            "network_request",
            None,
            json!({"message":text}),
        )
        .unwrap();
        assert_eq!(output.matches('😀').count(), INLINE_CHARS);
        assert!(output.ends_with(TRUNCATED));
    }

    #[test]
    fn private_artifact_writes_preserve_messages_and_never_overwrite() {
        let profile = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for _ in 0..2 {
            let rendered = output(
                profile.path(),
                "console_messages",
                Some("console.txt".into()),
                json!({"message":"fixture console"}),
            )
            .unwrap();
            let first = rendered
                .lines()
                .next()
                .unwrap()
                .strip_prefix("Saved Browser output: ")
                .unwrap();
            let path = Path::new(first);
            assert!(path.starts_with(profile.path().join("browser-artifacts")));
            assert_eq!(path.file_name().unwrap(), "console.txt");
            assert!(std::fs::read_to_string(path)
                .unwrap()
                .contains("fixture console"));
            assert!(rendered.contains("fixture console"));
            paths.push(path.to_owned());
        }
        assert_ne!(paths[0], paths[1]);
    }

    #[test]
    fn oversized_artifacts_and_structured_reports_have_explicit_limits() {
        let profile = tempfile::tempdir().unwrap();
        let rendered = output(
            profile.path(),
            "page_agent_status",
            Some("status.txt".into()),
            json!({"status":"running","result":"é".repeat(attachments::MAX_TEXT_BODY)}),
        )
        .unwrap();
        let path = rendered
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Saved Browser output: ")
            .unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() <= attachments::MAX_TEXT_BODY);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.ends_with("Browser artifact truncated at its 1 MiB limit."));
        assert!(rendered.contains("Saved Browser output is truncated."));
    }

    #[test]
    fn history_only_exposes_valid_public_page_fields() {
        let profile = tempfile::tempdir().unwrap();
        let row = json!({"url":"https://fixture.example/page","title":"Fixture","visitedAt":"2026-12-12T00:00:00Z","private":"omitted"});
        let rendered =
            output(profile.path(), "search_browser_history", None, json!([row])).unwrap();
        assert!(rendered.contains("https://fixture.example/page"));
        assert!(!rendered.contains("omitted"));
        for reply in [
            json!({}),
            json!([{"url":"file:///secret","title":"x","visitedAt":"now"}]),
            json!([{"url":"https://user:secret@example.com","title":"x","visitedAt":"now"}]),
            json!([{"url":"https://fixture.example","title":1,"visitedAt":"now"}]),
        ] {
            assert!(output(profile.path(), "search_browser_history", None, reply).is_err());
        }
    }

    #[test]
    fn malformed_values_failure_flags_and_unsafe_filenames_do_not_write() {
        let profile = tempfile::tempdir().unwrap();
        for reply in [
            json!(null),
            json!([]),
            json!({"message":42}),
            json!({"success":"yes","message":"text"}),
            json!({"success":false,"message":"expired"}),
        ] {
            assert!(output(
                profile.path(),
                "network_request",
                Some("body.txt".into()),
                reply
            )
            .is_err());
        }
        for filename in ["../body.txt", "body/file.txt", "CON.txt", ""] {
            assert!(output(
                profile.path(),
                "network_request",
                Some(filename.into()),
                json!({"message":"body"})
            )
            .is_err());
        }
        assert!(output(profile.path(), "execute_javascript", None, json!({})).is_err());
        assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 0);
    }
}
