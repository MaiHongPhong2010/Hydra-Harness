//! Main-window-only WebView2 receiver for Host-owned NV12 frames.

use crate::{
    browser_pipe::Replies,
    session_windows,
    shared_texture_webview::{render_adapter_luid, Stream, Texture},
};
use hydra_desktop_rust::shared_texture_d3d::Device;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;

struct Bridge {
    origin: String,
    replies: Replies,
    smoke: Option<Mutex<[bool; 2]>>,
}

pub(crate) fn initialize(
    app: &tauri::App,
    origin: &str,
    replies: Replies,
    smoke: bool,
) -> tauri::Result<()> {
    app.add_capability(
        json!({
            "identifier": "hydra-native-textures", "local": false,
            "remote": {"urls":[format!("{origin}/*")]},
            "webviews":["main"],"permissions":["allow-shared-texture-event"]
        })
        .to_string(),
    )?;
    app.manage(Bridge {
        origin: origin.into(),
        replies,
        smoke: smoke.then(Mutex::default),
    });
    Ok(())
}

pub(crate) fn bridge(origin: &str) -> String {
    format!("{}({origin:?});", include_str!("shared_texture_bridge.js"))
}

fn smoke_result(app: &AppHandle, side: usize, ok: bool, detail: &Value) {
    let Some(bridge) = app.try_state::<Bridge>() else {
        return;
    };
    let Some(results) = &bridge.smoke else { return };
    let label = ["Host", "WebView2"][side];
    println!("hydra shared texture {label}: {detail}");
    if !ok {
        app.exit(1);
        return;
    }
    let complete = {
        let mut results = results.lock().unwrap();
        results[side] = true;
        *results == [true, true]
    };
    if complete {
        app.exit(0);
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Request {
    Subscribe { connection_id: Uuid },
    Delivered { connection_id: Uuid, id: Uuid },
    Release { connection_id: Uuid, id: Uuid },
    Disconnect { connection_id: Uuid },
    Smoke { ok: bool, detail: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Submission {
    id: Uuid,
    connection_id: Uuid,
    width: u32,
    height: u32,
    name: String,
    metadata: Value,
}

#[derive(PartialEq, Eq, Debug)]
enum Phase {
    Sent,
    Delivered,
    Returning(Instant),
}

struct Active {
    id: Uuid,
    texture: Texture,
    phase: Phase,
}

// The environment, device and stream are confined to the WebView2 UI apartment.
struct Receiver {
    id: Uuid,
    window: WebviewWindow,
    replies: Replies,
    stream: Stream,
    start_requested: bool,
    started: bool,
    device: Device,
    sequence: u64,
    queue: VecDeque<Submission>,
    active: Option<Active>,
}

thread_local! {
    static RECEIVER: RefCell<Option<Receiver>> = const { RefCell::new(None) };
}

fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Receiver {
    fn new(
        window: WebviewWindow,
        environment: &ICoreWebView2Environment,
        id: Uuid,
    ) -> Result<Self, String> {
        let bridge = window.state::<Bridge>();
        let replies = bridge.replies.clone();
        let device = match render_adapter_luid(environment) {
            Some(adapter) => Device::for_adapter(&adapter),
            None => Device::hardware(),
        }
        .map_err(describe)?;
        let app = window.app_handle().clone();
        let starter = app.clone();
        let renderer = environment.clone();
        let stream = Stream::new(
            environment,
            device.native_device(),
            &bridge.origin,
            &id.to_string(),
            move || {
                let adapter = render_adapter_luid(&renderer);
                let starter = starter.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = starter.run_on_main_thread(move || {
                        let _ = operate(id, |receiver| {
                            if adapter != Some(receiver.device.luid()) {
                                return Err("WebView2 has no matching render adapter".into());
                            }
                            receiver.started = true;
                            receiver.present()
                        });
                    });
                });
            },
            move || {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = app.run_on_main_thread(move || retire(Some(id)));
                });
            },
        )
        .map_err(describe)?;
        Ok(Self {
            id,
            window,
            replies,
            stream,
            start_requested: false,
            started: false,
            device,
            sequence: 0,
            queue: VecDeque::new(),
            active: None,
        })
    }

    fn notify(&self, payload: Value) -> Result<(), String> {
        // Keep the native NT handle name on this side of the WebView.
        let text = serde_json::to_string(&payload.to_string()).map_err(describe)?;
        self.window.eval(format!("window.dispatchEvent(new CustomEvent('hydra:shared-texture',{{detail:JSON.parse({text})}}))")).map_err(describe)
    }

    fn reply(&self, message: Value) -> Result<(), String> {
        self.replies
            .send(message)
            .then_some(())
            .ok_or_else(|| "texture reply queue is closed or full".into())
    }

    fn present(&mut self) -> Result<(), String> {
        // WebView2 generates its own media timestamps. Only one outstanding read can
        // associate each metadata record with a particular VideoFrame.
        if self.active.is_some() || self.queue.is_empty() {
            return Ok(());
        }
        // getTextureStream resolves only after presentation. Start the track on
        // demand and submit the first queued frame from StartRequested.
        if !self.started {
            if !self.start_requested {
                self.start_requested = true;
                self.notify(json!({"kind":"start","connectionId":self.id}))?;
            }
            return Ok(());
        }
        let Some(next) = self.queue.pop_front() else {
            return Ok(());
        };
        let texture = self
            .stream
            .create(next.width, next.height)
            .map_err(describe)?;
        let resource = texture.resource().map_err(describe)?;
        self.device
            .copy_into(&next.name, next.width, next.height, &resource)
            .map_err(describe)?;
        self.sequence += 1;
        texture.set_timestamp(self.sequence).map_err(describe)?;
        self.stream.present(&texture).map_err(describe)?;
        self.active = Some(Active {
            id: next.id,
            texture,
            phase: Phase::Sent,
        });
        self.notify(
            json!({"kind":"frame","connectionId":self.id,"id":next.id,"metadata":next.metadata}),
        )
    }

    fn delivered(&mut self, id: Uuid) -> Result<(), String> {
        let active = self
            .active
            .as_mut()
            .filter(|a| a.id == id && a.phase == Phase::Sent)
            .ok_or("unexpected delivery receipt")?;
        active.phase = Phase::Delivered;
        self.reply(
            json!({"type":"hydra-texture-delivery","id":id,"connectionId":self.id,"accepted":true}),
        )
    }

    fn release(&mut self, id: Uuid) -> Result<(), String> {
        let active = self
            .active
            .as_mut()
            .filter(|a| a.id == id && a.phase == Phase::Delivered)
            .ok_or("unexpected release receipt")?;
        active.phase = Phase::Returning(Instant::now());
        self.reclaim(id)
    }

    fn reclaim(&mut self, id: Uuid) -> Result<(), String> {
        let Some(active) = self.active.as_ref().filter(|a| a.id == id) else {
            return Ok(());
        };
        let Phase::Returning(since) = active.phase else {
            return Ok(());
        };
        if let Some(returned) = self.stream.available().map_err(describe)? {
            if returned.identity() != active.texture.identity() {
                return Err("WebView2 returned a different texture".into());
            }
            self.stream.close(&returned).map_err(describe)?;
            self.active = None;
            self.reply(json!({"type":"hydra-texture-settle","id":id,"connectionId":self.id,"released":true}))?;
            self.notify(json!({"kind":"settled","connectionId":self.id,"id":id}))?;
            return self.present();
        }
        if since.elapsed() > Duration::from_secs(5) {
            return Err("WebView2 did not return the texture".into());
        }
        let connection = self.id;
        let app = self.window.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let _ = app.run_on_main_thread(move || {
                let _ = operate(connection, |receiver| receiver.reclaim(id));
            });
        });
        Ok(())
    }
}

fn retire(id: Option<Uuid>) {
    let receiver = RECEIVER.with_borrow_mut(|slot| {
        if id.is_none() || slot.as_ref().map(|r| r.id) == id {
            slot.take()
        } else {
            None
        }
    });
    if let Some(receiver) = receiver {
        receiver
            .replies
            .send(json!({"type":"hydra-texture-disconnected","connectionId":receiver.id}));
        let _ = receiver.notify(json!({"kind":"lost","connectionId":receiver.id}));
    }
}

pub(crate) fn disconnect() {
    retire(None);
}

fn operate(
    id: Uuid,
    action: impl FnOnce(&mut Receiver) -> Result<(), String>,
) -> Result<(), String> {
    let result = RECEIVER.with_borrow_mut(|slot| {
        action(
            slot.as_mut()
                .filter(|r| r.id == id)
                .ok_or("the texture connection is stale")?,
        )
    });
    if let Err(error) = &result {
        eprintln!("hydra shared texture: {error}");
        retire(Some(id));
    }
    result
}

#[tauri::command]
pub(crate) async fn shared_texture_event(
    window: WebviewWindow,
    request: Request,
) -> Result<(), String> {
    if window.label() != "main"
        || window.try_state::<Bridge>().is_none()
        || !session_windows::trusted(&window, session_windows::host_url(window.app_handle()))
        || !window.url().is_ok_and(|url| url.path() == "/")
    {
        return Err("only the native main window may receive textures".into());
    }
    let owner = window.clone();
    let (send, result) = tokio::sync::oneshot::channel();
    window
        .with_webview(move |webview| {
            let outcome = match request {
                Request::Subscribe { connection_id } => {
                    if RECEIVER.with_borrow(Option::is_some) {
                        Err("another listener owns the texture connection".into())
                    } else {
                        Receiver::new(owner, &webview.environment(), connection_id).map(
                            |receiver| {
                                RECEIVER.with_borrow_mut(|slot| *slot = Some(receiver));
                            },
                        )
                    }
                }
                Request::Delivered { connection_id, id } => {
                    operate(connection_id, |r| r.delivered(id))
                }
                Request::Release { connection_id, id } => operate(connection_id, |r| r.release(id)),
                Request::Disconnect { connection_id } => {
                    retire(Some(connection_id));
                    Ok(())
                }
                Request::Smoke { ok, detail } => {
                    smoke_result(owner.app_handle(), 1, ok, &Value::String(detail));
                    Ok(())
                }
            };
            if let Err(error) = &outcome {
                eprintln!("hydra texture receiver: {error}");
            }
            let _ = send.send(outcome);
        })
        .map_err(describe)?;
    result.await.map_err(describe)?
}

pub(crate) fn receive(app: &AppHandle, replies: &Replies, frame: Value) {
    match frame["type"].as_str() {
        Some("hydra-texture-probe") => {
            let ready = RECEIVER.with_borrow(|slot| slot.as_ref().map(|r| (r.id, r.device.luid())));
            let mut response = json!({"type":"hydra-texture-capabilities","id":frame["id"],"supported":ready.is_some()});
            if let Some((id, luid)) = ready {
                response["connectionId"] = json!(id);
                response["adapterLuid"] = json!(luid);
            } else {
                response["reason"] = json!("no active WebView2 texture receiver");
            }
            replies.send(response);
        }
        Some("hydra-texture-present") => {
            let Ok(next) = serde_json::from_value::<Submission>(frame) else {
                return;
            };
            let connection = next.connection_id;
            let id = next.id;
            if operate(connection, |receiver| {
                if receiver.queue.len() + usize::from(receiver.active.is_some()) >= 128 {
                    return Err("texture receiver unavailable or full".into());
                }
                receiver.queue.push_back(next);
                receiver.present()
            })
            .is_err()
            {
                replies.send(json!({"type":"hydra-texture-delivery","id":id,"connectionId":connection,"accepted":false}));
            }
        }
        Some("hydra-texture-cancel") => {
            let (Ok(connection), Ok(id)) = (
                serde_json::from_value::<Uuid>(frame["connectionId"].clone()),
                serde_json::from_value::<Uuid>(frame["id"].clone()),
            ) else {
                return;
            };
            let _ = operate(connection, |receiver| {
                if receiver
                    .active
                    .as_ref()
                    .is_some_and(|active| active.id == id)
                {
                    return Err("the producer canceled a submitted texture".into());
                }
                receiver.queue.retain(|queued| queued.id != id);
                Ok(())
            });
        }
        Some("hydra-texture-smoke-result") => {
            smoke_result(app, 0, frame["ok"] == true, &frame["detail"])
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_cannot_submit_a_native_resource_or_add_one_to_a_receipt() {
        let id = Uuid::new_v4();
        let mut request = json!({"kind":"release","id":id,"connectionId":Uuid::new_v4()});
        assert!(serde_json::from_value::<Request>(request.clone()).is_ok());
        request["name"] = json!("private");
        assert!(serde_json::from_value::<Request>(request.clone()).is_err());
        request["kind"] = json!("present");
        assert!(serde_json::from_value::<Request>(request).is_err());
    }
}
