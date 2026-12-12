//! Effective Web contribution state shared by all native Agent presets.

use super::*;
use tokio::time::Duration;

impl Chat {
    /// Read the active optional Web contributions independently of pending startup changes.
    pub fn web_plugin_states(&self) -> native_plugins::WebPluginStates {
        self.native_plugins.web_plugin_states()
    }

    /// Subscribe before capturing the current Web graph to retain concurrent enablement changes.
    pub fn watch_web_plugin_states(&self) -> watch::Receiver<native_plugins::WebPluginStates> {
        self.native_plugins.watch_web_plugin_states()
    }

    pub(super) fn start_native_plugin_reload(self: &Arc<Self>) -> io::Result<()> {
        if self.surface != Surface::Web {
            return Ok(());
        }
        let (_, mut interval_ms) = self.settings.native_plugin_reload()?;
        if interval_ms == 0 {
            return Ok(());
        }
        let weak = Arc::downgrade(self);
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stopped.changed() => break,
                    _ = tokio::time::sleep(Duration::from_millis(interval_ms)) => {},
                }
                let Some(chat) = weak.upgrade() else { break };
                let _disk = chat.disk.lock().await;
                if chat.closing.load(Ordering::Acquire) {
                    break;
                }
                let settings = Arc::clone(&chat.settings);
                let plugins = Arc::clone(&chat.native_plugins);
                match tokio::task::spawn_blocking(move || plugins.reload_web_plugins(&settings))
                    .await
                {
                    Ok(Ok((changed, next_interval))) => {
                        if changed {
                            let _ = chat
                                .host
                                .send(remote_event("settings/updated", json!(["plugins"])));
                        }
                        if next_interval == 0 {
                            break;
                        }
                        interval_ms = next_interval;
                    }
                    // An incomplete or invalid file edit retains the last accepted provider state.
                    Ok(Err(_)) => {}
                    Err(_) => {
                        eprintln!("hydra: native plugin settings observation stopped");
                        break;
                    }
                }
            }
        });
        *self.native_plugin_reload.lock().unwrap() = Some((stop, task));
        Ok(())
    }

    pub(super) async fn stop_native_plugin_reload(&self) {
        let running = self.native_plugin_reload.lock().unwrap().take();
        if let Some((stop, task)) = running {
            stop.send_replace(true);
            let _ = task.await;
        }
    }
}
