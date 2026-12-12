//! Run one model program in a supervised QuickJS worker with a JSON tool broker.

use oxc::{
    allocator::Allocator,
    ast::ast::Statement,
    codegen::Codegen,
    parser::Parser,
    semantic::SemanticBuilder,
    span::SourceType,
    transformer::{TransformOptions, Transformer},
};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use rquickjs::{function::Func, CatchResultExt, Context, Function, Promise, Runtime};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::{watch, Semaphore, SemaphorePermit},
};

pub(super) const NAME: &str = "run_code";
pub(super) const WORKER: &str = "--internal-code-worker";
pub(super) const DEADLINE: Duration = Duration::from_secs(30);
pub(super) const TIMEOUT_MESSAGE: &str = "Code Mode execution timed out";
pub(super) const MAX_CALLS: u32 = 24;
const MAX_SOURCE: usize = 64 * 1024;
const MAX_FRAME: usize = 512 * 1024;
const MAX_OUTPUT: usize = 64 * 1024;
const MEMORY: usize = 24 * 1024 * 1024;
const STACK: usize = 384 * 1024;
static WORKERS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    #[default]
    Native,
    Code,
    Both,
}

impl Mode {
    pub fn code(self) -> bool {
        self != Self::Native
    }

    pub fn native(self) -> bool {
        self != Self::Code
    }
}

pub(super) fn schema() -> Value {
    json!({"name":NAME,"description":"Execute the body of an async JavaScript or TypeScript function. Use await tools.name(args). inspect(...values) displays text and Host-issued images; console.log, print, and return produce text only.",
        "parameters":{"type":"object","additionalProperties":false,"required":["code","description"],"properties":{
            "code":{"type":"string","description":"Body of an async function. Top-level await and return are supported. Modules are unavailable."},
            "description":{"type":"string","description":"Short summary of what the program does."}}}})
}

pub(super) fn instruction(schemas: &[Value]) -> String {
    format!("Code Mode uses `await tools.name(args)` with the argument schemas below. A tool error rejects the call. Tool results are JSON values, text, or immutable image handles. `read_image` returns a handle with `attachmentId`, `path`, `width`, and `height`; `attachment` and legacy `image` retain the full attachment metadata. Use `inspect(...values)` to display text and select returned images, including images nested in arrays or objects. Copies and fabricated image objects remain text. `print`, `console.log`, and `return` produce text only. Capability changes take effect on the next model step.\nAvailable tools:\n{}", json!(schemas))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Program {
    code: String,
    description: String,
}

impl Program {
    pub fn parse(arguments: &str) -> Result<Self, &'static str> {
        if arguments.len() >= MAX_FRAME {
            return Err("run_code arguments exceed the byte limit");
        }
        let program: Self = serde_json::from_str(arguments)
            .map_err(|_| "run_code expects code and description strings")?;
        if program.code.len() > MAX_SOURCE
            || program.code.trim().is_empty()
            || program.description.len() > 512
            || program.description.trim().is_empty()
        {
            return Err("run_code expects a nonempty description and up to 64 KiB of source");
        }
        Ok(program)
    }
}

#[derive(Deserialize, Serialize)]
struct Start {
    code: String,
    names: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Event {
    Call {
        name: String,
        arguments: Value,
    },
    Finish {
        text: String,
        error: bool,
        #[serde(default)]
        output: Vec<Output>,
    },
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Output {
    Text { text: String },
    Image { id: u32 },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageBinding {
    pub path: Vec<String>,
    pub id: u32,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Reply {
    pub value: Value,
    pub error: bool,
    #[serde(default)]
    pub images: Vec<ImageBinding>,
}

pub(super) struct Worker {
    child: Box<dyn ChildWrapper>,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _slot: SemaphorePermit<'static>,
}

impl Worker {
    pub fn spawn() -> io::Result<Self> {
        let slot = WORKERS
            .try_acquire()
            .map_err(|_| io::Error::other("Code Mode workers are busy"))?;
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
        command.wrap(KillOnDrop);
        let mut child = command.spawn()?;
        let input = child.stdin().take().expect("Code Mode worker pipes stdin");
        let output = BufReader::new(
            child
                .stdout()
                .take()
                .expect("Code Mode worker pipes stdout"),
        );
        Ok(Self {
            child,
            input,
            output,
            _slot: slot,
        })
    }

    pub async fn start(
        &mut self,
        program: Program,
        names: Vec<String>,
        signal: &mut watch::Receiver<bool>,
    ) -> io::Result<()> {
        self.send(
            &Start {
                code: program.code,
                names,
            },
            signal,
        )
        .await
    }

    pub async fn reply(
        &mut self,
        value: &Reply,
        signal: &mut watch::Receiver<bool>,
    ) -> io::Result<()> {
        self.send(value, signal).await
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

    pub async fn next(&mut self, signal: &mut watch::Receiver<bool>) -> io::Result<Event> {
        let mut line = Vec::new();
        let mut reader = (&mut self.output).take((MAX_FRAME + 1) as u64);
        tokio::select! {
            biased;
            _ = signal.wait_for(|stop| *stop) => return Err(stopped()),
            read = reader.read_until(b'\n', &mut line) => read?,
        };
        decode(&line)
    }

    pub async fn stop(mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_some() {
            return Ok(());
        }
        Box::into_pin(self.child.kill()).await
    }
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Code Mode execution stopped")
}

fn frame(data: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(data)?;
    if bytes.len() >= MAX_FRAME {
        return Err(io::Error::other("Code Mode message exceeds the byte limit"));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn decode<T: DeserializeOwned>(line: &[u8]) -> io::Result<T> {
    if line.len() > MAX_FRAME || line.last() != Some(&b'\n') {
        return Err(io::Error::other(
            "Code Mode worker pipe closed or exceeded its limit",
        ));
    }
    serde_json::from_slice(line).map_err(|_| io::Error::other("Invalid Code Mode message"))
}

fn receive<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<T> {
    let mut line = Vec::new();
    input
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut line)?;
    decode(&line)
}

fn transmit(output: &mut impl Write, data: &impl Serialize) -> io::Result<()> {
    output.write_all(&frame(data)?)?;
    output.flush()
}

pub(super) fn worker_main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let start: Start = receive(&mut input)?;
    let mut dispatches = 0;
    let call = move |name: String, raw: String| -> io::Result<String> {
        let arguments: Value = serde_json::from_str(&raw)?;
        if dispatches >= MAX_CALLS || !arguments.is_object() {
            return Err(io::Error::other(
                "Code Mode requires an arguments object and allows 24 calls per program",
            ));
        }
        dispatches += 1;
        transmit(&mut io::stdout().lock(), &Event::Call { name, arguments })?;
        Ok(serde_json::to_string(&receive::<Reply>(&mut input)?)?)
    };
    let (text, error, output) = execute(start, DEADLINE, call);
    transmit(
        &mut io::stdout().lock(),
        &Event::Finish {
            text,
            error,
            output,
        },
    )
}

fn transform(code: &str) -> Result<String, String> {
    let source = format!(
        "async function __hydra_main(tools, console, print, inspect) {{\n'use strict';\n{code}\n}}"
    );
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &source, SourceType::ts()).parse();
    let mut program = parsed.program;
    if let Some(error) = parsed.diagnostics.first() {
        return Err(format!("TypeScript syntax: {error}"));
    }
    if !matches!(program.body.as_slice(), [Statement::FunctionDeclaration(function)] if function.r#async)
    {
        return Err("run_code expects a single async function body".into());
    }
    let semantic = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .build(&program);
    if let Some(error) = semantic.diagnostics.first() {
        return Err(format!("TypeScript syntax: {error}"));
    }
    let scoping = semantic.semantic.into_scoping();
    let transformed = Transformer::new(
        &allocator,
        Path::new("run-code.ts"),
        &TransformOptions::default(),
    )
    .build_with_scoping(scoping, &mut program);
    if let Some(error) = transformed.diagnostics.first() {
        return Err(format!("TypeScript transformation: {error}"));
    }
    Ok(format!(
        "{}\n__hydra_main",
        Codegen::new().build(&program).code
    ))
}

fn execute(
    start: Start,
    budget: Duration,
    call: impl FnMut(String, String) -> io::Result<String> + 'static,
) -> (String, bool, Vec<Output>) {
    if start.code.len() > MAX_SOURCE {
        return ("Code Mode source exceeds 64 KiB".into(), true, Vec::new());
    }
    let output = std::rc::Rc::new(std::cell::RefCell::new(OutputBuffer::default()));
    let timed_out = std::rc::Rc::new(std::cell::Cell::new(false));
    let result = (|| {
        let source = transform(&start.code)?;
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(STACK);
        let deadline = std::time::Instant::now() + budget;
        let interrupted = std::rc::Rc::clone(&timed_out);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            if std::time::Instant::now() < deadline {
                return false;
            }
            interrupted.set(true);
            true
        })));
        let ctx = Context::full(&runtime).map_err(|error| error.to_string())?;
        let names = serde_json::to_string(&start.names).map_err(|error| error.to_string())?;
        let dispatch = std::cell::RefCell::new(call);
        let logs = std::rc::Rc::clone(&output);
        let images = std::rc::Rc::clone(&output);
        ctx.with(|ctx| {
            (|| -> rquickjs::Result<String> {
                let program: Function = ctx.eval(source)?;
                let bootstrap: Function = ctx.eval(include_str!("rust_host_code_bootstrap.js"))?;
                let send = Func::from(move |name: String, arguments: String| {
                    dispatch.borrow_mut()(name, arguments).unwrap_or_else(|error| {
                        json!({"error":true,"value":error.to_string()}).to_string()
                    })
                });
                let log = Func::from(move |line: String| logs.borrow_mut().text(line));
                let image = Func::from(move |id: u32| images.borrow_mut().image(id));
                let pending: Promise = bootstrap.call((program, names, send, log, image))?;
                pending.finish()
            })()
            .catch(&ctx)
            .map_err(|error| error.to_string())
        })
    })();
    // QuickJS can report its interrupt before the Host polls its own deadline.
    if timed_out.get() {
        return (TIMEOUT_MESSAGE.to_owned(), true, Vec::new());
    }
    let mut output = output.take();
    let (result, error) = match result {
        Ok(output) => (output, false),
        Err(error) => (format!("Code Mode execution failed: {error}"), true),
    };
    if output.bytes + result.len() > MAX_OUTPUT {
        let notice = "\n[Code Mode output exceeded 64 KiB]";
        let budget = MAX_OUTPUT - notice.len();
        output.truncate(budget);
        let end = result.floor_char_boundary(budget - output.bytes);
        return (format!("{}{notice}", &result[..end]), true, output.items);
    }
    let mut text = result;
    if text.is_empty() && output.items.is_empty() {
        text = "(run_code completed with no output)".into();
    }
    (text, error, output.items)
}

#[derive(Default)]
struct OutputBuffer {
    items: Vec<Output>,
    bytes: usize,
    images: usize,
}

impl OutputBuffer {
    fn text(&mut self, mut text: String) -> bool {
        text.push('\n');
        if self.bytes + text.len() > MAX_OUTPUT {
            return false;
        }
        self.bytes += text.len();
        if let Some(Output::Text { text: previous }) = self.items.last_mut() {
            previous.push_str(&text);
        } else {
            self.items.push(Output::Text { text });
        }
        true
    }

    fn image(&mut self, id: u32) -> bool {
        let image = Output::Image { id };
        let bytes = serde_json::to_vec(&image)
            .expect("image output is JSON")
            .len();
        if self.images >= 50 || self.bytes + bytes > MAX_OUTPUT {
            return false;
        }
        self.images += 1;
        self.bytes += bytes;
        self.items.push(image);
        true
    }

    fn truncate(&mut self, budget: usize) {
        let image_bytes = self
            .items
            .iter()
            .filter(|item| matches!(item, Output::Image { .. }))
            .map(|item| {
                serde_json::to_vec(item)
                    .expect("image output is JSON")
                    .len()
            })
            .sum::<usize>();
        let mut remaining = budget.saturating_sub(image_bytes);
        self.bytes = image_bytes;
        for item in &mut self.items {
            if let Output::Text { text } = item {
                text.truncate(text.floor_char_boundary(remaining));
                remaining -= text.len();
                self.bytes += text.len();
            }
        }
        self.items
            .retain(|item| !matches!(item, Output::Text { text } if text.is_empty()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_deadline_matches_the_host_and_cannot_be_faked_by_an_exception() {
        let (text, error, output) = execute(
            Start {
                code: "print('partial'); for (let i = 0; i < 100000; i++) {}".into(),
                names: Vec::new(),
            },
            Duration::ZERO,
            |_, _| panic!("the fixture has no tools"),
        );
        assert!(error);
        assert_eq!(text, "Code Mode execution timed out");
        assert!(output.is_empty());

        let (text, error, output) = run("print('kept'); throw new Error('interrupted');");
        assert!(error);
        assert!(
            text.starts_with("Code Mode execution failed: Error: interrupted"),
            "{text}"
        );
        assert_eq!(
            output,
            vec![Output::Text {
                text: "kept\n".into()
            }]
        );
    }

    fn run(source: &str) -> (String, bool, Vec<Output>) {
        execute(
            Start {
                code: source.into(),
                names: vec!["image".into()],
            },
            DEADLINE,
            |name, arguments| {
                assert_eq!(name, "image");
                assert_eq!(arguments, "{}");
                Ok(serde_json::to_string(&Reply {
                    value: json!({"path":"normalized.png","attachment":{"attachmentId":"sha256:known"},"image":{"attachmentId":"sha256:known"},"data":"legacy"}),
                    error: false,
                    images: vec![ImageBinding {
                        path: Vec::new(),
                        id: 7,
                    }],
                })?)
            },
        )
    }

    #[test]
    fn inspection_preserves_text_image_order_and_duplicate_nested_occurrences() {
        let (text, error, output) = run("const image = await tools.image({}); print('before'); inspect('lead', image, {pair:[image,image]}, 'tail'); console.log('after'); return 'done';");
        assert!(!error, "{text}");
        assert_eq!(text, "done");
        assert_eq!(
            output,
            vec![
                Output::Text {
                    text: "before\nlead\n".into()
                },
                Output::Image { id: 7 },
                Output::Text {
                    text: "{\"pair\":[[image],[image]]}\n".into()
                },
                Output::Image { id: 7 },
                Output::Image { id: 7 },
                Output::Text {
                    text: "tail\nafter\n".into()
                },
            ]
        );
    }

    #[test]
    fn clones_and_labels_never_select_images_and_getters_are_not_called() {
        let (text, error, output) = run("const image = await tools.image({}); const nested = {image, get hidden(){throw new Error('getter executed')}}; nested.self = nested; inspect(nested); inspect({...image}, JSON.parse(JSON.stringify(image)), {path:image.path,attachment:image.attachment}); print(Object.isFrozen(image),Object.isFrozen(image.attachment),Object.isFrozen(image.image));");
        assert!(!error, "{text}");
        assert_eq!(
            output
                .iter()
                .filter(|item| matches!(item, Output::Image { .. }))
                .count(),
            1
        );
        let descriptions = output
            .iter()
            .filter_map(|item| match item {
                Output::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        assert!(descriptions.contains("[Getter/Setter]"));
        assert!(descriptions.contains("[Circular]"));
        assert!(descriptions.ends_with("true true true\n"));
    }

    #[test]
    fn guest_intrinsic_replacement_cannot_forge_or_disable_image_identity() {
        let (text, error, output) = run("WeakMap.prototype.get = () => 42; Object.getOwnPropertyDescriptor = () => {throw new Error('guest descriptor')}; Object.keys = () => []; JSON.parse = () => {throw new Error('guest parse')}; Array.prototype.join = () => {throw new Error('guest join')}; const image = await tools.image({}); inspect('hello', image, {nested:[image]}, {path:'fake'}); return 'done';");
        assert!(!error, "{text}");
        assert_eq!(text, "done");
        assert_eq!(
            output
                .iter()
                .filter_map(|item| match item {
                    Output::Image { id } => Some(*id),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [7, 7]
        );
    }

    #[test]
    fn exceptions_and_selection_limits_preserve_already_emitted_output() {
        let (text, error, output) = run("const image = await tools.image({}); inspect(image); print('before failure'); throw new Error('inspection failure');");
        assert!(error);
        assert!(text.contains("inspection failure"), "{text}");
        assert_eq!(
            output,
            vec![
                Output::Image { id: 7 },
                Output::Text {
                    text: "before failure\n".into()
                }
            ]
        );
        let (text, error, output) =
            run("const image = await tools.image({}); for(let i=0;i<51;i++) inspect(image);");
        assert!(error);
        assert!(text.contains("selection"), "{text}");
        assert_eq!(output.len(), 50);
        assert!(output
            .iter()
            .all(|item| matches!(item, Output::Image { id: 7 })));
    }

    #[test]
    fn bounded_tail_retains_prior_images_and_text() {
        let (text, error, output) = run("const image = await tools.image({}); print('prefix'); inspect(image); return 'x'.repeat(65536);");
        assert!(error);
        assert!(text.ends_with("[Code Mode output exceeded 64 KiB]"));
        assert_eq!(
            output,
            vec![
                Output::Text {
                    text: "prefix\n".into()
                },
                Output::Image { id: 7 }
            ]
        );
        let bytes = output
            .iter()
            .map(|item| match item {
                Output::Text { text } => text.len(),
                Output::Image { .. } => serde_json::to_vec(item).unwrap().len(),
            })
            .sum::<usize>();
        assert!(bytes + text.len() <= MAX_OUTPUT);
    }

    #[test]
    fn old_text_replies_have_no_image_bindings() {
        let reply: Reply =
            serde_json::from_value(json!({"value":{"path":"fake.png"},"error":false})).unwrap();
        assert!(reply.images.is_empty());
        let event: Event =
            serde_json::from_value(json!({"type":"finish","text":"done","error":false})).unwrap();
        assert!(matches!(event, Event::Finish { output, .. } if output.is_empty()));
    }
}
