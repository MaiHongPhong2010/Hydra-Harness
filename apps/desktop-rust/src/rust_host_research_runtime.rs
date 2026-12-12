//! Serialize research admission and its durable charge on the delegation root.

use super::*;
use std::time::Duration;

fn ancestry_unavailable() -> String {
    "BUDGET_ANCESTRY_UNAVAILABLE: research admission requires complete delegation ancestry".into()
}

fn persistence_unconfirmed() -> String {
    "RESEARCH_BUDGET_PERSISTENCE_UNCONFIRMED: research admission could not be saved".into()
}

/// User forks and side conversations own their budgets even when they retain a parent reference.
fn delegation_root(
    session: &str,
    mut header: impl FnMut(&str) -> io::Result<Option<Header>>,
) -> Result<String, String> {
    let mut current = session.to_owned();
    let mut visited = HashSet::new();
    loop {
        if !valid_id(&current) || !visited.insert(current.clone()) {
            return Err(ancestry_unavailable());
        }
        let header = header(&current)
            .map_err(|_| ancestry_unavailable())?
            .ok_or_else(ancestry_unavailable)?;
        if header.id != current {
            return Err(ancestry_unavailable());
        }
        if header.origin.as_deref() != Some("subagent") {
            return Ok(current);
        }
        current = header.parent_session.ok_or_else(ancestry_unavailable)?;
    }
}

fn owned_events<'a>(header: &Header, events: &'a [Value]) -> Result<&'a [Value], String> {
    let seed = usize::try_from(header.seed_length()).map_err(|_| ancestry_unavailable())?;
    events.get(seed..).ok_or_else(ancestry_unavailable)
}

struct CapturedRoot {
    id: String,
    header: Header,
    events: Vec<Value>,
    writer: Arc<Mutex<Writer>>,
    attach: Option<SessionState>,
}

impl Chat {
    /// A committed attempt remains charged when the operation subsequently fails or is cancelled.
    pub(super) async fn research_charge(
        &self,
        session: &str,
        config: &crate::research::Config,
        tool: &str,
        arguments: &str,
    ) -> Result<Option<Duration>, String> {
        if !matches!(tool, "web_search" | "web_fetch") && !tool.starts_with("browser_") {
            return Ok(None);
        }
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Acquire) {
            return Err(persistence_unconfirmed());
        }
        let active: HashMap<_, _> = self
            .live
            .lock()
            .unwrap()
            .iter()
            .map(|(id, live)| {
                (
                    id.clone(),
                    (
                        live.seed().header(id.clone()),
                        live.activity
                            .as_ref()
                            .map(|activity| Arc::clone(&activity.writer)),
                    ),
                )
            })
            .collect();
        let deleting = self.deleting.lock().unwrap().clone();
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let invoking = session.to_owned();
        let captured = tokio::task::spawn_blocking(move || -> Result<CapturedRoot, String> {
            let _owner = owner;
            let store = Store::open(&profile).map_err(|_| ancestry_unavailable())?;
            let id = delegation_root(&invoking, |id| {
                if deleting.contains(id) {
                    return Ok(None);
                }
                if let Some((header, _)) = active.get(id) {
                    return Ok(Some(header.clone()));
                }
                Ok(store
                    .artifacts(Some(id))?
                    .pop()
                    .map(|artifact| artifact.header))
            })?;
            let artifact = store
                .artifacts(Some(&id))
                .map_err(|_| ancestry_unavailable())?
                .pop()
                .ok_or_else(ancestry_unavailable)?;
            let transcript = store
                .read_owned(&artifact)
                .map_err(|_| ancestry_unavailable())?;
            let writer =
                if let Some(writer) = active.get(&id).and_then(|(_, writer)| writer.as_ref()) {
                    Arc::clone(writer)
                } else {
                    Arc::new(Mutex::new(
                        store
                            .resume_writer(&artifact, &transcript)
                            .map_err(|_| persistence_unconfirmed())?,
                    ))
                };
            if writer.lock().unwrap().next_seq() != transcript.events.len() as u64 {
                return Err(persistence_unconfirmed());
            }
            let attach = if active.contains_key(&id) {
                None
            } else {
                Some(
                    SessionState::recover(&artifact.header, &transcript.events)
                        .map_err(|_| ancestry_unavailable())?,
                )
            };
            Ok(CapturedRoot {
                id,
                header: artifact.header,
                events: transcript.events,
                writer,
                attach,
            })
        })
        .await
        .map_err(|_| persistence_unconfirmed())??;
        let timestamp = now();
        let admission = crate::research::admit(
            config,
            session,
            tool,
            arguments,
            owned_events(&captured.header, &captured.events)?,
            timestamp,
        )?;
        if admission.data.is_null() {
            return Ok(admission.remaining);
        }
        if let Some(state) = captured.attach {
            self.attach(&captured.id, state);
        }
        self.commit_locked_with_time(
            &captured.id,
            &captured.writer,
            vec![row("research/charge", admission.data)],
            Some(timestamp),
            None,
        )
        .await
        .map_err(|_| persistence_unconfirmed())?;
        let remaining = admission.remaining.map(|remaining| {
            remaining.saturating_sub(Duration::from_millis(now().saturating_sub(timestamp)))
        });
        if remaining.is_some_and(|remaining| remaining.is_zero()) {
            return Err("RESEARCH_BUDGET_EXHAUSTED: research time budget exhausted".into());
        }
        Ok(remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(id: &str, parent: Option<&str>, origin: Option<&str>) -> Header {
        match parent {
            Some(parent) => Header::child(
                id.into(),
                "workspace".into(),
                1,
                parent.into(),
                None,
                1,
                0,
                origin.map(str::to_owned),
            ),
            None => Header::new(id.into(), "workspace".into(), 1),
        }
    }

    #[test]
    fn delegation_ancestry_stops_at_independent_forks_and_side_conversations() {
        let headers = HashMap::from([
            ("root", header("root", None, None)),
            ("child", header("child", Some("root"), Some("subagent"))),
            (
                "grandchild",
                header("grandchild", Some("child"), Some("subagent")),
            ),
            ("fork", header("fork", Some("root"), None)),
            ("side", header("side", Some("root"), Some("side"))),
            (
                "side-child",
                header("side-child", Some("side"), Some("subagent")),
            ),
        ]);
        for (session, expected) in [
            ("root", "root"),
            ("child", "root"),
            ("grandchild", "root"),
            ("fork", "fork"),
            ("side", "side"),
            ("side-child", "side"),
        ] {
            assert_eq!(
                delegation_root(session, |id| Ok(headers.get(id).cloned())).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn missing_cyclic_or_mismatched_delegation_headers_cannot_admit_research() {
        let cases = [
            HashMap::from([("child", header("child", Some("missing"), Some("subagent")))]),
            HashMap::from([("child", header("child", Some("child"), Some("subagent")))]),
            HashMap::from([("child", header("wrong-id", None, None))]),
        ];
        for headers in cases {
            assert!(delegation_root("child", |id| Ok(headers.get(id).cloned()))
                .unwrap_err()
                .starts_with("BUDGET_ANCESTRY_UNAVAILABLE"));
        }
        assert!(delegation_root("missing", |_| Ok(None)).is_err());
    }

    #[test]
    fn only_the_new_roots_owned_suffix_can_consume_its_budget() {
        let header = Header::child(
            "fork".into(),
            "workspace".into(),
            1,
            "parent".into(),
            None,
            0,
            2,
            None,
        );
        let events = vec![
            json!({"type":"research/charge","seq":0}),
            json!({"type":"user/message","seq":1}),
            json!({"type":"research/charge","seq":2}),
        ];
        assert_eq!(owned_events(&header, &events).unwrap(), &events[2..]);
        assert!(owned_events(&header, &events[..1]).is_err());
    }
}
