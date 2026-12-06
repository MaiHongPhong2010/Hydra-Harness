//! Grants camera and microphone only to the live frame covered by a site or Host decision.

use super::{
    Json, Reply, STATE, browser_for, http_url, json, navigation, publish_tabs, send, tab_argument,
};
use cef::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

const PERMISSION_OFFSET: u64 = 1 << 44;
const MAX_PENDING: usize = 32;
const REVOCATION_TIMEOUT_MS: i64 = 10_000;
type FrameKey = (i32, String);

#[derive(Eq, PartialEq)]
struct Source {
    frame: FrameKey,
    url: String,
    tab_url: String,
    document: u64,
    assigned: bool,
}

impl Source {
    fn capture(browser: &Browser, frame: &Frame) -> Option<Self> {
        if frame.is_valid() != 1 {
            return None;
        }
        let url = CefString::from(&frame.url()).to_string();
        http_url(&url)?;
        let tab_url = CefString::from(&browser.main_frame()?.url()).to_string();
        let frame = frame_key(browser, frame);
        STATE.with_borrow(|state| {
            let tab = state.tabs.get(&frame.0)?;
            (!state.closing).then_some(Self {
                assigned: state.agent_tab == Some(frame.0),
                document: tab.document_instance,
                frame,
                url,
                tab_url,
            })
        })
    }

    fn current(&self) -> bool {
        let Some((browser, frame)) = browser_for(self.frame.0).zip(current_frame(&self.frame))
        else {
            return false;
        };
        Self::capture(&browser, &frame).as_ref() == Some(self)
    }
}

struct Pending {
    source: Source,
    user: Option<UserView>,
    origin: String,
    permissions: u32,
    callback: MediaAccessCallback,
    saving: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct UserView {
    window: u64,
    revision: u64,
}

impl UserView {
    fn capture(tab: i32) -> Option<Self> {
        STATE.with_borrow(|state| {
            state.visible_user_tab(tab)?;
            Some(Self {
                window: state.panel_window?,
                revision: state.view_revision,
            })
        })
    }
}

impl Pending {
    fn current(&self) -> bool {
        self.source.current()
            && self
                .user
                .is_none_or(|view| UserView::capture(self.source.frame.0) == Some(view))
    }
}

struct Revocation {
    targets: BTreeMap<FrameKey, bool>,
    done: Reply,
}

#[derive(Default)]
struct Media {
    next: u64,
    sites: BTreeMap<String, bool>,
    pending: BTreeMap<u64, Pending>,
    granted: BTreeMap<FrameKey, String>,
    revocations: BTreeMap<u64, Revocation>,
}

thread_local! { static MEDIA: RefCell<Media> = RefCell::new(Media::default()); }

fn frame_key(browser: &Browser, frame: &Frame) -> FrameKey {
    (
        browser.identifier(),
        CefString::from(&frame.identifier()).to_string(),
    )
}

fn current_frame(key: &FrameKey) -> Option<Frame> {
    browser_for(key.0)?
        .frame_by_identifier(Some(&CefString::from(key.1.as_str())))
        .filter(|frame| frame.is_valid() == 1)
}

fn rule(origin: &str) -> Option<bool> {
    MEDIA.with_borrow(|state| state.sites.get(origin).copied())
}

fn devices() -> (u32, u32) {
    (
        MediaAccessPermissionTypes::DEVICE_VIDEO_CAPTURE.get_raw() as u32,
        MediaAccessPermissionTypes::DEVICE_AUDIO_CAPTURE.get_raw() as u32,
    )
}

pub(super) fn request(
    browser: &Browser,
    frame: &Frame,
    origin: &str,
    permissions: u32,
    callback: MediaAccessCallback,
) {
    let (camera, microphone) = devices();
    let Some(origin) = http_url(origin)
        .map(|url| url.origin().ascii_serialization())
        .filter(|_| permissions != 0 && permissions & !(camera | microphone) == 0)
    else {
        callback.cont(0);
        return;
    };
    let Some(source) = Source::capture(browser, frame).filter(|source| {
        http_url(&source.url).is_some_and(|url| url.origin().ascii_serialization() == origin)
    }) else {
        callback.cont(0);
        return;
    };
    let user = if source.assigned {
        None
    } else {
        UserView::capture(source.frame.0)
    };
    let pending = Pending {
        source,
        user,
        origin: origin.clone(),
        permissions,
        callback,
        saving: false,
    };
    match rule(&origin) {
        Some(allow) => resolve(pending, allow),
        None if (pending.source.assigned || user.is_some())
            && MEDIA.with_borrow(|state| state.pending.len() < MAX_PENDING) =>
        {
            let tab_id = pending.source.frame.0;
            let id = MEDIA.with_borrow_mut(|state| {
                state.next += 1;
                let id = PERMISSION_OFFSET + state.next;
                state.pending.insert(id, pending);
                id
            });
            if user.is_some() {
                publish_tabs();
            } else {
                send(
                    json!({"type":"agent","message":{"event":"browser:permission","id":id,"tabId":tab_id,
                    "request":{"kind":"media","origin":origin}}}),
                );
            }
        }
        None => resolve(pending, false),
    }
}

fn resolve(pending: Pending, allow: bool) {
    let granted = if allow && pending.current() && rule(&pending.origin) != Some(false) {
        MEDIA.with_borrow_mut(|state| state.granted.insert(pending.source.frame, pending.origin));
        pending.permissions
    } else {
        0
    };
    pending.callback.cont(granted);
}

pub(super) fn user_prompt(tab: i32) -> Option<Json> {
    MEDIA.with_borrow(|state| {
        let (&id, pending) = state.pending.iter().find(|(_, pending)| {
            pending.source.frame.0 == tab && pending.user.is_some() && pending.current()
        })?;
        let (camera, microphone) = devices();
        Some(json!({"id":id,"origin":pending.origin,"kind":"media","saving":pending.saving,
            "camera":pending.permissions & camera != 0,"microphone":pending.permissions & microphone != 0}))
    })
}

pub(super) fn permission(args: &Json) {
    if let Some(id) = args["id"].as_u64() {
        let _ = decide(id, args["choice"].as_str(), None);
    }
}

pub(super) fn respond_user(args: &Json) -> Result<Json, String> {
    let tab = tab_argument(args).ok_or("Expected the site's Browser tab")?;
    let window = args["windowKey"]
        .as_u64()
        .ok_or("Expected the site's Browser window")?;
    let id = args["dialogId"]
        .as_u64()
        .ok_or("Expected the media permission request")?;
    let choice = args["permissionDecision"].as_str();
    if !matches!(choice, Some("once" | "always" | "block" | "dismiss")) {
        return Err("Invalid media permission decision".into());
    }
    decide(id, choice, Some((tab, window))).map(|()| Json::Null)
}

fn decide(id: u64, choice: Option<&str>, user: Option<(i32, u64)>) -> Result<(), String> {
    let pending = MEDIA.with_borrow_mut(|state| {
        state.pending.get(&id).filter(|pending| {
            !pending.saving
                && pending
                    .user
                    .map(|view| (pending.source.frame.0, view.window))
                    == user
        })?;
        state.pending.remove(&id)
    });
    let Some(mut pending) = pending else {
        return Err("The media permission request is unavailable".into());
    };
    if matches!(choice, Some("always" | "block"))
        && pending.current()
        && rule(&pending.origin) != Some(false)
    {
        let tab_id = pending.source.frame.0;
        let mut value = json!({"id":id,"tabId":tab_id,"origin":pending.origin,"allow":choice == Some("always")});
        if let Some((_, window)) = user {
            value["windowKey"] = json!(window);
        }
        pending.saving = true;
        MEDIA.with_borrow_mut(|state| state.pending.insert(id, pending));
        send(json!({"type":"event","event":"hydra-desktop:cef-media-decision","value":value}));
    } else {
        resolve(pending, choice == Some("once"));
    }
    if user.is_some() {
        publish_tabs();
    }
    Ok(())
}

pub(super) fn committed(args: &Json) {
    let Some(id) = args["id"].as_u64() else {
        return;
    };
    let pending = MEDIA.with_borrow_mut(|state| {
        state.pending.get(&id).filter(|pending| pending.saving)?;
        state.pending.remove(&id)
    });
    if let Some(pending) = pending {
        let user = pending.user.is_some();
        let allowed = args["allow"] == true && rule(&pending.origin) == Some(true);
        resolve(pending, allowed);
        if user {
            publish_tabs();
        }
    }
}

fn cancel_matching(matches: impl Fn(&Pending) -> bool) {
    let cancelled = MEDIA.with_borrow_mut(|state| {
        let ids = state
            .pending
            .iter()
            .filter_map(|(id, pending)| matches(pending).then_some(*id))
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| state.pending.remove(&id).map(|pending| (id, pending)))
            .collect::<Vec<_>>()
    });
    let mut user_changed = false;
    for (id, pending) in cancelled {
        let user = pending.user.is_some();
        resolve(pending, false);
        if user {
            user_changed = true;
        } else {
            send(
                json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":id}}),
            );
        }
    }
    if user_changed {
        publish_tabs();
    }
}

pub(super) fn cancel_stale_user() {
    cancel_matching(|pending| pending.user.is_some() && !pending.current());
}

pub(super) fn cancel_tab(tab: Option<i32>) {
    cancel_matching(|pending| tab.is_none_or(|tab| pending.source.frame.0 == tab));
}

pub(super) fn replacing(browser: &Browser, frame: &Frame) {
    let key = frame_key(browser, frame);
    cancel_matching(|pending| {
        pending.source.frame == key || (frame.is_main() == 1 && pending.source.frame.0 == key.0)
    });
}

pub(super) fn changed(browser: &Browser, frame: &Frame) {
    let key = frame_key(browser, frame);
    replacing(browser, frame);
    MEDIA.with_borrow_mut(|state| {
        state.granted.remove(&key);
        for revocation in state.revocations.values_mut() {
            if let Some(replaced) = revocation.targets.get_mut(&key) {
                *replaced = true;
            }
        }
    });
}

pub(super) fn ended(browser: &Browser, frame: &Frame) {
    let key = frame_key(browser, frame);
    finish_targets(|target, replaced| *target == key && replaced);
}

pub(super) fn detached(browser: &Browser, frame: &Frame) {
    let key = frame_key(browser, frame);
    cancel_matching(|pending| pending.source.frame == key);
    MEDIA.with_borrow_mut(|state| state.granted.remove(&key));
    finish_targets(|target, _| *target == key);
}

pub(super) fn clear(tab: i32) {
    cancel_tab(Some(tab));
    MEDIA.with_borrow_mut(|state| state.granted.retain(|key, _| key.0 != tab));
    finish_targets(|target, _| target.0 == tab);
}

fn finish_targets(matches: impl Fn(&FrameKey, bool) -> bool) {
    let finished = MEDIA.with_borrow_mut(|state| {
        let ids = state
            .revocations
            .iter_mut()
            .filter_map(|(id, revocation)| {
                revocation
                    .targets
                    .retain(|key, replaced| !matches(key, *replaced));
                revocation.targets.is_empty().then_some(*id)
            })
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| state.revocations.remove(&id))
            .collect::<Vec<_>>()
    });
    for revocation in finished {
        (revocation.done)(Ok(Json::Null));
    }
}

pub(super) fn configure_sites(args: &Json, done: Reply) {
    let sites = args
        .as_object()
        .ok_or("Expected CEF media site rules")
        .and_then(|sites| {
            sites
                .iter()
                .map(|(origin, value)| match value.as_str() {
                    Some("allow") => Ok((origin.clone(), true)),
                    Some("block") => Ok((origin.clone(), false)),
                    _ => Err("Expected a CEF media site policy"),
                })
                .collect::<Result<BTreeMap<_, _>, _>>()
        });
    let sites = match sites {
        Ok(sites) => sites,
        Err(error) => {
            done(Err(error.into()));
            return;
        }
    };
    let blocked = sites
        .iter()
        .filter(|(_, allowed)| !**allowed)
        .map(|(origin, _)| origin.clone())
        .collect::<BTreeSet<_>>();
    let targets = MEDIA.with_borrow_mut(|state| {
        state.sites = sites;
        state
            .granted
            .iter()
            .filter(|(_, origin)| blocked.contains(*origin))
            .map(|(key, origin)| (key.clone(), origin.clone()))
            .collect::<Vec<_>>()
    });
    cancel_matching(|pending| blocked.contains(&pending.origin));
    let reloads = targets
        .into_iter()
        .filter_map(|(key, origin)| {
            let frame = current_frame(&key)?;
            let url = CefString::from(&frame.url());
            if !http_url(&url.to_string())
                .is_some_and(|url| url.origin().ascii_serialization() == origin)
            {
                return None;
            }
            let allowed = if frame.is_main() == 1 {
                !navigation::blocked_browse(key.0, &origin)
            } else {
                navigation::allow_embedded(key.0, &origin)
            };
            Some((
                key,
                frame,
                if allowed {
                    url
                } else {
                    CefString::from("about:blank")
                },
            ))
        })
        .collect::<Vec<_>>();
    if reloads.is_empty() {
        done(Ok(Json::Null));
        return;
    }
    let id = MEDIA.with_borrow_mut(|state| {
        state.next += 1;
        let id = state.next;
        state.revocations.insert(
            id,
            Revocation {
                targets: reloads
                    .iter()
                    .map(|(key, _, _)| (key.clone(), false))
                    .collect(),
                done,
            },
        );
        id
    });
    if post_delayed_task(
        ThreadId::UI,
        Some(&mut RevocationDeadline::new(id)),
        REVOCATION_TIMEOUT_MS,
    ) != 1
    {
        revoke_deadline(id);
        return;
    }
    for (_, frame, url) in reloads {
        frame.load_url(Some(&url));
    }
}

fn revoke_deadline(id: u64) {
    let revocation = MEDIA.with_borrow_mut(|state| state.revocations.remove(&id));
    if let Some(revocation) = revocation {
        (revocation.done)(Err(
            "CEF could not verify that the blocked media documents stopped capturing".into(),
        ));
    }
}

wrap_task! {
    struct RevocationDeadline { id: u64 }
    impl Task {
        fn execute(&self) { revoke_deadline(self.id); }
    }
}
