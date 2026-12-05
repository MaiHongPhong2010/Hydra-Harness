//! Inject only the screenshot decision in the hidden, disposable annotation Ask fixture.
use super::{evaluate, controller, Pending, QuickSelection, ScreenshotPolicy, Tabs};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{Url, WebviewWindow};
use windows::Win32::Foundation::POINT;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Decision { Yes, No, Cancel }

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum InvalidSelection { Viewport, Rectangle }

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Action {
    Start { quick: bool },
    Poll { ticket: String, decision: Decision, invalid: Option<InvalidSelection> },
}

pub(crate) fn run(
    tabs: &mut Tabs,
    owner: &WebviewWindow,
    fixture: &Url,
    tab: u32,
    action: Action,
    policy: Option<ScreenshotPolicy>,
) -> Result<Value, String> {
    if std::env::var("HYDRA_DESKTOP_BROWSER_COOKIE_PHASE").as_deref() != Ok("annotation-ask")
        || !std::env::args().any(|arg| arg == "--smoke-browser-hidden")
        || owner.is_visible().map_err(|error| error.to_string())?
        || fixture.scheme() != "http" || fixture.host_str() != Some("127.0.0.1")
    {
        return Err("Annotation Ask decisions require the hidden fixture".into());
    }
    let page = &tabs.pages[tabs.index(tab)?];
    if page.agent_session.is_some() || tabs.active != Some(tab)
        || Url::parse(&page.view.url().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?.origin() != fixture.origin()
    {
        return Err("Annotation Ask requires its owned personal fixture tab".into());
    }
    tabs.require_manual(tab)?;
    tabs.cancel_stale_annotation();
    match action {
        Action::Start { quick } => {
            if !matches!(policy, Some(ScreenshotPolicy::Ask)) {
                return Err("The fixture requires the saved Ask screenshot preference".into());
            }
            tabs.clear_annotation();
            let session = tabs.bound_session().ok_or("Open the fixture conversation first")?.to_owned();
            let ticket = if quick {
                QuickSelection::capture(tabs, owner, tab, POINT { x: 26, y: 25 })?
                    .start(tabs, owner, ScreenshotPolicy::Ask)?
            } else {
                let pending = Pending::start(&tabs.pages[tabs.index(tab)?], &session, ScreenshotPolicy::Ask)?;
                let ticket = pending.ticket.clone();
                tabs.annotation = Some(pending);
                ticket
            };
            Ok(json!({ "ticket": ticket, "decisionSource": "injected" }))
        }
        Action::Poll { ticket, decision, invalid } => {
            let mut prompted = false;
            let result = if let Some(pending) = tabs.annotation.as_ref().filter(|pending| pending.ticket == ticket) {
                let page = &tabs.pages[tabs.index(tab)?];
                if let Some(invalid) = invalid {
                    let assignment = match invalid {
                        InvalidSelection::Viewport => "entry.selection.viewport.width += 5",
                        InvalidSelection::Rectangle => "entry.selection.rect.width = 0",
                    };
                    evaluate(&controller(page)?, pending.context, &format!(
                        "(() => {{ const entry = globalThis.hydraAnnotation; if (entry?.ready && entry.selection) {{ {assignment}; }} }})()"
                    ))?;
                }
                pending.poll_with_confirmation(page, || {
                    prompted = true;
                    match decision {
                        Decision::Yes => rfd::MessageDialogResult::Yes,
                        Decision::No => rfd::MessageDialogResult::No,
                        Decision::Cancel => rfd::MessageDialogResult::Cancel,
                    }
                })?
            } else { json!({ "pending": false }) };
            if result["pending"] != true { tabs.clear_annotation(); }
            Ok(json!({ "result": result, "prompted": prompted, "decisionSource": "injected" }))
        }
    }
}
