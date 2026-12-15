//! Presents approval prompts attached to the Desktop window holding the browser.

use serde_json::Value;
use url::Url;
use windows::{
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            IDOK, IsWindow, MB_DEFBUTTON2, MB_ICONQUESTION, MB_OKCANCEL, MessageBoxW,
        },
    },
    core::PCWSTR,
};

pub(crate) enum Prompt {
    AutofillContact,
    AnnotationScreenshot,
}

impl Prompt {
    pub(crate) fn response(&self) -> &'static str {
        match self {
            Self::AutofillContact => "desktop-native-autofill-result",
            Self::AnnotationScreenshot => "desktop-native-browser-consent-result",
        }
    }

    pub(crate) fn confirm(&self, parent: isize, origin: &Value) -> bool {
        let Some(origin) = origin.as_str().filter(|value| value.len() <= 2048) else {
            return false;
        };
        if !Url::parse(origin).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https") && url.origin().ascii_serialization() == origin
        }) {
            return false;
        }
        let (title, text) = match self {
            Self::AutofillContact => (
                windows::core::w!("Fill contact information?"),
                format!(
                    "Fill saved contact information on {origin}?\n\nOnly fields with standard autocomplete labels will be filled."
                ),
            ),
            Self::AnnotationScreenshot => (
                windows::core::w!("Include annotation screenshot?"),
                format!(
                    "Include a screenshot of the selection on {origin}?\n\nChoose Cancel to keep the text annotation only."
                ),
            ),
        };
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let parent = HWND(parent as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(parent)) }.as_bool() {
            return false;
        }
        let choice = unsafe {
            MessageBoxW(
                Some(parent),
                PCWSTR::from_raw(text.as_ptr()),
                title,
                MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2,
            )
        };
        choice == IDOK
    }
}
