//! Separate foreign title provenance from local human citation authority.

use super::*;

fn title(kind: &str) -> Value {
    let source = if kind == "provider" {
        json!({"kind":"provider","provider":"session-title-all-prompts-llm","model":{"provider":"fixture","model":"fixture-text"}})
    } else {
        json!({"kind":kind})
    };
    json!({"type":"session/title","seq":100,"data":{"title":"Original title","messageSeqs":if kind=="user"{json!([])}else{json!([10,90])},"source":source}})
}
fn exported(kind: &str) -> Value {
    json!({"type":"session/title-inherited","seq":0,"ignorable":true,"data":inherited("parent-session",&title(kind)).unwrap()})
}
fn human(seq: u64) -> Value {
    json!({"type":"user/message","seq":seq,"data":{"source":{"kind":"user"},"content":[{"type":"text","text":"Child human text"}]}})
}

#[test]
fn inherited_titles_keep_original_source_meaning_without_creating_local_humans() {
    for kind in ["fallback", "provider", "user"] {
        let event = exported(kind);
        let mut state = State::replay(&[event.clone()]).unwrap();
        assert_eq!(state.latest.as_ref(), Some(&title(kind)["data"]));
        assert_eq!(state.title(), "Original title");
        assert_eq!(state.first_human_seq(), None);
        state.fold(&human(1)).unwrap();
        assert_eq!(state.first_human_seq(), Some(1));
        assert_eq!(state.latest.as_ref().unwrap()["source"]["kind"], kind);
        assert!(state
            .fallback(&Config::parse(&Config::defaults()).unwrap())
            .is_none());
        let invalid_local = json!({"type":"session/title","seq":101,"data":{"title":"False local citation","messageSeqs":[90],"source":{"kind":"fallback"}}});
        assert!(state.fold(&invalid_local).is_err());
        assert_eq!(state.title(), "Original title");
        if kind != "user" {
            let own = json!({"type":"session/title","seq":2,"data":{"title":"Own child title","messageSeqs":[1],"source":{"kind":"provider","provider":"session-title-all-prompts-llm"}}});
            state.fold(&own).unwrap();
            assert_eq!(state.latest.as_ref(), Some(&own["data"]));
        }
    }
}

#[test]
fn repeated_forks_keep_the_original_ancestor_citation_domain() {
    let original = title("provider");
    let first = inherited("original-parent", &original).unwrap();
    assert_eq!(
        first,
        json!({"parentSessionId":"original-parent","sourceEventSeq":100,"title":original["data"]})
    );
    let fork = json!({"type":"session/title-inherited","seq":2,"ignorable":true,"data":first});
    let second = inherited("immediate-parent", &fork).unwrap();
    assert_eq!(second, fork["data"]);
    assert_eq!(second["parentSessionId"], "original-parent");
    assert_eq!(second["sourceEventSeq"], 100);
    State::replay(&[
        json!({"type":"session/title-inherited","seq":0,"ignorable":true,"data":second}),
    ])
    .unwrap();
}

#[test]
fn invalid_foreign_title_metadata_is_rejected_without_trimming_or_local_repair() {
    let valid = exported("provider");
    let mut mutations = Vec::new();
    for (pointer, value) in [
        ("/data/parentSessionId", json!("")),
        ("/data/parentSessionId", json!("../parent")),
        ("/data/parentSessionId", json!("CON")),
        ("/data/parentSessionId", json!("LPT1")),
        ("/data/parentSessionId", json!("p".repeat(97))),
        ("/data/sourceEventSeq", json!(-1)),
        ("/data/sourceEventSeq", json!(100.5)),
        ("/data/sourceEventSeq", json!(MAX_SAFE_INTEGER + 1)),
        ("/data/title/title", json!(" Not normalized ")),
        ("/data/title/title", json!("")),
        ("/data/title/title", json!("Hidden\u{202e} direction")),
        ("/data/title/messageSeqs", json!([])),
        ("/data/title/messageSeqs", json!([90, 10])),
        ("/data/title/messageSeqs", json!([10, 10])),
        ("/data/title/messageSeqs", json!([100])),
        ("/data/title/messageSeqs", json!([-1])),
        ("/data/title/messageSeqs", json!([MAX_SAFE_INTEGER + 1])),
        ("/data/title/source/kind", json!("other")),
        ("/data/title/source/provider", json!("")),
        ("/data/title/source/model", json!(null)),
        ("/data/title/source/model", json!({"provider":"fixture"})),
        ("/data/title/source/model/provider", json!("")),
        ("/data/title/source/model/model", json!("")),
        ("/ignorable", json!(false)),
        ("/seq", json!(MAX_SAFE_INTEGER + 1)),
    ] {
        let mut event = valid.clone();
        *event.pointer_mut(pointer).unwrap() = value;
        mutations.push((pointer.to_owned(), event));
    }
    for (label, key, value) in [
        ("surface", "surfaceOp", json!("append")),
        ("extra provenance", "extra", json!("unexpected")),
    ] {
        let mut event = valid.clone();
        if key == "surfaceOp" {
            event[key] = value;
        } else {
            event["data"][key] = value;
        }
        mutations.push((label.into(), event));
    }
    let mut unknown_title = valid.clone();
    unknown_title["data"]["title"]["extra"] = json!(true);
    mutations.push(("extra title field".into(), unknown_title));
    let mut unknown_model = valid.clone();
    unknown_model["data"]["title"]["source"]["model"]["extra"] = json!(true);
    mutations.push(("extra model field".into(), unknown_model));
    for field in ["ignorable", "seq"] {
        let mut event = valid.clone();
        event.as_object_mut().unwrap().remove(field);
        mutations.push((format!("missing {field}"), event));
    }
    for (label, event) in mutations {
        assert!(State::replay(&[event.clone()]).is_err(), "{label}: {event}");
        assert!(
            inherited("next-parent", &event).is_err(),
            "export {label}: {event}"
        );
    }
    for source in [
        json!({"kind":"user","provider":"fake"}),
        json!({"kind":"fallback","model":{"provider":"fake","model":"fake"}}),
    ] {
        let mut event = exported("user");
        event["data"]["title"]["source"] = source;
        assert!(State::replay(&[event]).is_err());
    }
}

#[test]
fn title_export_refuses_unknown_events_and_invalid_parent_sources() {
    for parent in ["", "../parent", "CON", "LPT9"] {
        assert!(inherited(parent, &title("fallback")).is_err());
    }
    let mut event = title("fallback");
    event["type"] = json!("user/message");
    assert!(inherited("parent", &event).is_err());
    let mut event = title("fallback");
    event["data"]["messageSeqs"] = json!([100]);
    assert!(inherited("parent", &event).is_err());
    let mut event = title("fallback");
    event["surfaceOp"] = json!("append");
    assert!(inherited("parent", &event).is_err());
}

#[test]
fn ordinary_title_validation_still_requires_exact_local_human_citations() {
    let valid = json!({"type":"session/title","seq":1,"data":{"title":"Local title","messageSeqs":[0],"source":{"kind":"fallback"}}});
    for (pointer, value) in [
        ("/data/title", json!(" Local title ")),
        ("/data/messageSeqs", json!([])),
        ("/data/messageSeqs", json!([0, 0])),
        ("/data/messageSeqs", json!([1])),
        ("/data/messageSeqs", json!([999])),
        ("/data/source", json!({"kind":"user"})),
        (
            "/data/source",
            json!({"kind":"provider","provider":"","model":{"provider":"fixture","model":"text"}}),
        ),
    ] {
        let mut event = valid.clone();
        *event.pointer_mut(pointer).unwrap() = value;
        assert!(State::replay(&[human(0), event]).is_err(), "{pointer}");
    }
    State::replay(&[human(0), valid]).unwrap();
}
