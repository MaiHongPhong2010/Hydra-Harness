use super::{CefString, CefStringList, Json, RECT, Reply, STATE, cdp, frame, http_url, json, navigation, page_controls, strings_from_cef_list, tab_argument};
use base64::{Engine, engine::general_purpose::STANDARD};
use cef::{Browser, ImplBrowser, ImplFrame};
use std::{collections::hash_map::RandomState, hash::BuildHasher};
use windows_sys::Win32::UI::{
    HiDpi::GetDpiForWindow,
    WindowsAndMessaging::{GetClientRect, IsWindowVisible},
};

const MAX_EDGE: u32 = 2_000;
const MAX_BYTES: usize = 3_500_000;
const MAX_BASE64: usize = MAX_BYTES.div_ceil(3) * 4;
thread_local! { static PIXEL_HASHER: RandomState = RandomState::new(); }

#[derive(Clone, Copy)]
enum CaptureScope {
    Visible,
    AgentVisible,
    Assigned(u64),
}

impl CaptureScope {
    fn changed(self) -> String {
        match self {
            Self::Visible | Self::AgentVisible => "The visible Browser tab or document changed during capture",
            Self::Assigned(_) => "The assigned Browser tab, document, or viewport changed during capture",
        }.into()
    }
}

#[derive(PartialEq)]
struct PageView {
    document: u64,
    visible_revision: Option<u64>,
    frame_revision: Option<u64>,
    url: String,
    dpi: u32,
    zoom: f64,
    width: i32,
    height: i32,
}

struct CapturePlan {
    params: Json,
    viewport: Json,
    rect: [f64; 4],
}

pub(super) struct VisualCapture {
    token: u64,
    view: PageView,
    plan: CapturePlan,
    width: f64,
    height: f64,
    pixels: u64,
}

impl VisualCapture {
    fn viewport_point(&self, x: &Json, y: &Json) -> Result<frame::Point, String> {
        let x = x.as_f64().filter(|x| (0.0..self.width).contains(x));
        let y = y.as_f64().filter(|y| (0.0..self.height).contains(y));
        let Some((x, y)) = x.zip(y) else {
            return Err("The Browser point is outside the screenshot".into());
        };
        let [left, top, width, height] = self.plan.rect;
        let viewport = &self.plan.viewport;
        let read = |key: &str| viewport[key].as_f64().ok_or("CEF did not return screenshot viewport geometry");
        let x = left + width * x / self.width - read("pageX")?;
        let y = top + height * y / self.height - read("pageY")?;
        if !(0.0..read("clientWidth")?).contains(&x) || !(0.0..read("clientHeight")?).contains(&y) {
            return Err("The screenshot point is outside the current viewport. Scroll it into view and capture it again.".into());
        }
        let scale = read("scale")?;
        Ok(frame::Point { x: x * scale, y: y * scale })
    }

    fn confirm(self, tab: i32, done: Reply) {
        let scope = CaptureScope::Assigned(self.view.document);
        cdp(tab, "Page.getLayoutMetrics", json!({}), Box::new(move |reply| {
            if page_view(tab, scope).as_ref() != Ok(&self.view)
                || !reply.is_ok_and(|metrics| metrics["cssVisualViewport"] == self.plan.viewport) {
                done(Err("The Browser viewport changed. Take a new screenshot before using image coordinates.".into()));
                return;
            }
            cdp(tab, "Page.captureScreenshot", self.plan.params, Box::new(move |reply| {
                if page_view(tab, scope).as_ref() != Ok(&self.view)
                    || reply.ok().and_then(|value| pixel_fingerprint(&value)) != Some(self.pixels) {
                    done(Err("The Browser image changed. Take a new screenshot before using image coordinates.".into()));
                    return;
                }
                done(Ok(Json::Null));
            }));
        }));
    }
}

fn pixel_fingerprint(pixels: &Json) -> Option<u64> {
    let data = pixels["data"].as_str().filter(|data| data.len() <= MAX_BASE64)?;
    Some(PIXEL_HASHER.with(|hasher| hasher.hash_one(data)))
}

pub(super) fn frames_changed(id: i32) {
    STATE.with_borrow_mut(|state| {
        if let Some(tab) = state.tabs.get_mut(&id) {
            tab.capture_frame_revision = tab.capture_frame_revision.wrapping_add(1);
        }
    });
}

fn authorize_capture_frames(browser: &Browser) -> Result<(), String> {
    let mut identifiers = CefStringList::new();
    browser.frame_identifiers(Some(&mut identifiers));
    let frames = strings_from_cef_list(Some(&mut identifiers), usize::MAX);
    if frames.is_empty() || frames.len() != browser.frame_count() {
        return Err("Browser frame information is unavailable for a screenshot".into());
    }
    for id in frames {
        let frame = browser.frame_by_identifier(Some(&CefString::from(id.as_str())))
            .filter(|frame| frame.is_valid() != 0)
            .ok_or("Browser frame information is unavailable for a screenshot")?;
        let address = CefString::from(&frame.url()).to_string();
        let url = url::Url::parse(&address)
            .map_err(|_| "Browser frame information is unavailable for a screenshot")?;
        if navigation::browse_blocked(&url.origin().ascii_serialization()) {
            return Err("A loaded Browser frame is blocked by browsing permissions".into());
        }
    }
    Ok(())
}

fn page_view(id: i32, scope: CaptureScope) -> Result<PageView, String> {
    STATE.with_borrow(|state| {
        let tab = state
            .tabs
            .get(&id)
            .ok_or("The Browser tab is unavailable")?;
        let visible_revision = match scope {
            CaptureScope::Visible | CaptureScope::AgentVisible => {
                if state.visible_tab != Some(id) || !state.panel_visible || unsafe { IsWindowVisible(tab.surface) } == 0 {
                    return Err(format!("Show the agent's tab [{id}] in the Browser panel before capturing it."));
                }
                Some(state.view_revision)
            }
            CaptureScope::Assigned(document) => {
                if state.closing || state.agent_tab != Some(id) || tab.document != document
                    || tab.navigation.is_some() || tab.dialog.is_some() || tab.browser.is_loading() != 0 {
                    return Err("The assigned Browser tab or observed document changed before capture".into());
                }
                let origin = tab.origin.as_deref().ok_or("The assigned Browser tab requires an HTTP(S) page")?;
                if navigation::browse_blocked(origin) {
                    return Err("The assigned Browser site is blocked".into());
                }
                None
            }
        };
        let frame_revision = if matches!(scope, CaptureScope::Visible) {
            None
        } else {
            authorize_capture_frames(&tab.browser)?;
            Some(tab.capture_frame_revision)
        };
        let frame = tab.browser.main_frame().ok_or("CEF frame is unavailable")?;
        let url = CefString::from(&frame.url()).to_string();
        if url.encode_utf16().count() > 2_048 || http_url(&url).is_none() {
            return Err("Browser screenshot requires an HTTP(S) page".into());
        }
        let mut client = RECT::default();
        let dpi = unsafe { GetDpiForWindow(tab.surface) };
        if dpi == 0
            || unsafe { GetClientRect(tab.surface, &mut client) } == 0
            || client.right <= 0
            || client.bottom <= 0
        {
            return Err("Browser viewport bounds are unavailable".into());
        }
        Ok(PageView {
            document: tab.document,
            visible_revision,
            frame_revision,
            url,
            dpi,
            zoom: page_controls::zoom_factor(&tab.browser),
            width: client.right,
            height: client.bottom,
        })
    })
}

enum CaptureMode {
    Viewport,
    Document,
    Clip {
        x: u64,
        y: u64,
        width: u64,
        height: u64,
    },
}

impl CaptureMode {
    fn from_args(args: &Json) -> Result<Self, &'static str> {
        let full = match args.get("fullPage") {
            None => false,
            Some(value) => value.as_bool().ok_or("fullPage must be a boolean")?,
        };
        let Some(clip) = args.get("clip") else {
            return Ok(if full { Self::Document } else { Self::Viewport });
        };
        let invalid = "clip must be a non-negative integer rectangle up to 10000 pixels";
        let x = clip["x"].as_u64().ok_or(invalid)?;
        let y = clip["y"].as_u64().ok_or(invalid)?;
        let width = clip["width"].as_u64().ok_or(invalid)?;
        let height = clip["height"].as_u64().ok_or(invalid)?;
        if full || !(1..=10_000).contains(&width) || !(1..=10_000).contains(&height) {
            return Err(invalid);
        }
        Ok(Self::Clip {
            x,
            y,
            width,
            height,
        })
    }

    fn plan(&self, metrics: &Json, view: &PageView, scope: CaptureScope) -> Result<CapturePlan, String> {
        let visual = &metrics["cssVisualViewport"];
        let content = &metrics["cssContentSize"];
        let read = |value: &Json, key: &str| {
            value[key]
                .as_f64()
                .ok_or("CEF did not return CSS page bounds")
        };
        let (x, y, width, height) = match *self {
            Self::Document => (
                read(content, "x")?,
                read(content, "y")?,
                read(content, "width")?,
                read(content, "height")?,
            ),
            Self::Viewport => (
                read(visual, "pageX")?,
                read(visual, "pageY")?,
                read(visual, "clientWidth")?,
                read(visual, "clientHeight")?,
            ),
            Self::Clip {
                x,
                y,
                width,
                height,
            } => {
                let (x, y) = (x as f64, y as f64);
                let width = (width as f64).min(read(visual, "clientWidth")? - x);
                let height = (height as f64).min(read(visual, "clientHeight")? - y);
                (
                    read(visual, "pageX")? + x,
                    read(visual, "pageY")? + y,
                    width,
                    height,
                )
            }
        };
        if !(1.0..=100_000.0).contains(&width) || !(1.0..=100_000.0).contains(&height) {
            return Err("Browser screenshot bounds are empty or too large".into());
        }
        // CaptureScreenshot takes device-independent pixels. Layout metrics and requested clips are in CSS pixels.
        let rect = [x, y, width, height];
        let [x, y, width, height] = [x, y, width, height].map(|value| value * view.zoom);
        let physical_edge = width.max(height) * (f64::from(view.dpi) / 96.0);
        let scale = (f64::from(MAX_EDGE) / physical_edge).min(1.0);
        let params = json!({"format":"png","fromSurface":true,"captureBeyondViewport":matches!(self, Self::Document) || matches!(scope, CaptureScope::Assigned(_)),
            "clip":{"x":x,"y":y,"width":width,"height":height,"scale":scale}});
        Ok(CapturePlan { params, viewport: visual.clone(), rect })
    }

    fn finish(&self, id: i32, scope: CaptureScope, view: &PageView, pixels: Json) -> Result<Json, String> {
        if page_view(id, scope)? != *view {
            return Err(scope.changed());
        }
        let data = pixels["data"]
            .as_str()
            .filter(|data| data.len() <= MAX_BASE64)
            .ok_or("Browser screenshot is empty or exceeds the 3500000-byte PNG limit")?;
        let png = STANDARD
            .decode(data)
            .map_err(|_| "CEF returned invalid screenshot encoding")?;
        if png.len() < 24 || png.len() > MAX_BYTES || &png[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
        {
            return Err("CEF returned an invalid or oversized PNG screenshot".into());
        }
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        if !(1..=MAX_EDGE).contains(&width) || !(1..=MAX_EDGE).contains(&height) {
            return Err("CEF returned a screenshot outside the 2000-pixel limit".into());
        }
        let title = STATE
            .with_borrow(|state| state.tabs.get(&id).map(|tab| tab.title.clone()))
            .unwrap_or_default();
        let mode = match self {
            Self::Viewport => "viewport",
            Self::Document => "full-page",
            Self::Clip { .. } => "clip",
        };
        let mut result = json!({"mediaType":"image/png","data":data,"bytes":png.len(),"width":width,"height":height,
            "tabId":id,"mode":mode,"url":view.url,"title":title});
        if let Self::Clip {
            x,
            y,
            width,
            height,
        } = self
        {
            result["clip"] = json!({"x":x,"y":y,"width":width,"height":height});
        }
        Ok(result)
    }
}

pub(super) fn capture(id: i32, args: &Json, done: Reply) {
    capture_page(id, CaptureScope::Visible, args, done);
}

pub(super) fn capture_agent(id: i32, args: &Json, done: Reply) {
    capture_page(id, CaptureScope::AgentVisible, args, done);
}

pub(super) fn capture_assigned(id: i32, args: &Json, done: Reply) {
    let Some(document) = args["document"].as_u64().filter(|_| tab_argument(args) == Some(id)) else {
        done(Err("Capture requires the assigned tab and observed document".into()));
        return;
    };
    capture_page(id, CaptureScope::Assigned(document), args, done);
}

fn take_visual_capture(tab: i32, args: &Json) -> Result<VisualCapture, String> {
    let token = args["visualToken"].as_str().and_then(|value| value.parse::<u64>().ok());
    let capture = STATE.with_borrow_mut(|state| {
        if state.agent_tab != Some(tab) || tab_argument(args) != Some(tab) {
            return None;
        }
        let capture = &mut state.tabs.get_mut(&tab)?.visual_capture;
        if capture.as_ref().is_some_and(|capture| Some(capture.token) == token) {
            capture.take()
        } else {
            None
        }
    });
    let capture = capture.ok_or("Take a new screenshot in the assigned Browser tab before using image coordinates")?;
    let scope = CaptureScope::Assigned(capture.view.document);
    if page_view(tab, scope).as_ref() != Ok(&capture.view) {
        return Err("The Browser viewport changed. Take a new screenshot before using image coordinates.".into());
    }
    Ok(capture)
}

pub(super) fn click_assigned(tab: i32, args: &Json, done: Reply) {
    match take_visual_capture(tab, args).and_then(|capture| {
        Ok((capture.viewport_point(&args["x"], &args["y"])?, capture))
    }) {
        Ok((point, capture)) => {
            let click = json!({"x":point.x,"y":point.y,"button":args["button"],"clickCount":args["clickCount"]});
            frame::click_at_checked(tab, &click, Some(Box::new(move |done| capture.confirm(tab, done))), done);
        }
        Err(error) => done(Err(error)),
    }
}

pub(super) fn select_assigned(tab: i32, args: &Json, done: Reply) {
    match take_visual_capture(tab, args).and_then(|capture| {
        let start = capture.viewport_point(&args["startX"], &args["startY"])?;
        let end = capture.viewport_point(&args["endX"], &args["endY"])?;
        Ok((start, end, capture))
    }) {
        Ok((start, end, capture)) => frame::select_range(tab, start, end, Some(Box::new(move |done| capture.confirm(tab, done))), done),
        Err(error) => done(Err(error)),
    }
}

fn capture_page(id: i32, scope: CaptureScope, args: &Json, done: Reply) {
    let mode = CaptureMode::from_args(args);
    let (mode, view) = match mode
        .map_err(str::to_owned)
        .and_then(|mode| page_view(id, scope).map(|view| (mode, view)))
    {
        Ok(target) => target,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    if !matches!(scope, CaptureScope::Assigned(_)) && matches!(mode, CaptureMode::Viewport) && view.width.max(view.height) <= MAX_EDGE as i32 {
        cdp(
            id,
            "Page.captureScreenshot",
            json!({"format":"png"}),
            Box::new(move |result| {
                done(result.and_then(|pixels| mode.finish(id, scope, &view, pixels)));
            }),
        );
        return;
    }
    cdp(
        id,
        "Page.getLayoutMetrics",
        json!({}),
        Box::new(move |result| {
            let plan = match result.and_then(|metrics| {
                if page_view(id, scope)? != view {
                    return Err(scope.changed());
                }
                mode.plan(&metrics, &view, scope)
            }) {
                Ok(plan) => plan,
                Err(error) => {
                    done(Err(error));
                    return;
                }
            };
            cdp(
                id,
                "Page.captureScreenshot",
                plan.params.clone(),
                Box::new(move |result| {
                    done(result.and_then(|pixels| {
                        let mut screenshot = mode.finish(id, scope, &view, pixels)?;
                        if matches!(scope, CaptureScope::Assigned(_)) {
                            record_visual_capture(id, view, plan, &mut screenshot)?;
                        }
                        Ok(screenshot)
                    }));
                }),
            );
        }),
    );
}

fn record_visual_capture(id: i32, view: PageView, plan: CapturePlan, screenshot: &mut Json) -> Result<(), String> {
    let pixels = pixel_fingerprint(screenshot).ok_or("The screenshot is unavailable for a Browser click")?;
    let width = screenshot["width"].as_f64().ok_or("The screenshot width is unavailable")?;
    let height = screenshot["height"].as_f64().ok_or("The screenshot height is unavailable")?;
    let token = STATE.with_borrow_mut(|state| {
        state.next_visual_capture += 1;
        let token = state.next_visual_capture;
        let tab = state.tabs.get_mut(&id).ok_or("The Browser tab is unavailable")?;
        tab.visual_capture = Some(VisualCapture { token, view, plan, width, height, pixels });
        Ok::<_, &str>(token)
    })?;
    screenshot["visualToken"] = json!(token.to_string());
    Ok(())
}
