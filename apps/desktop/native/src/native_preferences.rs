use crate::{DesktopEvent, host::Host};
use serde_json::{Value, json};
use std::{env, io, path::PathBuf};
use tao::event_loop::EventLoopProxy;

pub(crate) struct NativePreferences {
    terminal_shell: String,
    confirmation: String,
    hotkey_text: String,
    pub(crate) standalone: bool,
    #[cfg(windows)]
    hotkey: Option<global_hotkey::hotkey::HotKey>,
    #[cfg(windows)]
    manager: Option<global_hotkey::GlobalHotKeyManager>,
}

impl NativePreferences {
    pub(crate) fn new(events: EventLoopProxy<DesktopEvent>) -> Self {
        #[cfg(windows)]
        global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(
            move |event: global_hotkey::GlobalHotKeyEvent| {
                if event.state == global_hotkey::HotKeyState::Pressed {
                    let _ = events.send_event(DesktopEvent::PopoutHotkey(event.id));
                }
            },
        ));
        #[cfg(not(windows))]
        let _ = events;
        Self {
            terminal_shell: String::new(),
            confirmation: "never".into(),
            hotkey_text: String::new(),
            standalone: false,
            #[cfg(windows)]
            hotkey: None,
            #[cfg(windows)]
            manager: None,
        }
    }

    pub(crate) fn status(&self, notifications: bool) -> Value {
        let shells: Vec<_> = local_shells()
            .into_iter()
            .filter_map(|path| {
                let label = path.file_name()?.to_str()?;
                Some(json!({"value":path,"label":label}))
            })
            .collect();
        json!({"shells":shells,"startup":{"available":cfg!(windows),"enabled":startup_registered()},"notifications":notifications,
            "preferences":self.values()})
    }

    fn values(&self) -> Value {
        json!({"terminalShell":self.terminal_shell,"closeConfirmation":self.confirmation,"popoutHotkey":self.hotkey_text,"popoutStandalone":self.standalone})
    }

    pub(crate) fn configure(&mut self, host: &mut Host, value: &Value) -> io::Result<Value> {
        let fields = value
            .as_object()
            .ok_or_else(|| io::Error::other("Invalid native preferences"))?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "terminalShell" | "closeConfirmation" | "popoutHotkey" | "popoutStandalone"
            )
        }) {
            return Err(io::Error::other("Invalid native preference"));
        }
        let text = |key: &str, current: &str| -> io::Result<String> {
            fields.get(key).map_or_else(
                || Ok(current.to_owned()),
                |value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| io::Error::other(format!("Invalid native preference {key}")))
                },
            )
        };
        let shell = text("terminalShell", &self.terminal_shell)?;
        let confirmation = text("closeConfirmation", &self.confirmation)?;
        let hotkey = text("popoutHotkey", &self.hotkey_text)?;
        let standalone = fields
            .get("popoutStandalone")
            .map_or(Ok(self.standalone), |value| {
                value
                    .as_bool()
                    .ok_or_else(|| io::Error::other("Invalid standalone chat preference"))
            })?;
        if !shell.is_empty()
            && !local_shells()
                .iter()
                .any(|path| path.to_str() == Some(&shell))
        {
            return Err(io::Error::other("Selected shell is unavailable"));
        }
        if !matches!(confirmation.as_str(), "never" | "shortcut" | "always") {
            return Err(io::Error::other("Invalid close confirmation"));
        }
        self.set_hotkey(&hotkey)?;
        if self.terminal_shell != shell {
            if let Err(error) =
                host.send(json!({"type":"desktop-native-terminal-shell","shell":shell}))
            {
                let previous = self.hotkey_text.clone();
                let _ = self.set_hotkey(&previous);
                return Err(error);
            }
        }
        self.terminal_shell = shell;
        self.confirmation = confirmation;
        self.hotkey_text = hotkey;
        self.standalone = standalone;
        Ok(self.values())
    }

    pub(crate) fn should_confirm_close(&self, shortcut: bool) -> bool {
        self.confirmation == "always" || (self.confirmation == "shortcut" && shortcut)
    }

    pub(crate) fn matches_hotkey(&self, id: u32) -> bool {
        #[cfg(windows)]
        return self.hotkey.is_some_and(|hotkey| hotkey.id == id);
        #[cfg(not(windows))]
        {
            let _ = id;
            false
        }
    }

    #[cfg(windows)]
    fn set_hotkey(&mut self, value: &str) -> io::Result<()> {
        use global_hotkey::{GlobalHotKeyManager, hotkey::HotKey};
        let next: Option<HotKey> = if value.is_empty() {
            None
        } else {
            Some(parse_hotkey(value)?)
        };
        if next == self.hotkey {
            return Ok(());
        }
        if self.manager.is_none() {
            self.manager = Some(GlobalHotKeyManager::new().map_err(io::Error::other)?);
        }
        let manager = self
            .manager
            .as_ref()
            .expect("hotkey manager was initialized");
        if let Some(hotkey) = next {
            manager.register(hotkey).map_err(|error| {
                io::Error::other(format!("Could not register the shortcut: {error}"))
            })?;
        }
        if let Some(previous) = self.hotkey
            && let Err(error) = manager.unregister(previous)
        {
            if let Some(hotkey) = next {
                let _ = manager.unregister(hotkey);
            }
            return Err(io::Error::other(error));
        }
        self.hotkey = next;
        Ok(())
    }

    #[cfg(not(windows))]
    fn set_hotkey(&mut self, value: &str) -> io::Result<()> {
        if value.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(
                "Global shortcuts are unavailable on this platform",
            ))
        }
    }
}

#[cfg(windows)]
fn parse_hotkey(value: &str) -> io::Result<global_hotkey::hotkey::HotKey> {
    let (modifiers, key) = value
        .rsplit_once('+')
        .ok_or_else(|| io::Error::other("A global shortcut requires a modifier"))?;
    let key = key.to_ascii_uppercase();
    let function_key = key
        .strip_prefix('F')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number));
    if modifiers.is_empty()
        || !(key == "SPACE"
            || function_key
            || (key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric()))
    {
        return Err(io::Error::other(
            "Use a modifier and a letter, digit, function key, or Space for the hotkey",
        ));
    }
    value.parse().map_err(io::Error::other)
}

fn local_shells() -> Vec<PathBuf> {
    let mut paths = if cfg!(windows) {
        let system = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        let program_files = env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Program Files"));
        vec![
            program_files.join("PowerShell/7/pwsh.exe"),
            system.join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            env::var_os("ComSpec")
                .map(PathBuf::from)
                .unwrap_or_else(|| system.join("System32/cmd.exe")),
        ]
    } else {
        env::var_os("SHELL")
            .into_iter()
            .map(PathBuf::from)
            .chain([
                PathBuf::from("/bin/bash"),
                PathBuf::from("/bin/zsh"),
                PathBuf::from("/bin/sh"),
            ])
            .collect()
    };
    let mut seen = std::collections::BTreeSet::new();
    paths.retain(|path| path.is_absolute() && path.is_file() && seen.insert(path.clone()));
    paths
}

#[cfg(windows)]
fn startup_registered() -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut bytes = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("Hydra harness"),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        ) == ERROR_SUCCESS
            && bytes > 2
    }
}

#[cfg(not(windows))]
fn startup_registered() -> bool {
    false
}

#[cfg(all(test, windows))]
mod tests {
    use super::parse_hotkey;

    #[test]
    fn global_shortcuts_require_a_modifier_and_supported_key() {
        assert!(parse_hotkey("CommandOrControl+Shift+H").is_ok());
        assert!(parse_hotkey("Ctrl+Alt+F24").is_ok());
        for invalid in ["A", "+A", "Ctrl+Tab", "Ctrl+Shift+F25", "Ctrl+A+B"] {
            assert!(parse_hotkey(invalid).is_err(), "accepted {invalid}");
        }
    }
}
