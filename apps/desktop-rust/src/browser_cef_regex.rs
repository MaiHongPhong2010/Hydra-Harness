//! Evaluates CEF search and selector expressions with bounded memory and execution time.

use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const MAX_INPUT_BYTES: usize = 6 * 1024 * 1024;
const MAX_SUBJECTS: usize = 4_000;
const MAX_PATTERN_BYTES: usize = 2_048;
const MEMORY_BYTES: usize = 64 * 1024 * 1024;
const STACK_BYTES: usize = 4 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_millis(500);

const MATCH: &str = r#"(input => {
  const {pattern, subjects, selectorGroups} = JSON.parse(input);
  try {
    const matches = [];
    if (selectorGroups !== undefined) {
      const expressions = new Map();
      for (const [index, group] of selectorGroups.entries()) {
        const [source, flags, ownText, ...children] = group;
        const key = JSON.stringify([source, flags]);
        let expression = expressions.get(key);
        if (!expression) {
          expression = new RegExp(source, flags);
          expressions.set(key, expression);
        }
        expression.lastIndex = 0;
        if (expression.test(ownText) && !children.some(text => expression.test(text))) matches.push(index);
      }
    } else {
      const literal = /^\/(.*)\/([imsu]*)$/su.exec(pattern);
      const expression = new RegExp(literal?.[1] ?? pattern, literal?.[2]);
      for (const [index, text] of subjects.entries()) {
        if (expression.test(text)) matches.push(index);
      }
    }
    return JSON.stringify({matches});
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    return JSON.stringify({error:'Invalid Browser regular expression'});
  }
})"#;

/// Run on a blocking worker after checking the owning CEF tab and limiting active requests.
pub(crate) fn evaluate(frame: &Value, cancel: Arc<AtomicBool>) -> Value {
    let id = frame.get("id").cloned().unwrap_or(Value::Null);
    let result = evaluate_inner(frame, cancel);
    match result {
        Ok(mut response) => {
            response["id"] = id;
            response["type"] = json!("regex-result");
            response
        }
        Err(error) => json!({"type":"regex-result","id":id,"error":error}),
    }
}

fn evaluate_inner(frame: &Value, cancel: Arc<AtomicBool>) -> Result<Value, &'static str> {
    let input = validate(frame)?;
    if cancel.load(Ordering::Acquire) {
        return Err("Browser regular expression evaluation canceled");
    }
    let runtime =
        Runtime::new().map_err(|_| "The Browser regular expression runtime could not start")?;
    runtime.set_memory_limit(MEMORY_BYTES);
    runtime.set_max_stack_size(STACK_BYTES);
    let deadline = Instant::now() + DEADLINE;
    let interrupted = Arc::clone(&cancel);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        interrupted.load(Ordering::Acquire) || Instant::now() >= deadline
    })));
    let context = Context::full(&runtime)
        .map_err(|_| "The Browser regular expression context could not start")?;
    let output = context.with(|ctx| {
        (|| -> rquickjs::Result<String> {
            let function: Function = ctx.eval(MATCH)?;
            function.call((input,))
        })()
        .catch(&ctx)
        .map_err(|_| ())
    });
    if cancel.load(Ordering::Acquire) {
        return Err("Browser regular expression evaluation canceled");
    }
    if Instant::now() >= deadline {
        return Err("Browser regular expression evaluation timed out");
    }
    let output =
        output.map_err(|_| "Browser regular expression evaluation exceeded its resource limits")?;
    serde_json::from_str(&output).map_err(|_| "The Browser regular expression result was invalid")
}

fn validate(frame: &Value) -> Result<String, &'static str> {
    let invalid = "The Browser regular expression request exceeds its input limit";
    if frame["id"].as_u64().is_none_or(|id| id == 0)
        || frame["tabId"].as_u64().is_none_or(|id| id == 0)
    {
        return Err(invalid);
    }
    if let Some(groups) = frame.get("selectorGroups") {
        let groups = groups
            .as_array()
            .filter(|groups| groups.len() <= MAX_SUBJECTS)
            .ok_or(invalid)?;
        for group in groups {
            let group = group
                .as_array()
                .filter(|group| group.len() >= 3)
                .ok_or(invalid)?;
            if group.iter().any(|item| !item.is_string())
                || group[0]
                    .as_str()
                    .is_none_or(|source| source.len() > MAX_PATTERN_BYTES)
                || group[1].as_str().is_none_or(|flags| flags.len() > 8)
            {
                return Err(invalid);
            }
        }
    } else {
        let _ = frame["pattern"]
            .as_str()
            .filter(|pattern| !pattern.trim().is_empty() && pattern.len() <= MAX_PATTERN_BYTES)
            .ok_or(invalid)?;
        let subjects = frame["subjects"]
            .as_array()
            .filter(|subjects| subjects.len() <= MAX_SUBJECTS)
            .ok_or(invalid)?;
        if subjects.iter().any(|subject| !subject.is_string()) {
            return Err(invalid);
        }
    }
    let input = serde_json::to_string(frame).map_err(|_| invalid)?;
    if input.len() > MAX_INPUT_BYTES {
        return Err(invalid);
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut frame: Value) -> Value {
        frame["id"] = json!(5);
        frame["tabId"] = json!(7);
        evaluate(&frame, Arc::new(AtomicBool::new(false)))
    }

    #[test]
    fn search_preserves_ecmascript_flags_and_returns_ordered_indexes() {
        let output =
            run(json!({"pattern":"/^café$/iu","subjects":["no","CAFÉ","café","café extra"]}));
        assert_eq!(
            output,
            json!({"type":"regex-result","id":5,"matches":[1,2]})
        );
        let output =
            run(json!({"pattern":"(?<=Order )\\d+","subjects":["Order 42","42","Order 9"]}));
        assert_eq!(output["matches"], json!([0, 2]));
    }

    #[test]
    fn selector_matching_reuses_expressions_and_excludes_matching_children() {
        let output = run(json!({"selectorGroups":[
            ["submit","i","Submit now","other"],
            ["submit","i","Submit now","Submit"],
            ["submit","i","no match"],
            ["submit","i","SUBMIT","other"]
        ]}));
        assert_eq!(output["matches"], json!([0, 3]));
    }

    #[test]
    fn malformed_patterns_and_oversized_requests_return_errors() {
        assert_eq!(
            run(json!({"pattern":"[","subjects":[]}))["error"],
            "Invalid Browser regular expression"
        );
        for input in [
            json!({"pattern":"a","subjects":[1]}),
            json!({"pattern":"a","subjects":vec!["a";4_001]}),
            json!({"pattern":"a".repeat(2_049),"subjects":[]}),
            json!({"selectorGroups":[["a","i"]]}),
            json!({"selectorGroups":[["a","iiiiiiiii","a"]]}),
            json!({"pattern":"a","subjects":["a".repeat(MAX_INPUT_BYTES)]}),
        ] {
            assert!(run(input).get("error").is_some());
        }
    }

    #[test]
    fn cancellation_and_catastrophic_backtracking_are_bounded() {
        let frame = json!({"id":5,"tabId":7,"pattern":"(a+)+$","subjects":[format!("{}!","a".repeat(2_000))]});
        let start = Instant::now();
        let result = evaluate(&frame, Arc::new(AtomicBool::new(false)));
        assert_eq!(
            result["error"],
            "Browser regular expression evaluation timed out"
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        let result = evaluate(&frame, Arc::new(AtomicBool::new(true)));
        assert_eq!(
            result["error"],
            "Browser regular expression evaluation canceled"
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        let worker = std::thread::spawn(move || evaluate(&frame, signal));
        std::thread::sleep(Duration::from_millis(20));
        cancel.store(true, Ordering::Release);
        assert_eq!(
            worker.join().unwrap()["error"],
            "Browser regular expression evaluation canceled"
        );
    }
}
