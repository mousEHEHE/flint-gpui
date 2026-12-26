//! The app's end of the socket: hands each call to the UI and carries the answer back.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use tokio::sync::{oneshot, Semaphore};

use super::socket::{Listener, Stream};
use super::{Answer, Request, MAX_LINE};

const MAX_CALLS: usize = 16;
/// The bridge has its request ready when it connects.
const REQUEST_LIMIT: Duration = Duration::from_secs(10);

/// One tool call. `reply` closes when the caller cancels or goes away.
#[derive(Debug)]
pub struct Incoming {
    pub tool: String,
    pub arguments: serde_json::Value,
    pub client: String,
    pub reply: oneshot::Sender<Answer>,
}

/// The socket exists as long as this does.
pub struct Server {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(dir: &Path, calls: async_channel::Sender<Incoming>) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _inside = runtime.enter();
            Listener::bind(dir)?
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("flint-mcp".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = accept_all(listener, calls) => {}
                        _ = stopped => {}
                    }
                });
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn accept_all(mut listener: Listener, calls: async_channel::Sender<Incoming>) {
    let slots = Arc::new(Semaphore::new(MAX_CALLS));
    loop {
        let stream = match listener.accept().await {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "a program could not connect for a tool call");
                // Out of file handles, for example: do not spin.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (calls, slot) = (calls.clone(), slots.clone().try_acquire_owned());
        tokio::spawn(async move {
            let calls = slot.is_ok().then_some(calls);
            if let Err(error) = serve_one(stream, calls).await {
                tracing::debug!(%error, "a tool call ended early");
            }
            drop(slot);
        });
    }
}

/// `calls` is `None` when too many run already.
async fn serve_one(
    stream: Stream,
    calls: Option<async_channel::Sender<Incoming>>,
) -> io::Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let answer = match calls {
        None => Answer::error("Too many calls run at once. Try again when one is done."),
        Some(calls) => match read_request(&mut reader).await? {
            None => Answer::error("Flint did not understand the call. Restart the agent."),
            // The bridge sends nothing more, so the read ends only when it goes away. That
            // drops the receiver of the answer, and the app sees that nobody waits.
            Some(request) => tokio::select! {
                answer = answer_to(request, calls) => answer,
                _ = reader.read_u8() => return Ok(()),
            },
        },
    };
    let mut line = serde_json::to_vec(&answer)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    // The bridge closes once it has the answer. Closing first can lose what it has not read.
    let mut sink = tokio::io::sink();
    let rest = tokio::io::copy(&mut reader, &mut sink);
    tokio::time::timeout(REQUEST_LIMIT, rest).await??;
    Ok(())
}

/// `None` when it is not a request.
async fn read_request(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Request>> {
    let mut line = Vec::new();
    let mut limited = reader.take(MAX_LINE as u64);
    let read = limited.read_until(b'\n', &mut line);
    tokio::time::timeout(REQUEST_LIMIT, read).await??;
    if line.last() != Some(&b'\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_slice(&line).ok())
}

async fn answer_to(request: Request, calls: async_channel::Sender<Incoming>) -> Answer {
    let (reply, answered) = oneshot::channel();
    let incoming = Incoming {
        tool: request.tool,
        arguments: request.arguments,
        client: request.client,
        reply,
    };
    let _ = calls.send(incoming).await;
    answered.await.unwrap_or_else(|_| {
        Answer::error(
            "Flint stopped this call: the vault was locked, or access to this host was turned \
             off. A command that had started may still run on the host.",
        )
    })
}
