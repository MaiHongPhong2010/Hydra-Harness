//! Applies the Browser profile's location and notification decisions.

use super::{
    Json, STATE, browser_for, http_url, json, navigation, publish_tabs, send, tab_argument,
};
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
    owner: Owner,
    origin: String,
    kind: Permission,
    callback: PermissionPromptCallback,
    saving: bool,
}

enum Owner {
    Agent { document: u64, url: String },
    User(UserScope),
}

#[derive(Eq, PartialEq)]
struct UserScope {
    window: u64,
    view: u64,
    document: u64,
    url: String,
}

impl UserScope {
    fn capture(tab: i32, url: String) -> Option<Self> {
        STATE.with_borrow(|state| {
            let page = state.visible_user_tab(tab)?;
            Some(Self {
                window: state.panel_window?,
                view: state.view_revision,
                document: page.document_instance,
                url,
            })
        })
    }
}

impl Pending {
    fn current(&self) -> bool {
        if navigation::browse_blocked(&self.origin) {
            return false;
        }
        let Some(url) = browser_for(self.tab)
            .and_then(|browser| browser.main_frame())
            .map(|frame| CefString::from(&frame.url()).to_string())
        else {
            return false;
        };
        match &self.owner {
            Owner::Agent {
                document: expected,
                url: source,
            } => document(self.tab) == Some(*expected) && url == *source,
            Owner::User(source) => UserScope::capture(self.tab, url).as_ref() == Some(source),
        }
    }

    fn user_window(&self) -> Option<u64> {
        match &self.owner {
            Owner::Agent { .. } => None,
            Owner::User(scope) => Some(scope.window),
        }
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

/// Private smoke evidence; never requests Windows access or changes a CEF setting.
pub(super) fn smoke_diagnostics(args: &Json) -> Result<Json, String> {
    let origin = args["origin"].as_str().ok_or("Expected a site origin")?;
    if !http_url(origin).is_some_and(|url| url.origin().ascii_serialization() == origin) {
        return Err("Expected a canonical site origin".into());
    }
    let context = request_context_get_global_context().ok_or("The CEF profile is unavailable")?;
    let cef_origin = CefString::from(origin);
    let scoped = Some(&cef_origin);
    let options = context.website_setting(scoped, scoped, ContentSettingTypes::GEOLOCATION_WITH_OPTIONS)
        .map(|mut value| {
            let encoded = CefString::from(&write_json(Some(&mut value), JsonWriterOptions::DEFAULT)).to_string();
            serde_json::from_str::<Json>(&encoded).unwrap_or_else(|_| json!({"invalidJson": encoded}))
        });
    let system = std::thread::spawn(smoke_system_location).join()
        .unwrap_or_else(|_| json!({"error":"Location capability diagnostic thread failed"}));
    Ok(json!({"origin":origin,
        "chromium":format!("{}.{}.{}.{}", sys::CHROME_VERSION_MAJOR, sys::CHROME_VERSION_MINOR,
            sys::CHROME_VERSION_BUILD, sys::CHROME_VERSION_PATCH),
        "geolocation":context.content_setting(scoped, scoped, ContentSettingTypes::GEOLOCATION).get_raw(),
        "geolocationWithOptions":options,
        "notifications":context.content_setting(scoped, scoped, ContentSettingTypes::NOTIFICATIONS).get_raw(),
        "systemLocation":system}))
}

fn smoke_system_location() -> Json {
    use windows::{
        Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus},
        Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize},
        core::HSTRING,
    };
    // Chromium's pinned Windows source queries this capability on a COM STA worker.
    if let Err(error) = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) } {
        return json!({"error":"RoInitialize", "hresult":error.code().0});
    }
    let result = (|| {
        let capability = AppCapability::Create(&HSTRING::from("location"))
            .map_err(|error| json!({"error":"AppCapability.Create", "hresult":error.code().0}))?;
        let status = capability.CheckAccess()
            .map_err(|error| json!({"error":"AppCapability.CheckAccess", "hresult":error.code().0}))?;
        let name = match status {
            AppCapabilityAccessStatus::Allowed => "allowed",
            AppCapabilityAccessStatus::UserPromptRequired => "not-determined",
            AppCapabilityAccessStatus::DeniedBySystem => "denied-by-system",
            AppCapabilityAccessStatus::DeniedByUser => "denied-by-user",
            AppCapabilityAccessStatus::NotDeclaredByApp => "not-declared-by-app",
            _ => return Err(json!({"error":"Unknown AppCapability status", "value":status.0})),
        };
        Ok(json!({"status":name, "value":status.0}))
    })();
    unsafe { RoUninitialize() };
    result.unwrap_or_else(|error| error)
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
        let url = CefString::from(&browser.main_frame()?.url()).to_string();
        let origin = http_url(origin)?.origin().ascii_serialization();
        if http_url(&url)?.origin().ascii_serialization() != origin
            || navigation::browse_blocked(&origin)
        {
            return None;
        }
        let owner = if let Some(document) = document(tab) {
            Owner::Agent { document, url }
        } else {
            Owner::User(UserScope::capture(tab, url)?)
        };
        Some((kind, tab, owner, origin))
    };
    let Some((kind, tab, owner, origin)) = source() else {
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
        let agent = matches!(owner, Owner::Agent { .. });
        SETTINGS.with_borrow_mut(|state| {
            state.pending.insert(
                id,
                Pending {
                    tab,
                    owner,
                    origin: origin.clone(),
                    kind,
                    callback,
                    saving: false,
                },
            )
        });
        if agent {
            send(
                json!({"type":"agent","message":{"event":"browser:permission","id":id,"tabId":tab,
                  "request":{"kind":kind.key(),"origin":origin,"scope":"site"}}}),
            );
        } else {
            publish_tabs();
        }
    }
}

pub(super) fn user_prompt(tab: i32) -> Option<Json> {
    SETTINGS.with_borrow(|state| {
        let (&id, pending) = state.pending.iter().find(|(_, pending)| {
            pending.tab == tab && pending.user_window().is_some() && pending.current()
        })?;
        Some(json!({"id":id,"origin":pending.origin,"kind":pending.kind.key(),"saving":pending.saving}))
    })
}

pub(super) fn permission(args: &Json) {
    if let Some(id) = args["id"].as_u64() {
        let _ = resolve(id, args["choice"].as_str(), None);
    }
}

pub(super) fn respond_user(args: &Json) -> Result<Json, String> {
    let tab = tab_argument(args).ok_or("Expected the site's Browser tab")?;
    let window = args["windowKey"]
        .as_u64()
        .ok_or("Expected the site's Browser window")?;
    let id = args["dialogId"]
        .as_u64()
        .ok_or("Expected the site permission request")?;
    let choice = args["permissionDecision"].as_str();
    if !matches!(choice, Some("always" | "block" | "dismiss")) {
        return Err("Invalid site permission decision".into());
    }
    resolve(id, choice, Some((tab, window))).map(|()| Json::Null)
}

fn resolve(id: u64, choice: Option<&str>, user: Option<(i32, u64)>) -> Result<(), String> {
    let pending = SETTINGS.with_borrow_mut(|state| {
        state.pending.get(&id).filter(|pending| {
            !pending.saving && pending.user_window().map(|window| (pending.tab, window)) == user
        })?;
        state.pending.remove(&id)
    });
    let Some(mut pending) = pending else {
        return Err("The site permission request is unavailable".into());
    };
    let decision = match choice {
        Some("always") => Some(true),
        Some("block") => Some(false),
        _ => None,
    };
    let window = pending.user_window();
    if let Some(allow) = decision.filter(|_| pending.current()) {
        let mut value = json!({"id":id,"tabId":pending.tab,"origin":pending.origin,"kind":pending.kind.key(),"allow":allow});
        if let Some(window) = window {
            value["windowKey"] = json!(window);
        }
        pending.saving = true;
        SETTINGS.with_borrow_mut(|state| state.pending.insert(id, pending));
        send(
            json!({"type":"event","event":"hydra-desktop:cef-site-permission-decision","value":value}),
        );
    } else {
        pending.callback.cont(PermissionRequestResult::DISMISS);
    }
    if window.is_some() {
        publish_tabs();
    }
    Ok(())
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
    let user = pending.user_window().is_some();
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
    if user {
        publish_tabs();
    }
}

pub(super) fn dismissed(prompt: u64) {
    let id = REQUEST_OFFSET + prompt;
    if let Some(pending) = SETTINGS.with_borrow_mut(|state| state.pending.remove(&id)) {
        notify_cancelled(id, &pending);
    }
}

pub(super) fn cancel_tab(tab: Option<i32>) {
    cancel(|pending| tab.is_none_or(|tab| tab == pending.tab));
}

pub(super) fn cancel_stale_user() {
    cancel(|pending| pending.user_window().is_some() && !pending.current());
}

fn notify_cancelled(id: u64, pending: &Pending) {
    if pending.user_window().is_some() {
        publish_tabs();
    } else {
        send(json!({"type":"agent","message":{"event":"browser:permission-cancelled","id":id}}));
    }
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
        notify_cancelled(id, &pending);
    }
}
