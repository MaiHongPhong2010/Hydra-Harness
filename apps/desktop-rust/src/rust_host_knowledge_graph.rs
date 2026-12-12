//! Bounded canonical knowledge paths, ranking, wikilinks and approved-note rendering.

use super::{failure, invalid, Error};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

const ROOT: &str = "Hydra Website Knowledge";
pub(super) const MARKER: &str = "Hydra Website Knowledge/Hydra MCP Vault Identity";
pub(super) const MAX_BYTES: usize = 64 * 1024;

#[derive(Serialize)]
pub(super) struct Note {
    pub path: String,
    pub markdown: String,
}
#[derive(Serialize)]
pub(super) struct Match {
    pub path: String,
    pub title: String,
    pub excerpt: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Related {
    pub path: String,
    pub title: String,
    pub source_path: String,
}

fn whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{000b}' | '\u{000c}' | '\r' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}
pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(whitespace)
}
fn compact(value: &str) -> String {
    value
        .split(whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
fn slice(value: &str, start: usize, end: usize) -> String {
    let units: Vec<_> = value
        .encode_utf16()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    String::from_utf16_lossy(&units)
}
fn title_text(value: &str) -> String {
    let mut title = String::new();
    let mut newline = false;
    for ch in value.chars() {
        if matches!(ch, '\r' | '\n') {
            if !newline {
                title.push(' ');
            }
            newline = true;
        } else {
            title.push(if matches!(ch, '[' | ']') { ' ' } else { ch });
            newline = false;
        }
    }
    slice(trim(&title), 0, 180)
}
pub(super) fn terms(query: &str) -> Result<Vec<String>, Error> {
    let normalized = trim(query).to_lowercase();
    let len = normalized.encode_utf16().count();
    if !(2..=160).contains(&len) {
        return Err(invalid());
    }
    static WORDS: OnceLock<Regex> = OnceLock::new();
    let regex = WORDS
        .get_or_init(|| Regex::new(r"[\p{L}\p{N}_-]+").expect("fixed knowledge terms expression"));
    let mut seen = HashSet::new();
    let words: Vec<_> = regex
        .find_iter(&normalized)
        .map(|hit| hit.as_str())
        .filter(|word| word.encode_utf16().count() > 1)
        .filter(|word| seen.insert((*word).to_owned()))
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return Err(invalid());
    }
    Ok(words)
}
pub(super) fn paths(values: &[String]) -> Result<Vec<String>, Error> {
    if values.is_empty() || values.len() > 32 {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for value in values {
        let segments: Vec<_> = value.split('/').collect();
        if value.is_empty()
            || trim(value) != value
            || value.contains(['\\', '\0'])
            || value.to_lowercase().ends_with(".md")
            || segments.len() < 2
            || segments[0] != ROOT
            || segments.iter().any(|part| matches!(*part, "" | "." | ".."))
        {
            return Err(invalid());
        }
        if seen.insert(value.clone()) {
            paths.push(value.clone());
        }
    }
    Ok(paths)
}
fn logical_search(filename: &str) -> Option<String> {
    let filename = filename.replace('\\', "/");
    if !filename.to_lowercase().ends_with(".md") {
        return None;
    }
    let path = filename.get(..filename.len() - 3)?;
    let path = paths(&[path.to_owned()]).ok()?.pop()?;
    (path != MARKER).then_some(path)
}

pub(super) fn rank(payload: Value, query: &str) -> Result<Vec<Match>, Error> {
    let terms = terms(query)?;
    let phrase = trim(query).to_lowercase();
    let mut seen = HashSet::new();
    let mut matches = Vec::new();
    for item in payload.as_array().ok_or_else(failure)? {
        let filename = item
            .get("filename")
            .and_then(Value::as_str)
            .ok_or_else(failure)?;
        let Some(path) = logical_search(filename) else {
            continue;
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        let title = path.rsplit('/').next().unwrap_or_default().to_owned();
        let raw = item
            .get("matches")
            .map(|value| value.to_string())
            .unwrap_or_default();
        let excerpt = slice(&compact(&raw), 0, 240);
        let lowered = format!("{filename} {excerpt}").to_lowercase();
        let lower_title = title.to_lowercase();
        let score = (
            usize::from(lowered.contains(&phrase)),
            terms
                .iter()
                .filter(|term| lowered.contains(term.as_str()))
                .count(),
            terms
                .iter()
                .filter(|term| lower_title.contains(term.as_str()))
                .count(),
            if path.contains("/Test Cases/") {
                2
            } else if path.contains("/Features/") {
                1
            } else {
                0
            },
        );
        matches.push((
            score,
            Match {
                path,
                title,
                excerpt,
            },
        ));
    }
    matches.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.path.cmp(&right.1.path))
    });
    Ok(matches
        .into_iter()
        .take(6)
        .map(|(_, value)| value)
        .collect())
}

fn excerpt(markdown: &str, terms: &[String]) -> String {
    let text = compact(markdown);
    let lowered = text.to_lowercase();
    let first = terms
        .iter()
        .filter_map(|term| {
            lowered
                .find(term)
                .map(|byte| lowered[..byte].encode_utf16().count())
        })
        .min();
    let start = first.unwrap_or(0).saturating_sub(180);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        slice(&text, start, start + 320),
        if start + 320 < text.encode_utf16().count() {
            "…"
        } else {
            ""
        }
    )
}
fn normalized_join(base: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').collect();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}
fn link_path(note: &Note, target: &str) -> Option<String> {
    let target = trim(target.split('#').next().unwrap_or_default());
    let target = if target.to_lowercase().ends_with(".md") {
        &target[..target.len() - 3]
    } else {
        target
    };
    if target.is_empty() || target.starts_with('/') {
        return None;
    }
    let directory = note.path.rsplit_once('/')?.0;
    let path = if target.starts_with(&format!("{ROOT}/")) {
        target.to_owned()
    } else {
        static COLLECTION: OnceLock<Regex> = OnceLock::new();
        let collection = COLLECTION
            .get_or_init(|| {
                Regex::new(r"(?m)^type:\s+(?:uat-feature|uat-test-case)\s*$")
                    .expect("fixed knowledge collection expression")
            })
            .is_match(&note.markdown);
        let base = if !target.starts_with("./")
            && !target.starts_with("../")
            && target.contains('/')
            && collection
        {
            directory.rsplit_once('/')?.0
        } else {
            directory
        };
        normalized_join(base, target)?
    };
    paths(&[path]).ok()?.pop()
}
pub(super) fn recall(
    mut matches: Vec<Match>,
    seeds: &[Note],
    query: &str,
) -> Result<(Vec<Match>, Vec<Related>), Error> {
    let terms = terms(query)?;
    let by_path: HashMap<_, _> = seeds.iter().map(|note| (&note.path, note)).collect();
    for found in &mut matches {
        if let Some(note) = by_path.get(&found.path) {
            found.excerpt = excerpt(&note.markdown, &terms);
        }
    }
    let mut seen: HashSet<String> = matches
        .iter()
        .map(|found| found.path.clone())
        .chain(seeds.iter().map(|note| note.path.clone()))
        .collect();
    let mut related = Vec::new();
    static LINKS: OnceLock<Regex> = OnceLock::new();
    let links = LINKS.get_or_init(|| {
        Regex::new(r"\[\[([^\]\n]+)\]\]").expect("fixed knowledge wikilink expression")
    });
    for note in seeds {
        for capture in links.captures_iter(&note.markdown) {
            let body = capture.get(1).expect("wikilink body exists").as_str();
            let mut parts = body.splitn(3, '|');
            let target = parts.next().unwrap_or_default();
            let alias = parts.next().map(trim).filter(|alias| !alias.is_empty());
            let Some(path) = link_path(note, target) else {
                continue;
            };
            if path == MARKER || !seen.insert(path.clone()) {
                continue;
            }
            let title = alias
                .map(str::to_owned)
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or_default().into());
            related.push(Related {
                path,
                title,
                source_path: note.path.clone(),
            });
            if related.len() == 32 {
                return Ok((matches, related));
            }
        }
    }
    Ok((matches, related))
}

pub(super) fn validate_approved(title: &str, content: &str, evidence: &str) -> Result<(), Error> {
    if title_text(title).is_empty() || trim(content).is_empty() || trim(evidence).is_empty() {
        return Err(invalid());
    }
    Ok(())
}
pub(super) fn approved(title: &str, content: &str, evidence: &str) -> Result<Note, Error> {
    validate_approved(title, content, evidence)?;
    let title = title_text(title);
    let content = trim(content);
    let evidence = trim(evidence);
    let hash = Sha256::digest(format!("{title}\n{content}\n{evidence}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let now = time::OffsetDateTime::now_utc();
    let timestamp = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.nanosecond() / 1_000_000
    );
    let markdown=format!("---\ntype: approved-test-knowledge\nprovenance: user-approved-agent-proposal\napproved_at: {}\n---\n\n# {title}\n\n## Evidence\n\n{evidence}\n\n## Approved knowledge\n\n{content}\n",serde_json::to_string(&timestamp).map_err(|_|failure())?);
    if markdown.len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(Note {
        path: format!("{ROOT}/Approved Knowledge/approved-{}", &hash[..16]),
        markdown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn exact_paths_deduplicate_but_refuse_traversal_extensions_and_unbounded_batches() {
        let path = format!("{ROOT}/Feature");
        assert_eq!(paths(&[path.clone(), path.clone()]).unwrap(), [path]);
        for path in [
            "Elsewhere/Feature",
            "Hydra Website Knowledge/../secret",
            "Hydra Website Knowledge/a.md",
            "Hydra Website Knowledge/a\\b",
        ] {
            assert!(paths(&[path.into()]).is_err());
        }
        assert!(paths(&vec![format!("{ROOT}/Note"); 33]).is_err());
    }
    #[test]
    fn ranked_seed_links_are_one_hop_confined_and_marker_free() {
        let matches=rank(json!([
            {"filename":"Hydra Website Knowledge/Imported/Features/Login.md","matches":[{"context":"Login"}]},
            {"filename":"Hydra Website Knowledge/Imported/Test Cases/Login.md","matches":[{"context":"Login"}]},
            {"filename":"Elsewhere/Login.md","matches":[]}
        ]),"Login").unwrap();
        assert!(matches[0].path.contains("/Test Cases/"));
        let seeds=[Note{path:matches[0].path.clone(),markdown:"type: uat-test-case\n# Login\n[[Features/Login|Feature]] [[../../../../secret]] [[Hydra Website Knowledge/Hydra MCP Vault Identity]]".into()}];
        let (_, related) = recall(matches, &seeds, "Login").unwrap();
        assert!(related.is_empty());
        let (_, related) = recall(Vec::new(), &seeds, "Login").unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(
            related[0].path,
            "Hydra Website Knowledge/Imported/Features/Login"
        );
        assert_eq!(related[0].title, "Feature");
    }
    #[test]
    fn approved_paths_are_content_addressed_and_output_is_bounded() {
        let first = approved(" [Login]\r\ncase ", " Content ", " User and source ").unwrap();
        let same = approved("Login  case", "Content", "User and source").unwrap();
        assert_eq!(first.path, same.path);
        assert!(first.markdown.ends_with("\nContent\n"));
        assert!(approved("Title", &"x".repeat(MAX_BYTES), "User").is_err());
    }
}
