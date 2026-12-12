//! Bounded newline-delimited JSON transport for the automation entry points.

use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufWriter, Read, Write},
    ops::AsyncFnOnce,
    sync::Arc,
    thread,
};
use tokio::{sync::mpsc, task::JoinHandle};

use super::{
    chat::{Chat, Surface},
    model::Model,
};

pub(super) fn start(
    surface: Surface,
    serve: impl AsyncFnOnce(Arc<Chat>) -> io::Result<()>,
) -> io::Result<()> {
    let profile = super::cli::profile()?
        .ok_or_else(|| io::Error::other("automation requires an absolute HYDRA_HOME"))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let chat = Chat::open(profile, Model::configured()?, true, None, surface)?;
            Box::pin(serve(chat)).await
        })
}

pub(super) struct Transport {
    pub input: mpsc::Receiver<io::Result<Value>>,
    pub output: mpsc::Sender<Value>,
    pub writer: JoinHandle<io::Result<()>>,
}

impl Transport {
    pub fn open(max_frame_bytes: usize) -> io::Result<Self> {
        let (inbound, input) = mpsc::channel(4);
        // A host can finish while the client still owns its input pipe.
        thread::Builder::new()
            .name("hydra-stdio-in".into())
            .spawn(move || {
                if let Err(error) = read_requests(io::stdin().lock(), &inbound, max_frame_bytes) {
                    let _ = inbound.blocking_send(Err(error));
                }
            })?;
        let (output, mut outbound) = mpsc::channel::<Value>(32);
        let writer = tokio::task::spawn_blocking(move || -> io::Result<()> {
            let mut stdout = BufWriter::new(io::stdout().lock());
            while let Some(frame) = outbound.blocking_recv() {
                serde_json::to_writer(&mut stdout, &frame)?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
            }
            Ok(())
        });
        Ok(Self {
            input,
            output,
            writer,
        })
    }
}

fn read_requests(
    mut input: impl BufRead,
    send: &mpsc::Sender<io::Result<Value>>,
    limit: usize,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if input
            .by_ref()
            .take((limit as u64).saturating_add(1))
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.len() > limit {
            return Err(io::Error::other("stdio request exceeded the frame limit"));
        }
        if line.last() != Some(&b'\n') {
            return Ok(());
        }
        if let Ok(frame) = serde_json::from_slice(&line) {
            if send.blocking_send(Ok(frame)).is_err() {
                return Ok(());
            }
        }
    }
}

pub(super) async fn send(output: &mpsc::Sender<Value>, frame: Value) -> io::Result<()> {
    output
        .send(frame)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stdio output closed"))
}

pub(super) fn response(id: Value, result: Result<Value, (i32, String)>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err((code, message)) => {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
        }
    }
}
