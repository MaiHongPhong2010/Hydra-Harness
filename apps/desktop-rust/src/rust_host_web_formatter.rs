//! Sealed canonical Turndown guest with Host-owned admission and shutdown drainage.

use super::{aborted, check_cancel, config, Error};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde::Deserialize;
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::watch;

struct Counts {
    active: usize,
    limit: usize,
    closed: bool,
}
struct Shared {
    counts: Mutex<Counts>,
    changed: watch::Sender<u64>,
    stop: watch::Sender<bool>,
}

/// One Host owns this pool across immutable settings snapshots and active operations.
#[derive(Clone)]
pub struct FormatterRuntime {
    shared: Arc<Shared>,
}
impl Default for FormatterRuntime {
    fn default() -> Self {
        Self::new()
    }
}
impl FormatterRuntime {
    pub fn new() -> Self {
        let (changed, _) = watch::channel(0);
        let (stop, _) = watch::channel(false);
        Self {
            shared: Arc::new(Shared {
                counts: Mutex::new(Counts {
                    active: 0,
                    limit: 0,
                    closed: false,
                }),
                changed,
                stop,
            }),
        }
    }
    pub(super) fn configure(&self, limit: usize) -> Result<(), Error> {
        {
            let mut counts = self.shared.counts.lock().unwrap();
            if counts.closed {
                return Err(aborted());
            }
            counts.limit = limit;
        }
        self.shared
            .changed
            .send_modify(|version| *version = version.wrapping_add(1));
        Ok(())
    }
    /// Close admission, interrupt every active guest, and await its blocking closure's exit.
    pub async fn shutdown(&self) {
        self.shared.counts.lock().unwrap().closed = true;
        self.shared.stop.send_replace(true);
        self.shared
            .changed
            .send_modify(|version| *version = version.wrapping_add(1));
        let mut changed = self.shared.changed.subscribe();
        loop {
            if self.shared.counts.lock().unwrap().active == 0 {
                return;
            }
            let _ = changed.changed().await;
        }
    }
    async fn acquire(
        &self,
        signal: &watch::Receiver<bool>,
        deadline: Instant,
    ) -> Result<Permit, Error> {
        let mut changed = self.shared.changed.subscribe();
        let mut caller = signal.clone();
        let mut stop = self.shared.stop.subscribe();
        loop {
            check_cancel(signal)?;
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            {
                let mut counts = self.shared.counts.lock().unwrap();
                if counts.closed {
                    return Err(aborted());
                }
                if counts.active < counts.limit {
                    counts.active += 1;
                    return Ok(Permit(self.shared.clone()));
                }
            }
            tokio::select! {biased;
                _=super::cancelled(&mut caller)=>return Err(aborted()),
                _=super::cancelled(&mut stop)=>return Err(aborted()),
                _=tokio::time::sleep_until(tokio::time::Instant::from_std(deadline))=>return Err(timeout()),
                _=changed.changed()=>{},
            }
        }
    }
}
struct Permit(Arc<Shared>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.counts.lock().unwrap().active -= 1;
        self.0
            .changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }
}
fn timeout() -> Error {
    Error::new("TOOL_TIMEOUT", "Web formatter timed out")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Converted {
    pub text: String,
    pub source_truncated: bool,
}

pub async fn convert(
    kind: &str,
    content: String,
    cap: usize,
    resources: &config::Formatter,
    pool: &FormatterRuntime,
    signal: &watch::Receiver<bool>,
    deadline: Instant,
) -> Result<Converted, Error> {
    check_cancel(signal)?;
    if content.len() > resources.max_input_bytes {
        return Err(Error::new(
            "CONVERSION_FAILED",
            "HTML formatter exceeded its input limit.",
        ));
    }
    let permit = pool.acquire(signal, deadline).await?;
    let signal = signal.clone();
    let stop = pool.shared.stop.subscribe();
    let resources = resources.clone();
    let kind = kind.to_owned();
    tokio::task::spawn_blocking(move|| {
        let _permit=permit;
        check_cancel(&signal)?;check_cancel(&stop)?;
        let runtime=Runtime::new().map_err(|_|Error::new("CONVERSION_FAILED","HTML formatter could not start."))?;
        runtime.set_memory_limit(resources.memory_limit_mb*1024*1024);runtime.set_max_stack_size(resources.stack_limit_kb*1024);
        let cancel=signal.clone();let shutdown=stop.clone();
        runtime.set_interrupt_handler(Some(Box::new(move||*cancel.borrow()||*shutdown.borrow()||Instant::now()>=deadline)));
        let context=Context::full(&runtime).map_err(|_|Error::new("CONVERSION_FAILED","HTML formatter could not start."))?;
        let input=json!({"kind":kind,"content":content}).to_string();
        let source=concat!(include_str!("rust_host_web_formatter.js"),
            "\n(input,cap,maxBytes)=>{const result=HydraWebFormatter.convert(JSON.parse(input),cap);if(result.text.length>maxBytes)throw new Error('CONVERSION_FAILED: output limit');return JSON.stringify(result);}");
        let converted=context.with(|ctx| {
            (||->rquickjs::Result<String>{let function:Function=ctx.eval(source)?;function.call((input,cap,resources.max_output_bytes))})()
                .catch(&ctx).map_err(|_|Error::new("CONVERSION_FAILED","HTML formatter failed within its resource limits."))
        });
        check_cancel(&signal)?;check_cancel(&stop)?;
        if Instant::now()>=deadline{return Err(timeout());}
        let output=converted?;
        if output.len()>resources.max_output_bytes{return Err(Error::new("CONVERSION_FAILED","HTML formatter exceeded its output limit."));}
        serde_json::from_str(&output).map_err(|_|Error::new("CONVERSION_FAILED","HTML formatter returned invalid output."))
    }).await.map_err(|_|Error::new("CONVERSION_FAILED","HTML formatter did not complete."))?
}

/// UTF-16 budgets match tool counts while retaining valid UTF-8 at a split surrogate pair.
pub fn prefix(text: &str, cap: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (offset, character) in text.char_indices() {
        units += character.len_utf16();
        if units > cap {
            break;
        }
        end = offset + character.len_utf8();
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn canonical_html_conversion_uses_the_sealed_guest() {
        let pool = FormatterRuntime::new();
        pool.configure(1).unwrap();
        let (_sender, signal) = watch::channel(false);
        let result=convert("html","<h1>Title</h1><p>Hello &amp; <a href='https://example.com'>link</a></p><script>secret()</script><style>ignored</style>".into(),1000,&config::Formatter::default(),&pool,&signal,Instant::now()+Duration::from_secs(5)).await.unwrap();
        assert_eq!(
            result.text,
            "# Title\n\nHello & [link](https://example.com)"
        );
        assert!(!result.source_truncated);
        pool.shutdown().await;
        assert_eq!(pool.configure(1).err().unwrap().code, "WEB_ABORTED");
    }

    #[tokio::test]
    async fn pool_reconfiguration_cancellation_and_shutdown_preserve_active_leases() {
        let pool = FormatterRuntime::new();
        pool.configure(1).unwrap();
        let (sender, signal) = watch::channel(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        let first = pool.acquire(&signal, deadline).await.unwrap();
        sender.send_replace(true);
        assert_eq!(
            pool.acquire(&signal, deadline).await.err().unwrap().code,
            "WEB_ABORTED"
        );
        let (_sender, signal) = watch::channel(false);
        pool.configure(2).unwrap();
        let second = pool.acquire(&signal, deadline).await.unwrap();
        pool.configure(1).unwrap();
        let closing = pool.shutdown();
        tokio::pin!(closing);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut closing)
                .await
                .is_err()
        );
        assert_eq!(
            pool.acquire(&signal, deadline).await.err().unwrap().code,
            "WEB_ABORTED"
        );
        drop(first);
        drop(second);
        closing.await;
        assert_eq!(pool.shared.counts.lock().unwrap().active, 0);
    }

    #[tokio::test]
    async fn formatter_rejects_input_and_expired_deadline_without_admission() {
        let pool = FormatterRuntime::new();
        pool.configure(1).unwrap();
        let (_sender, signal) = watch::channel(false);
        let resources = config::Formatter {
            max_input_bytes: 1,
            ..Default::default()
        };
        assert_eq!(
            convert(
                "html",
                "ab".into(),
                100,
                &resources,
                &pool,
                &signal,
                Instant::now() + Duration::from_secs(5)
            )
            .await
            .err()
            .unwrap()
            .code,
            "CONVERSION_FAILED"
        );
        assert_eq!(
            pool.acquire(&signal, Instant::now())
                .await
                .err()
                .unwrap()
                .code,
            "TOOL_TIMEOUT"
        );
        assert_eq!(prefix("A😀B", 2), "A");
        assert_eq!(prefix("A😀B", 3), "A😀");
        pool.shutdown().await;
    }
}
