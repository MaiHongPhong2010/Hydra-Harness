//! Bounded UTF-8 body projection after one network-body approval.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

const MAX_BODY: usize = 16 * 1024;

pub(super) fn result(value: &Value, part: &str, index: u64) -> Result<Value, String> {
    let unavailable = "The approved text body is unavailable or exceeds the bounded read limit";
    let request = part == "request-body";
    let encoded = value[if request { "postData" } else { "body" }]
        .as_str()
        .ok_or(unavailable)?;
    let has_encoding = value.get("base64Encoded").is_some();
    let expected_fields = if request && !has_encoding { 1 } else { 2 };
    if value
        .as_object()
        .is_none_or(|object| object.len() != expected_fields)
    {
        return Err(unavailable.into());
    }
    let base64 = if request && !has_encoding {
        false
    } else {
        value["base64Encoded"].as_bool().ok_or(unavailable)?
    };
    let body = match base64 {
        false if encoded.len() <= MAX_BODY => encoded.to_owned(),
        true if encoded.len() <= 4 * MAX_BODY.div_ceil(3) => {
            let decoded = STANDARD.decode(encoded).map_err(|_| unavailable)?;
            if decoded.len() > MAX_BODY {
                return Err(unavailable.into());
            }
            String::from_utf8(decoded).map_err(|_| unavailable)?
        }
        _ => return Err(unavailable.into()),
    };
    if body
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err("Binary response bodies are unavailable".into());
    }
    let label = if part == "request-body" {
        "Request"
    } else {
        "Response"
    };
    let result = json!({"success":true,"message":format!("{label} body [{index}]\n{body}")});
    if result.to_string().len() > MAX_BODY {
        return Err(unavailable.into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_text_and_json_are_returned_without_protocol_fields() {
        let expected = json!({"success":true,"message":"Response body [3]\n{\"public\":true}"});
        assert_eq!(
            result(
                &json!({"body":"{\"public\":true}","base64Encoded":false}),
                "response-body",
                3
            )
            .unwrap(),
            expected
        );
        assert_eq!(
            result(
                &json!({"body":STANDARD.encode("{\"public\":true}"),"base64Encoded":true}),
                "response-body",
                3
            )
            .unwrap(),
            expected
        );
        assert_eq!(
            result(&json!({"postData":"fixture=hello"}), "request-body", 3).unwrap()["message"],
            "Request body [3]\nfixture=hello"
        );
        assert_eq!(
            result(
                &json!({"postData":STANDARD.encode("fixture=hello"),"base64Encoded":true}),
                "request-body",
                3
            )
            .unwrap()["message"],
            "Request body [3]\nfixture=hello"
        );
    }

    #[test]
    fn binary_invalid_oversized_and_extra_fields_are_rejected() {
        for value in [
            json!({"body":STANDARD.encode([0xff]),"base64Encoded":true}),
            json!({"body":"a\u{0}b","base64Encoded":false}),
            json!({"body":"!","base64Encoded":true}),
            json!({"body":"x".repeat(MAX_BODY),"base64Encoded":false}),
            json!({"body":"x".repeat(MAX_BODY * 2),"base64Encoded":false}),
            json!({"body":"public","base64Encoded":false,"frameId":"private"}),
            json!({"body":"public","base64Encoded":"false"}),
        ] {
            assert!(result(&value, "response-body", 3).is_err());
        }
        assert!(
            result(
                &json!({"postData":"public","headers":{"Authorization":"private"}}),
                "request-body",
                3
            )
            .is_err()
        );
    }
}
