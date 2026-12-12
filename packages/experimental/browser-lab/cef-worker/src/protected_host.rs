//! Excludes the paired Host port from browser and worker resource requests.

use cef::*;
use std::{
    cell::RefCell,
    ffi::OsStr,
    sync::atomic::{AtomicU16, Ordering},
};
use url::Url;

const VARIABLE: &str = "HYDRA_CEF_PROTECTED_HOST_PORT";
static PORT: AtomicU16 = AtomicU16::new(0);

thread_local! {
    static CONTEXT: RefCell<Option<RequestContext>> = const { RefCell::new(None) };
}

/// Read the supervisor's port once, before initializing the browser process.
pub(crate) fn initialize() -> Result<(), String> {
    let port = parse(std::env::var_os(VARIABLE).as_deref())?;
    PORT.store(port.unwrap_or(0), Ordering::Release);
    Ok(())
}

fn parse(value: Option<&OsStr>) -> Result<Option<u16>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let invalid = || format!("{VARIABLE} must be a nonzero decimal port");
    let value = value.to_str().ok_or_else(invalid)?;
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .map(Some)
        .ok_or_else(invalid)
}

pub(crate) fn port() -> Option<u16> {
    let value = PORT.load(Ordering::Acquire);
    (value != 0).then_some(value)
}

fn blocks(port: u16, address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| url.port_or_known_default() == Some(port))
}

pub(crate) fn blocked(address: &str) -> bool {
    port().is_some_and(|port| blocks(port, address))
}

/// Every context sharing this worker's storage uses the same resource guard.
pub(crate) fn context() -> Result<Option<RequestContext>, String> {
    if port().is_none() {
        return Ok(None);
    }
    CONTEXT.with_borrow_mut(|saved| {
        if let Some(context) = saved {
            return Ok(Some(context.clone()));
        }
        let mut global = request_context_get_global_context()
            .ok_or("CEF global request context is unavailable")?;
        let context = request_context_cef_create_context_shared(
            Some(&mut global),
            Some(&mut ContextGuard::new()),
        )
        .ok_or("CEF could not protect the Host request context")?;
        *saved = Some(context.clone());
        Ok(Some(context))
    })
}

pub(crate) fn release_context() {
    CONTEXT.with_borrow_mut(|context| {
        context.take();
    });
}

pub(crate) fn handler() -> Option<ResourceRequestHandler> {
    port().map(|_| ResourceGuard::new())
}

pub(crate) fn redirect(destination: Option<&mut CefString>) {
    if let Some(destination) = destination.filter(|value| blocked(&value.to_string())) {
        *destination = CefString::from("about:blank");
    }
}

wrap_request_context_handler! {
    struct ContextGuard;
    impl RequestContextHandler {
        fn resource_request_handler(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _request: Option<&mut Request>, _is_navigation: i32, _is_download: i32, _initiator: Option<&CefString>, _disable_default: Option<&mut i32>) -> Option<ResourceRequestHandler> {
            handler()
        }
    }
}

wrap_resource_request_handler! {
    struct ResourceGuard;
    impl ResourceRequestHandler {
        fn on_before_resource_load(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, request: Option<&mut Request>, _callback: Option<&mut Callback>) -> ReturnValue {
            if request.is_none_or(|request| blocked(&CefString::from(&request.url()).to_string())) {
                ReturnValue::CANCEL
            } else { ReturnValue::CONTINUE }
        }

        fn on_resource_redirect(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _request: Option<&mut Request>, _response: Option<&mut Response>, destination: Option<&mut CefString>) {
            redirect(destination);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_configuration_preserves_the_legacy_context_and_invalid_ports_are_rejected() {
        assert_eq!(parse(None).unwrap(), None);
        for value in [
            "",
            "0",
            "65536",
            "+3080",
            " 3080",
            "3080 ",
            "3e3",
            "3080/http",
            "３０８０",
        ] {
            assert!(parse(Some(OsStr::new(value))).is_err(), "{value}");
        }
        for (text, port) in [("1", 1), ("3080", 3080), ("65535", 65535)] {
            assert_eq!(parse(Some(OsStr::new(text))).unwrap(), Some(port));
        }
    }

    #[test]
    fn the_reserved_port_cannot_be_addressed_through_another_host_or_protocol() {
        for address in [
            "http://127.0.0.1:3080/api",
            "http://localhost:3080",
            "http://127.1:3080",
            "http://[::1]:3080",
            "http://2130706433:3080",
            "http://example.test:3080",
            "https://example.test:3080",
            "ws://localhost:3080",
            "wss://example.test:3080",
        ] {
            assert!(blocks(3080, address), "{address}");
        }
        for address in [
            "http://127.0.0.1:3081",
            "https://example.test",
            "file:///C:/3080/test.html",
            "about:blank",
            "data:text/plain,3080",
        ] {
            assert!(!blocks(3080, address), "{address}");
        }
        assert!(blocks(80, "http://example.test"));
        assert!(blocks(443, "wss://example.test"));
    }
}
