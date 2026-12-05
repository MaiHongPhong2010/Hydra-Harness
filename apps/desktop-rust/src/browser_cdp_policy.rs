//! Fixed read-only CDP requests, revocable opt-in and bounded metric response validation.
use serde_json::Value;
use std::{cell::{Cell, RefCell}, rc::Rc};

pub(crate) const MAX_RESPONSE_BYTES: usize = 64 * 1024;

pub(crate) struct Policy(RefCell<Rc<Cell<bool>>>);

fn enabled(settings: &Value) -> bool {
    settings["nativeCdpDiagnostics"] == true && settings["controlEnabled"] == true
        && settings["fullCdpAccessAllowed"] == true
}

impl Policy {
    pub(crate) fn new(settings: &Value) -> Self {
        Self(RefCell::new(Rc::new(Cell::new(enabled(settings)))))
    }

    pub(crate) fn configure(&self, settings: &Value) {
        let enabled = enabled(settings);
        if self.0.borrow().get() != enabled {
            self.0.borrow().set(false);
            self.0.replace(Rc::new(Cell::new(enabled)));
        }
    }

    pub(crate) fn close(&self) { self.0.borrow().set(false); }

    pub(crate) fn lease(&self) -> Result<Rc<Cell<bool>>, String> {
        let lease = Rc::clone(&self.0.borrow());
        check_lease(&lease)?;
        Ok(lease)
    }
}

pub(crate) fn check_lease(lease: &Cell<bool>) -> Result<(), String> {
    lease.get().then_some(()).ok_or_else(|| "Native CDP diagnostics are disabled in Browser settings".into())
}

pub(crate) enum Request {
    Target { tab: Option<u32> },
    Command { tab: u32, origin: String, document: u32, control_revision: u32, method: &'static str },
}

impl Request {
    pub(crate) fn parse(method: &str, args: &Value) -> Result<Self, String> {
        let object = args.as_object().ok_or("Invalid native CDP diagnostics request")?;
        let tab = |name: &str| object.get(name).and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()).filter(|value| *value > 0)
            .ok_or_else(|| format!("Invalid native CDP {name}"));
        if method == "get_cdp_target" {
            if object.keys().any(|key| key != "tabId") { return Err("Invalid native CDP target request".into()); }
            return Ok(Self::Target { tab: object.contains_key("tabId").then(|| tab("tabId")).transpose()? });
        }
        if method != "cdp_command" || object.len() != 6
            || object.keys().any(|key| !["tabId", "expectedOrigin", "expectedDocument", "expectedControlRevision", "method", "params"].contains(&key.as_str()))
            || !object["params"].as_object().is_some_and(|params| params.is_empty()) {
            return Err("Native CDP diagnostics require an exact target and empty params object".into());
        }
        let method = match object["method"].as_str() {
            Some("Page.getLayoutMetrics") => "Page.getLayoutMetrics",
            Some("Performance.getMetrics") => "Performance.getMetrics",
            _ => return Err("Only Page.getLayoutMetrics and Performance.getMetrics diagnostics are available".into()),
        };
        let origin = object["expectedOrigin"].as_str().filter(|origin| !origin.is_empty() && origin.len() <= 2048)
            .ok_or("Invalid native CDP origin")?.to_owned();
        let control_revision = object["expectedControlRevision"].as_u64().and_then(|value| u32::try_from(value).ok())
            .ok_or("Invalid native CDP control revision")?;
        Ok(Self::Command { tab: tab("tabId")?, origin, document: tab("expectedDocument")?, control_revision, method })
    }

    pub(crate) fn tab(&self) -> Option<u32> {
        match self { Self::Target { tab } => *tab, Self::Command { tab, .. } => Some(*tab) }
    }
}

pub(crate) fn validate_result(method: &str, value: &Value) -> Result<(), String> {
    let invalid = || "Invalid or unbounded native CDP metrics response".to_owned();
    let object = value.as_object().ok_or_else(invalid)?;
    if method == "Performance.getMetrics" {
        let metrics = object.get("metrics").and_then(Value::as_array).ok_or_else(invalid)?;
        if object.len() != 1 || metrics.is_empty() || metrics.len() > 128 { return Err(invalid()); }
        let mut names = std::collections::HashSet::new();
        for metric in metrics {
            let metric = metric.as_object().ok_or_else(invalid)?;
            let name = metric.get("name").and_then(Value::as_str).filter(|name| !name.is_empty() && name.len() <= 128).ok_or_else(invalid)?;
            if metric.len() != 2 || !names.insert(name) || !metric.get("value").and_then(Value::as_f64).is_some_and(f64::is_finite) {
                return Err(invalid());
            }
        }
        return Ok(());
    }
    if method != "Page.getLayoutMetrics" { return Err(invalid()); }
    let fields = ["layoutViewport", "visualViewport", "contentSize", "cssLayoutViewport", "cssVisualViewport", "cssContentSize"];
    if object.keys().any(|key| !fields.contains(&key.as_str()))
        || fields[3..].iter().any(|key| !object.contains_key(*key)) { return Err(invalid()); }
    for (name, value) in object {
        let values = value.as_object().ok_or_else(invalid)?;
        let (required, optional): (&[&str], &[&str]) = if name.ends_with("ContentSize") || name == "contentSize" {
            (&["x", "y", "width", "height"], &[])
        } else if name.ends_with("VisualViewport") || name == "visualViewport" {
            (&["offsetX", "offsetY", "pageX", "pageY", "clientWidth", "clientHeight", "scale"], &["zoom"])
        } else { (&["pageX", "pageY", "clientWidth", "clientHeight"], &[]) };
        if required.iter().any(|key| !values.contains_key(*key))
            || values.keys().any(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str())) { return Err(invalid()); }
        for (key, value) in values {
            let number = value.as_f64().filter(|number| number.is_finite()).ok_or_else(invalid)?;
            if (["width", "height", "clientWidth", "clientHeight"].contains(&key.as_str()) && number < 0.)
                || (["scale", "zoom"].contains(&key.as_str()) && number <= 0.) { return Err(invalid()); }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnostics_require_explicit_opt_in_and_revocation_survives_reenable() {
        let policy = Policy::new(&json!({}));
        assert!(policy.lease().is_err());
        let allowed = json!({"nativeCdpDiagnostics":true,"controlEnabled":true,"fullCdpAccessAllowed":true});
        for field in ["nativeCdpDiagnostics", "controlEnabled", "fullCdpAccessAllowed"] {
            let mut invalid = allowed.clone(); invalid[field] = json!(false);
            policy.configure(&invalid);
            assert!(policy.lease().is_err());
        }
        policy.configure(&allowed);
        let lease = policy.lease().unwrap();
        policy.configure(&allowed);
        assert!(check_lease(&lease).is_ok());
        policy.configure(&json!({}));
        policy.configure(&allowed);
        assert!(check_lease(&lease).is_err());
        let current = policy.lease().unwrap();
        policy.close();
        assert!(check_lease(&current).is_err());
    }

    #[test]
    fn only_fixed_empty_param_commands_and_exact_targets_cross_the_wire() {
        assert_eq!(Request::parse("get_cdp_target", &json!({})).unwrap().tab(), None);
        assert_eq!(Request::parse("get_cdp_target", &json!({"tabId":3})).unwrap().tab(), Some(3));
        for args in [json!({"tabId":null}), json!({"tabId":0}), json!({"tabId":"1"}), json!({"tabId":1,"extra":true})] {
            assert!(Request::parse("get_cdp_target", &args).is_err());
        }
        let command = json!({"tabId":1,"expectedOrigin":"https://example.com","expectedDocument":2,"expectedControlRevision":0,"method":"Page.getLayoutMetrics","params":{}});
        match Request::parse("cdp_command", &command).unwrap() {
            Request::Command { tab, origin, document, control_revision, method } => {
                assert_eq!((tab, document, control_revision), (1, 2, 0));
                assert_eq!(origin, "https://example.com");
                assert_eq!(method, "Page.getLayoutMetrics");
            }
            Request::Target { .. } => panic!("Expected the fixed metric command"),
        }
        for (key, value) in [("params",json!(null)),("params",json!({"expression":"secret"})),("method",json!("Runtime.evaluate")),("expectedDocument",json!(0)),("expectedControlRevision",json!(-1)),("expectedControlRevision",json!(4294967296u64)),("tabId",json!(4294967296u64)),("extra",json!(true))] {
            let mut invalid = command.clone(); invalid[key] = value;
            assert!(Request::parse("cdp_command", &invalid).is_err());
        }
    }

    #[test]
    fn metric_results_reject_payloads_outside_the_fixed_numeric_fields() {
        let metrics = json!({"metrics":[{"name":"Timestamp","value":12.5}]});
        assert!(validate_result("Performance.getMetrics", &metrics).is_ok());
        for invalid in [json!({"metrics":[]}),json!({"metrics":[{"name":"T","value":"text"}]}),json!({"metrics":[{"name":"T","value":1,"data":"text"}]}),json!({"metrics":[{"name":"T","value":1},{"name":"T","value":2}]}),json!({"metrics":[],"script":"text"})] {
            assert!(validate_result("Performance.getMetrics", &invalid).is_err());
        }
        let oversized = json!({"metrics":(0..129).map(|index| json!({"name":format!("Metric{index}"),"value":1})).collect::<Vec<_>>()});
        assert!(validate_result("Performance.getMetrics", &oversized).is_err());
        let layout = json!({"cssLayoutViewport":{"pageX":0,"pageY":0,"clientWidth":800,"clientHeight":600},"cssVisualViewport":{"offsetX":0,"offsetY":0,"pageX":0,"pageY":0,"clientWidth":800,"clientHeight":600,"scale":1},"cssContentSize":{"x":0,"y":0,"width":800,"height":2000}});
        assert!(validate_result("Page.getLayoutMetrics", &layout).is_ok());
        let mut invalid = layout.clone(); invalid["cssVisualViewport"]["zoom"] = json!(0);
        assert!(validate_result("Page.getLayoutMetrics", &invalid).is_err());
        let mut invalid = layout; invalid["cssContentSize"]["html"] = json!("text");
        assert!(validate_result("Page.getLayoutMetrics", &invalid).is_err());
    }
}
