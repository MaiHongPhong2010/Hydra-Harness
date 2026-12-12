//! Supervised QuickJS workflows with independently correlated child and progress requests.

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use rquickjs::{
    function::Func, CatchResultExt, Context, Ctx, Exception, Function, Object, Promise, Runtime,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::HashSet,
    env,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::Stdio,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    sync::{mpsc, watch, Semaphore, SemaphorePermit},
    task::JoinHandle,
};

pub(super) const WORKER: &str = "--internal-workflow-worker";
const MAX_SOURCE: usize = 64 * 1024;
const MAX_FRAME: usize = 512 * 1024;
const MAX_OUTPUT: usize = 64 * 1024;
const MEMORY: usize = 24 * 1024 * 1024;
const STACK: usize = 384 * 1024;
static WORKERS: Semaphore = Semaphore::const_new(4);

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Limits {
    pub max_concurrent_agents: usize,
    pub max_total_agents: usize,
    pub max_items_per_call: usize,
    pub sync_timeout_ms: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Start {
    body: String,
    meta: Value,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    args: Value,
    limits: Limits,
}

#[derive(Debug)]
pub(super) enum Event {
    Agent { id: String, args: Value },
    Progress { id: String, events: Vec<Value> },
    Finish { value: Value, error: bool },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Message {
    Ready { error: Option<String> },
    Agent { id: String, args: Value },
    Progress { id: String, events: Vec<Value> },
    Finish { value: Value, error: bool },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    id: String,
    reply: Value,
}

pub(super) struct Worker {
    child: Box<dyn ChildWrapper>,
    input: ChildStdin,
    output: mpsc::Receiver<io::Result<Message>>,
    reader: JoinHandle<()>,
    started: bool,
    _slot: SemaphorePermit<'static>,
}

impl Worker {
    pub fn spawn() -> io::Result<Self> {
        let slot = WORKERS
            .try_acquire()
            .map_err(|_| invalid("Workflow workers are busy"))?;
        let exe = env::current_exe()?;
        let mut command = Command::new(&exe);
        command
            .arg(WORKER)
            .env_clear()
            .current_dir(exe.parent().unwrap_or(Path::new(".")))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut command = CommandWrap::from(command);
        #[cfg(windows)]
        command
            .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
            .wrap(process_wrap::tokio::JobObject);
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessGroup::leader());
        command.wrap(KillOnDrop);
        let mut child = command.spawn()?;
        let input = child.stdin().take().expect("workflow worker pipes stdin");
        let mut stdout =
            BufReader::new(child.stdout().take().expect("workflow worker pipes stdout"));
        let (sender, output) = mpsc::channel(8);
        let reader = tokio::spawn(async move {
            loop {
                let mut line = Vec::new();
                let result = match (&mut stdout)
                    .take((MAX_FRAME + 1) as u64)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(_) => decode(&line),
                    Err(error) => Err(error),
                };
                let terminal = matches!(&result, Err(_) | Ok(Message::Finish { .. }));
                if sender.send(result).await.is_err() || terminal {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            output,
            reader,
            started: false,
            _slot: slot,
        })
    }

    /// Return only after the child has compiled the body without executing it.
    /// The caller publishes durable run ownership before consuming worker events.
    pub async fn start(
        &mut self,
        script: String,
        meta: Value,
        args: Value,
        limits: Limits,
        signal: &mut watch::Receiver<bool>,
    ) -> io::Result<()> {
        if self.started {
            return Err(invalid("Workflow worker already started"));
        }
        self.send(
            &Start {
                body: script,
                meta,
                args,
                limits,
            },
            signal,
        )
        .await?;
        match self.receive(signal).await? {
            Message::Ready { error: None } => {
                self.started = true;
                Ok(())
            }
            Message::Ready { error: Some(error) } => Err(invalid(&error)),
            _ => Err(invalid(
                "Workflow worker did not acknowledge syntax validation",
            )),
        }
    }

    /// Receiving is cancellation-safe when selected against child-agent completions.
    pub async fn next(&mut self, signal: &mut watch::Receiver<bool>) -> io::Result<Event> {
        match self.receive(signal).await? {
            Message::Agent { id, args } => Ok(Event::Agent { id, args }),
            Message::Progress { id, events } => Ok(Event::Progress { id, events }),
            Message::Finish { value, error } => Ok(Event::Finish { value, error }),
            Message::Ready { .. } => {
                Err(invalid("Unexpected workflow preparation acknowledgement"))
            }
        }
    }

    pub async fn reply(
        &mut self,
        id: &str,
        value: Value,
        error: bool,
        signal: &mut watch::Receiver<bool>,
    ) -> io::Result<()> {
        let reply = if error {
            json!({"ok":false,"error":{"message":value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string())}})
        } else {
            json!({"ok":true,"value":value})
        };
        self.send(
            &Reply {
                id: id.to_owned(),
                reply,
            },
            signal,
        )
        .await
    }

    async fn send(
        &mut self,
        value: &impl Serialize,
        signal: &mut watch::Receiver<bool>,
    ) -> io::Result<()> {
        let bytes = frame(value)?;
        tokio::select! {
            biased;
            _ = signal.wait_for(|stop| *stop) => Err(stopped()),
            result = self.input.write_all(&bytes) => result,
        }
    }

    async fn receive(&mut self, signal: &mut watch::Receiver<bool>) -> io::Result<Message> {
        tokio::select! {
            biased;
            _ = signal.wait_for(|stop| *stop) => Err(stopped()),
            message = self.output.recv() => message.unwrap_or_else(|| Err(invalid("Workflow worker pipe closed"))),
        }
    }

    /// Stop the process tree, drain its exit, and release its worker admission slot.
    pub async fn stop(mut self) -> io::Result<()> {
        self.output.close();
        self.reader.abort();
        let _ = self.reader.await;
        #[cfg(target_os = "macos")]
        let group = self
            .child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw);
        let killed = if self.child.try_wait()?.is_none() {
            self.child.start_kill()
        } else {
            Ok(())
        };
        #[cfg(target_os = "macos")]
        let reaped = if killed.as_ref().is_err_and(|error| {
            error.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error())
        }) {
            // Darwin can refuse signalling an already-exited, unreaped group.
            tokio::time::timeout(std::time::Duration::from_secs(1), self.child.wait())
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Workflow worker reaping did not finish",
                    )
                })
                .and_then(|result| result)
        } else {
            self.child.wait().await
        };
        #[cfg(not(target_os = "macos"))]
        let reaped = self.child.wait().await;
        match killed {
            Ok(()) => reaped.map(|_| ()),
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) => {
                reaped.map(|_| ())
            }
            Err(error) => {
                #[cfg(target_os = "macos")]
                if completed_group_kill_refusal(
                    &error,
                    reaped.is_ok(),
                    group.map(rustix::process::test_kill_process_group),
                ) {
                    return Ok(());
                }
                Err(error)
            }
        }
    }
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn completed_group_kill_refusal(
    error: &io::Error,
    reaped: bool,
    group: Option<rustix::io::Result<()>>,
) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error())
        && reaped
        && matches!(group, Some(Err(rustix::io::Errno::SRCH)))
}

fn frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() >= MAX_FRAME {
        return Err(invalid("Workflow message exceeds 512 KiB"));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(line: &[u8]) -> io::Result<T> {
    if line.len() > MAX_FRAME || line.last() != Some(&b'\n') {
        return Err(invalid("Workflow worker pipe closed or exceeded its limit"));
    }
    serde_json::from_slice(line).map_err(|_| invalid("Invalid workflow worker message"))
}

fn receive<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<T> {
    let mut line = Vec::new();
    input
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut line)?;
    decode(&line)
}

fn transmit(output: &mut dyn Write, value: &impl Serialize) -> io::Result<()> {
    output.write_all(&frame(value)?)?;
    output.flush()
}

fn invalid(message: &str) -> io::Error {
    io::Error::other(message.to_owned())
}
fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Workflow execution stopped")
}

struct Bridge {
    input: Box<dyn BufRead>,
    output: Box<dyn Write>,
    pending: HashSet<String>,
    sequence: u64,
    log_bytes: usize,
    agents_started: usize,
    ready: bool,
}

pub(super) fn worker_main() -> io::Result<()> {
    let mut input = io::BufReader::new(io::stdin());
    let start: Start = receive(&mut input)?;
    let bridge = Rc::new(RefCell::new(Bridge {
        input: Box::new(input),
        output: Box::new(io::stdout()),
        pending: HashSet::new(),
        sequence: 0,
        log_bytes: 0,
        agents_started: 0,
        ready: false,
    }));
    let result = execute(start, Rc::clone(&bridge));
    let mut bridge = bridge.borrow_mut();
    match result {
        Ok(value) => {
            let error = value["stopReason"] != "completed";
            transmit(&mut *bridge.output, &Message::Finish { value, error })
        }
        Err(error) if !bridge.ready => {
            transmit(&mut *bridge.output, &Message::Ready { error: Some(error) })
        }
        Err(message) => {
            let value = json!({"value":null,"stopReason":"error","error":message,"errorCode":"RUN_FAILED","agentsStarted":bridge.agents_started});
            transmit(&mut *bridge.output, &Message::Finish { value, error: true })
        }
    }
}

fn execute(start: Start, bridge: Rc<RefCell<Bridge>>) -> Result<Value, String> {
    if start.body.len() > MAX_SOURCE {
        return Err("Workflow source exceeds 64 KiB".into());
    }
    let init = serde_json::to_string(&start).map_err(|error| error.to_string())?;
    let runtime = Runtime::new().map_err(|error| error.to_string())?;
    runtime.set_memory_limit(MEMORY);
    runtime.set_max_stack_size(STACK);
    let clock = Instant::now();
    let deadline = Arc::new(AtomicU64::new(start.limits.sync_timeout_ms));
    let interrupt = Arc::clone(&deadline);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        clock.elapsed().as_millis() >= u128::from(interrupt.load(Ordering::Relaxed))
    })));
    let context = Context::full(&runtime).map_err(|error| error.to_string())?;
    context.with(|ctx| {
        let result = (|| -> rquickjs::Result<Value> {
            let factory: Function = ctx.eval(include_str!("rust_host_workflow_bootstrap.js"))?;
            let transport = Rc::clone(&bridge);
            let send_deadline = Arc::clone(&deadline);
            let send = Func::from(
                move |ctx: Ctx<'_>, operation: String, raw: String| -> rquickjs::Result<String> {
                    let result = dispatch(&mut transport.borrow_mut(), operation, raw);
                    send_deadline.store(
                        (clock.elapsed().as_millis() as u64)
                            .saturating_add(start.limits.sync_timeout_ms),
                        Ordering::Relaxed,
                    );
                    result.map_err(|error| Exception::throw_message(&ctx, &error.to_string()))
                },
            );
            let api: Object = factory.call((send,))?;
            let prepare: Function = api.get("prepare")?;
            let _: bool = prepare.call((init.clone(),))?;
            {
                let mut bridge = bridge.borrow_mut();
                transmit(&mut *bridge.output, &Message::Ready { error: None })
                    .map_err(|error| Exception::throw_message(&ctx, &error.to_string()))?;
                bridge.ready = true;
            }
            let run: Function = api.get("run")?;
            let settle: Function = api.get("settle")?;
            let promise: Promise = run.call((init,))?;
            loop {
                deadline.store(
                    (clock.elapsed().as_millis() as u64)
                        .saturating_add(start.limits.sync_timeout_ms),
                    Ordering::Relaxed,
                );
                match promise.finish::<String>() {
                    Ok(raw) => {
                        if raw.len() > MAX_OUTPUT {
                            return Err(Exception::throw_message(
                                &ctx,
                                "Workflow result exceeds 64 KiB",
                            ));
                        }
                        return serde_json::from_str(&raw).map_err(|_| {
                            Exception::throw_message(&ctx, "Workflow returned invalid JSON")
                        });
                    }
                    Err(rquickjs::Error::WouldBlock) => {
                        let reply: Reply = {
                            let mut bridge = bridge.borrow_mut();
                            if bridge.pending.is_empty() {
                                return Err(Exception::throw_message(
                                    &ctx,
                                    "Workflow promise has no pending host request",
                                ));
                            }
                            let reply: Reply = receive(&mut bridge.input).map_err(|error| {
                                Exception::throw_message(&ctx, &error.to_string())
                            })?;
                            if !bridge.pending.remove(&reply.id) {
                                return Err(Exception::throw_message(
                                    &ctx,
                                    "Workflow reply has an unknown or settled identifier",
                                ));
                            }
                            reply
                        };
                        deadline.store(
                            (clock.elapsed().as_millis() as u64)
                                .saturating_add(start.limits.sync_timeout_ms),
                            Ordering::Relaxed,
                        );
                        let raw = serde_json::to_string(&reply.reply)
                            .map_err(|error| Exception::throw_message(&ctx, &error.to_string()))?;
                        let accepted: bool = settle.call((reply.id, raw))?;
                        if !accepted {
                            return Err(Exception::throw_message(
                                &ctx,
                                "Workflow bootstrap rejected the reply identifier",
                            ));
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        })();
        result.catch(&ctx).map_err(|error| {
            let mut message = error.to_string();
            message.truncate(message.floor_char_boundary(8192));
            message
        })
    })
}

fn dispatch(bridge: &mut Bridge, operation: String, raw: String) -> io::Result<String> {
    if raw.len() >= MAX_FRAME || bridge.pending.len() >= 1024 {
        return Err(invalid("Workflow pending request limit exceeded"));
    }
    let request: Value = serde_json::from_str(&raw)?;
    bridge.sequence = bridge
        .sequence
        .checked_add(1)
        .ok_or_else(|| invalid("Workflow request count overflow"))?;
    let id = bridge.sequence.to_string();
    let message = match operation.as_str() {
        "startChild" | "childResult" | "disposeChild" => Message::Agent {
            id: id.clone(),
            args: json!({"operation":operation,"request":request}),
        },
        "progress" => {
            let events = request
                .as_array()
                .ok_or_else(|| invalid("Workflow progress expects an array"))?
                .clone();
            bridge.log_bytes = bridge
                .log_bytes
                .checked_add(raw.len())
                .filter(|bytes| *bytes <= MAX_OUTPUT)
                .ok_or_else(|| invalid("Workflow progress exceeds 64 KiB"))?;
            Message::Progress {
                id: id.clone(),
                events,
            }
        }
        _ => return Err(invalid("Unknown workflow worker operation")),
    };
    transmit(&mut *bridge.output, &message)?;
    if operation == "startChild" {
        bridge.agents_started += 1;
    }
    bridge.pending.insert(id.clone());
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn group_kill_permission_refusal_requires_reaping_and_independent_absence() {
        let refused = io::Error::from_raw_os_error(rustix::io::Errno::PERM.raw_os_error());
        assert!(completed_group_kill_refusal(
            &refused,
            true,
            Some(Err(rustix::io::Errno::SRCH))
        ));
        for group in [None, Some(Ok(())), Some(Err(rustix::io::Errno::PERM))] {
            assert!(!completed_group_kill_refusal(&refused, true, group));
        }
        assert!(!completed_group_kill_refusal(
            &refused,
            false,
            Some(Err(rustix::io::Errno::SRCH))
        ));
        assert!(!completed_group_kill_refusal(
            &io::Error::other("unrelated cleanup failure"),
            true,
            Some(Err(rustix::io::Errno::SRCH))
        ));
    }

    struct Capture(Rc<RefCell<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn engine(body: &str, replies: Vec<Reply>) -> (Result<Value, String>, Vec<Value>) {
        let output = Rc::new(RefCell::new(Vec::new()));
        let input: Vec<u8> = replies
            .iter()
            .flat_map(|reply| frame(reply).unwrap())
            .collect();
        let bridge = Rc::new(RefCell::new(Bridge {
            input: Box::new(io::Cursor::new(input)),
            output: Box::new(Capture(Rc::clone(&output))),
            pending: HashSet::new(),
            sequence: 0,
            log_bytes: 0,
            agents_started: 0,
            ready: false,
        }));
        let result = execute(
            Start {
                body: body.into(),
                meta: json!({"name":"fixture"}),
                args: json!({"answer":42}),
                limits: Limits {
                    max_concurrent_agents: 2,
                    max_total_agents: 10,
                    max_items_per_call: 8,
                    sync_timeout_ms: 100,
                },
            },
            bridge,
        );
        let messages = output
            .borrow()
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        (result, messages)
    }

    fn reply(id: &str, value: Value) -> Reply {
        Reply {
            id: id.into(),
            reply: json!({"ok":true,"value":value}),
        }
    }

    #[test]
    fn quickjs_correlates_parallel_children_and_reverse_results() {
        let replies = vec![
            reply("2", json!({"callId":2,"childId":"child-2"})),
            reply("1", json!({"callId":1,"childId":"child-1"})),
            reply(
                "3",
                json!({"output":[{"type":"text","text":"second"}],"stopReason":"completed"}),
            ),
            reply(
                "5",
                json!({"output":[{"type":"text","text":"first"}],"stopReason":"completed"}),
            ),
            reply("4", Value::Null),
            reply("6", Value::Null),
            reply("8", Value::Null),
            reply("7", Value::Null),
        ];
        let (result, messages) = engine(
            "return await parallel([()=>agent('first'),()=>agent('second')])",
            replies,
        );
        assert_eq!(
            result.unwrap(),
            json!({"value":["first","second"],"stopReason":"completed","agentsStarted":2})
        );
        assert_eq!(messages[0], json!({"type":"ready","error":null}));
        assert_eq!(messages[1]["args"]["operation"], "startChild");
        assert_eq!(messages[2]["args"]["operation"], "startChild");
        assert!(messages.iter().any(|message| message["type"] == "progress"));
    }

    #[test]
    fn quickjs_syntax_validation_has_no_execution_or_acknowledgement_effect() {
        let (result, messages) = engine("await )", Vec::new());
        assert!(result.is_err());
        assert!(messages.is_empty());
    }

    #[test]
    fn quickjs_interrupts_a_synchronous_loop_and_rejects_a_stranded_promise() {
        let before = Instant::now();
        assert!(engine("while(true){}", Vec::new()).0.is_err());
        assert!(before.elapsed() < std::time::Duration::from_secs(3));
        let error = engine("return await new Promise(()=>{})", Vec::new())
            .0
            .unwrap_err();
        assert!(error.contains("no pending host request"), "{error}");
    }

    #[test]
    fn quickjs_returns_canonical_json_without_ambient_host_globals() {
        let (result, _) = engine(
            "return {answer:args.answer,process:typeof process,require:typeof require}",
            Vec::new(),
        );
        assert_eq!(
            result.unwrap(),
            json!({"value":{"answer":42,"process":"undefined","require":"undefined"},"stopReason":"completed","agentsStarted":0})
        );
        assert!(engine("return 'x'.repeat(70000)", Vec::new()).0.is_err());
    }

    #[test]
    fn protocol_rejects_unterminated_oversized_and_unknown_frames() {
        assert!(decode::<Reply>(br#"{"id":"1","reply":null}"#).is_err());
        assert!(decode::<Reply>(&[b' '; MAX_FRAME + 1]).is_err());
        assert!(decode::<Reply>(b"{\"id\":\"1\",\"reply\":null,\"extra\":true}\n").is_err());
        assert!(frame(&"x".repeat(MAX_FRAME)).is_err());
    }

    #[test]
    fn dispatch_flushes_multiple_independent_calls_before_reading_a_reply() {
        let mut bridge = Bridge {
            input: Box::new(io::Cursor::new(Vec::<u8>::new())),
            output: Box::new(io::sink()),
            pending: HashSet::new(),
            sequence: 0,
            log_bytes: 0,
            agents_started: 0,
            ready: false,
        };
        assert_eq!(
            dispatch(&mut bridge, "startChild".into(), "{}".into()).unwrap(),
            "1"
        );
        assert_eq!(
            dispatch(&mut bridge, "startChild".into(), "{}".into()).unwrap(),
            "2"
        );
        assert_eq!(bridge.pending.len(), 2);
        assert!(bridge.pending.remove("2"));
        assert!(bridge.pending.remove("1"));
    }

    #[test]
    fn progress_has_an_aggregate_byte_bound() {
        let mut bridge = Bridge {
            input: Box::new(io::Cursor::new(Vec::<u8>::new())),
            output: Box::new(io::sink()),
            pending: HashSet::new(),
            sequence: 0,
            log_bytes: MAX_OUTPUT,
            agents_started: 0,
            ready: false,
        };
        assert!(dispatch(&mut bridge, "progress".into(), "[]".into()).is_err());
    }
}
