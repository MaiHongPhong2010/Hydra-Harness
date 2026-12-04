//! Applies the Browser profile's location and notification decisions.

use super::{Json, STATE, browser_for, http_url, json, navigation, send};
use cef::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

const REQUEST_OFFSET: u64 = 1 << 45;
const MAX_PROMPTS: usize = 32;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Permission {
    Location,
    Notifications,
}

impl Permission {
    const ALL: [Self; 2] = [Self::Location, Self::Notifications];

    fn key(self) -> &'static str {
        match self {
            Self::Location => "geolocation",
            Self::Notifications => "notifications",
        }
    }

    fn mask(self) -> u32 {
        match self {
            Self::Location => PermissionRequestTypes::GEOLOCATION.get_raw() as u32,
            Self::Notifications => PermissionRequestTypes::NOTIFICATIONS.get_raw() as u32,
        }
    }

    fn content_type(self) -> ContentSettingTypes {
        match self {
            Self::Location => ContentSettingTypes::GEOLOCATION,
            Self::Notifications => ContentSettingTypes::NOTIFICATIONS,
        }
    }

    fn configure(self, context: &RequestContext, origin: &str, allow: Option<bool>) {
        let origin = CefString::from(origin);
        let origin = Some(&origin);
        let setting = match allow {
            Some(true) => ContentSettingValues::ALLOW,
            Some(false) => ContentSettingValues::BLOCK,
            None => ContentSettingValues::DEFAULT,
        };
        context.set_content_setting(origin, origin, self.content_type(), setting);
        let options = ContentSettingTypes::GEOLOCATION_WITH_OPTIONS;
        // The profile can expose scoped values in both Chromium geolocation setting formats.
        if self == Self::Location
            && context
                .website_setting(origin, origin, options)
                .is_some_and(|value| value.get_type() == ValueType::DICTIONARY)
        {
            let mut value = allow.and_then(|_| {
                let option = setting.get_raw() as i32;
                let data = CefString::from(
                    json!({"precise":option,"approximate":option})
                        .to_string()
                        .as_str(),
                );
                parse_json(Some(&data), JsonParserOptions::RFC)
            });
            context.set_website_setting(origin, origin, options, value.as_mut());
        }
    }
}

struct Pending {
    tab: i32,
    document: u64,
    url: String,
    origin: String,
    kind: Permission,
    callback: PermissionPromptCallback,
    saving: bool,
}

impl Pending {
    fn current(&self) -> bool {
        document(self.tab) == Some(self.document)
            && browser_for(self.tab)
                .and_then(|browser| browser.main_frame())
                .is_some_and(|frame| CefString::from(&frame.url()).to_string() == self.url)
            && !navigation::browse_blocked(&self.origin)
    }
}

type Rules = BTreeMap<(Permission, String), bool>;

#[derive(Default)]
struct Settings {
    rules: Rules,
    prepared: BTreeSet<String>,
    pending: BTreeMap<u64, Pending>,
}

thread_local! { static SETTINGS: RefCell<Settings> = RefCell::new(Settings::default()); }

fn document(tab: i32) -> Option<u64> {
    STATE.with_borrow(|state| {
        if state.closing || state.agent_tab != Some(tab) {
            return None;
        }
        Some(state.tabs.get(&tab)?.document_instance)
    })
}

fn decode_rules(args: &Json) -> Result<Rules, String> {
    let mut rules = Rules::new();
    for kind in Permission::ALL {
        let Some(entries) = args[kind.key()].as_object() else {
            return Err("Expected site permission rules".into());
        };
        for (origin, value) in entries {
            if !http_url(origin).is_some_and(|url| url.origin().ascii_serialization() == *origin) {
                return Err("Expected a canonical site permission origin".into());
            }
            let allow = match value.as_str() {
                Some("allow") => true,
                Some("block") => false,
                _ => return Err("Invalid site permission decision".into()),
            };
            rules.insert((kind, origin.clone()), allow);
        }
    }
    Ok(rules)
}

pub(super) fn configure(args: &Json) -> Result<(), String> {
    let rules = decode_rules(args)?;
    let context = request_context_get_global_context().ok_or("The CEF profile is unavailable")?;
    let changes = SETTINGS.with_borrow_mut(|state| {
        let previous = std::mem::replace(&mut state.rules, rules);
        previous
            .keys()
            .chain(state.rules.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|key| {
                let updated = state.rules.get(key);
                (previous.get(key) != updated).then(|| (key.clone(), updated.copied()))
            })
            .collect::<Vec<_>>()
    });
    cancel(|pending| {
        changes
            .iter()
            .any(|((kind, origin), _)| *kind == pending.kind && *origin == pending.origin)
    });
    for ((kind, origin), decision) in changes {
        kind.configure(&context, &origin, decision);
    }
    Ok(())
}

pub(super) fn prepare(origin: &str) {
    if !SETTINGS.with_borrow_mut(|state| state.prepared.insert(origin.to_owned())) {
        return;
    }
    let Some(context) = request_context_get_global_context() else {
        return;
    };
    for kind in Permission::ALL {
        let decision =
            SETTINGS.with_borrow(|state| state.rules.get(&(kind, origin.to_owned())).copied());
        kind.configure(&context, origin, decision);
    }
}

pub(super) fn request(
    browser: &Browser,
    prompt: u64,
    origin: &str,
    mask: u32,
    callback: PermissionPromptCallback,
) {
    let source = || {
        let kind = Permission::ALL
            .into_iter()
            .find(|kind| kind.mask() == mask)?;
        let tab = browser.identifier();
        let document = document(tab)?;
        let url = CefString::from(&browser.main_frame()?.url()).to_string();
        let origin = http_url(origin)?.origin().ascii_serialization();
        if http_url(&url)?.origin().ascii_serialization() != origin
            || navigation::browse_blocked(&origin)
        {
            return None;
        }
        Some((kind, tab, document, url, origin))
    };
    let Some((kind, tab, document, url, origin)) = source() else {
        callback.cont(PermissionRequestResult::DISMISS);
        return;
    };
    let decision = SETTINGS.with_borrow(|state| state.rules.get(&(kind, origin.clone())).copied());
    if let Some(allow) = decision {
        callback.cont(if allow {
            PermissionRequestResult::ACCEPT
        } else {
            PermissionRequestResult::DENY
        });
    } else if SETTINGS.with_borrow(|state| state.pending.len() >= MAX_PROMPTS) {
        callback.cont(PermissionRequestResult::DISMISS);
    } else {
        let id = REQUEST_OFFSET + prompt;
        send(
            json!({"type":"agent","message":{"event":"browser:permission","id":id,"tabId":tab,
              "request":{"kind":kind.key(),"origin":origin,"scope":"site"}}}),
        );
        SETTINGS.with_borrow_mut(|state| {
            state.pending.insert(
                id,
                Pending {
                    tab,
                    document,
                    url,
                    origin,
                    kind,
                    callback,
                    saving: false,
                },
            )
        });
    }
}

pub(super) fn permission(args: &Json) {
    let Some(id) = args["id"].as_u64() else {
        return;
    };
    let pending = SETTINGS.with_borrow_mut(|state| {
        state.pending.get(&id).filter(|pending| !pending.saving)?;
        state.pending.remove(&id)
    });
    let Some(mut pending) = pending else {
        return;
    };
    let decision = match args["choice"].as_str() {
        Some("always") => Some(true),
        Some("block") => Some(false),
        _ => None,
    };
    if let Some(allow) = decision.filter(|_| pending.current()) {
        let value = json!({"id":id,"tabId":pending.tab,"origin":pending.origin,"kind":pending.kind.key(),"allow":allow});
        pending.saving = true;
        SETTINGS.with_borrow_mut(|state| state.pending.insert(id, pending));
        send(
            json!({"type":"event","event":"hydra-desktop:cef-site-permission-decision","value":value}),
        );
    } else {
        pending.callback.cont(PermissionRequestResult::DISMISS);
    }
}

pub(super) fn committed(args: &Json) {
    let Some(id) = args["id"].as_u64() else {
        return;
    };
    let pending = SETTINGS.with_borrow_mut(|state| {
        state.pending.get(&id).filter(|pending| pending.saving)?;
        state.pending.remove(&id)
    });
    let Some(pending) = pending else {
        return;
    };
    if let Some(allow) = args["accepted"].as_bool().filter(|_| pending.current()) {
        SETTINGS.with_borrow_mut(|state| state.rules.insert((pending.kind, pending.origin), allow));
        pending.callback.cont(if allow {
            PermissionRequestResult::ACCEPT
        } else {
            PermissionRequestResult::DENY
        });
    } else {
        pending.callback.cont(PermissionRequestResult::DISMISS);
    }
}

pub(super) fn dismissed(prompt: u64) {
    let id = REQUEST_OFFSET + prompt;
    if SETTINGS
        .with_borrow_mut(|state| state.pending.remove(&id))
        .is_some()
    {
        send(json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":id}}));
    }
}

pub(super) fn cancel_tab(tab: Option<i32>) {
    cancel(|pending| tab.is_none_or(|tab| tab == pending.tab));
}

fn cancel(matches: impl Fn(&Pending) -> bool) {
    let cancelled = SETTINGS.with_borrow_mut(|state| {
        let ids = state
            .pending
            .iter()
            .filter_map(|(id, pending)| matches(pending).then_some(*id))
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| Some((id, state.pending.remove(&id)?)))
            .collect::<Vec<_>>()
    });
    for (id, pending) in cancelled {
        pending.callback.cont(PermissionRequestResult::DISMISS);
        send(json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":id}}));
    }
}
