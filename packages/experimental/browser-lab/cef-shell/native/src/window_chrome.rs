use std::io;
use tao::window::{Fullscreen, Window};
use wry::WebView;

/// Tracks the page zoom for menu actions and keyboard accelerators.
pub(crate) struct WindowChrome {
    zoom: f64,
}

impl Default for WindowChrome {
    fn default() -> Self {
        Self { zoom: 1.0 }
    }
}

impl WindowChrome {
    /// Returns whether the action requests that the window close.
    pub(crate) fn dispatch(
        &mut self,
        window: &Window,
        view: &WebView,
        action: &str,
    ) -> io::Result<bool> {
        let target = match action {
            "close" | "quit" => return Ok(true),
            "toggle-fullscreen" => {
                let fullscreen = if window.fullscreen().is_some() {
                    None
                } else {
                    Some(Fullscreen::Borderless(window.current_monitor()))
                };
                window.set_fullscreen(fullscreen);
                return Ok(false);
            }
            "zoom-in" => self.zoom * 1.2,
            "zoom-out" => self.zoom / 1.2,
            "reset-zoom" => 1.0,
            "undo" | "redo" | "cut" | "copy" | "paste" | "delete" | "select-all" => {
                let command = if action == "select-all" {
                    "selectAll"
                } else {
                    action
                };
                view.evaluate_script(&format!("document.execCommand('{command}')"))
                    .map_err(io::Error::other)?;
                return Ok(false);
            }
            _ => return Err(io::Error::other("Unsupported desktop window action")),
        }
        .clamp(0.25, 5.0);
        view.zoom(target).map_err(io::Error::other)?;
        self.zoom = target;
        Ok(false)
    }
}
