//! Bind a frame's selection snapshot to the native Browser menu gesture.
use gtk::{gdk, glib, prelude::*};
use javascriptcore::ValueExt;
use serde::Deserialize;
use std::{cell::Cell, rc::Rc};
use webkit2gtk::{
    ContextMenu, ContextMenuExt, LoadEvent, UserContentInjectedFrames, UserContentManagerExt,
    UserScript, UserScriptInjectionTime, WebView, WebViewExt,
};

const WORLD: &str = "hydra-selection";
const CHANNEL: &str = "hydraSelection";
const MAX_TIMESTAMP_DRIFT_MS: u64 = 12;

const SCRIPT: &str = r#"
(() => {
    let menuKeyTime;
    addEventListener('keydown', event => {
        if (event.isTrusted && (event.key === 'ContextMenu'
            || (event.key === 'F10' && event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey))) {
            menuKeyTime = event.timeStamp;
        }
    }, { capture: true, passive: true });
    addEventListener('contextmenu', event => {
        if (!event.isTrusted) return;
        const target = event.composedPath()[0];
        let text;
        if (target?.localName === 'input' || target?.localName === 'textarea') {
            text = target.type !== 'password' && target.selectionStart != null
                ? target.value.slice(target.selectionStart, target.selectionEnd)
                : '';
        } else {
            text = document.getSelection()?.toString() ?? '';
        }
        const epoch = time => Math.round(performance.timeOrigin + time);
        window.webkit.messageHandlers.hydraSelection.postMessage(JSON.stringify({
            pointer_ms: epoch(event.timeStamp),
            key_ms: menuKeyTime === undefined ? null : epoch(menuKeyTime),
            text: text.length <= 4096 ? text.trim() : '',
        }));
        menuKeyTime = undefined;
    }, { capture: true, passive: true });
})();
"#;

#[derive(Deserialize)]
struct Snapshot {
    pointer_ms: i64,
    key_ms: Option<i64>,
    text: String,
}

#[derive(Default)]
pub(super) struct Capture(Rc<Cell<Option<Snapshot>>>);

impl Capture {
    pub(super) fn attach(view: &WebView) -> Self {
        let capture = Self::default();
        let Some(manager) = view.user_content_manager() else {
            return capture;
        };
        let pending = capture.0.clone();
        manager.connect_script_message_received(Some(CHANNEL), move |_, message| {
            let snapshot = message
                .js_value()
                .filter(|value| value.is_string())
                .map(|value| value.to_str())
                .filter(|value| value.len() <= 25_000)
                .and_then(|value| serde_json::from_str(&value).ok());
            pending.set(snapshot);
        });
        if manager.register_script_message_handler_in_world(CHANNEL, WORLD) {
            manager.add_script(&UserScript::for_world(
                SCRIPT,
                UserContentInjectedFrames::AllFrames,
                UserScriptInjectionTime::Start,
                WORLD,
                &[],
                &[],
            ));
        }
        let pending = capture.0.clone();
        view.connect_load_changed(move |_, event| {
            if event == LoadEvent::Started {
                pending.take();
            }
        });
        let pending = capture.0.clone();
        view.connect_unmap(move |_| {
            pending.take();
        });
        capture
    }

    pub(super) fn take(&self, menu: &ContextMenu) -> Option<String> {
        let snapshot = self.0.take()?;
        let event = menu.event()?;
        let timestamp = match event.event_type() {
            gdk::EventType::ButtonPress | gdk::EventType::ButtonRelease => snapshot.pointer_ms,
            gdk::EventType::KeyPress => snapshot.key_ms?,
            _ => return None,
        };
        let native_ms = input_epoch_ms(
            event.time(),
            glib::monotonic_time() / 1_000,
            glib::real_time() / 1_000,
        )?;
        // WebKit constructs DOM input timestamps from the same GDK clock and
        // rounds the value exposed to script.
        (timestamp.abs_diff(native_ms) <= MAX_TIMESTAMP_DRIFT_MS && !snapshot.text.is_empty())
            .then_some(snapshot.text)
    }
}

fn input_epoch_ms(event_ms: u32, monotonic_ms: i64, epoch_ms: i64) -> Option<i64> {
    let elapsed = (monotonic_ms as u32).wrapping_sub(event_ms);
    (event_ms != 0 && elapsed <= 10_000).then(|| epoch_ms - i64::from(elapsed))
}

#[cfg(test)]
mod tests {
    use super::input_epoch_ms;

    #[test]
    fn resolves_recent_input_across_the_gdk_clock_wrap() {
        let now = i64::from(u32::MAX) + 4;
        assert_eq!(input_epoch_ms(u32::MAX - 3, now, 100_000), Some(99_993));
        assert_eq!(input_epoch_ms(0, now, 100_000), None);
        assert_eq!(input_epoch_ms(60, now, 100_000), None);
        assert_eq!(input_epoch_ms(u32::MAX - 10_001, now, 100_000), None);
    }
}
