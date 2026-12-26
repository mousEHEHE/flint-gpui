//! `flint mcp` itself: reads messages, answers what it can, and relays tool calls to the app.
//! Every call has a connection of its own, so a restart of the app is noticed by nobody and
//! closing the connection is all it takes to cancel.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::protocol::{Era, Session, Step};
use super::{socket, Answer, Request, MAX_LINE};

const CONNECT_LIMIT: Duration = Duration::from_secs(5);

const NOT_REACHED: &str = "Flint is not running, or AI agents are turned off in it. Ask the \
    user to open flint, unlock it, and turn on Settings > AI agents. Then try again.";
const NO_ANSWER: &str = "Flint closed before it answered. The call may have been carried out, \
    wholly or in part.";

/// Runs until the agent closes stdin. Only protocol messages go to stdout.
pub fn run() -> ! {
    let Some(dir) = super::socket_dir() else {
        eprintln!("flint: could not find the folder of the app's data");
        std::process::exit(1);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let served = runtime
        .and_then(|runtime| runtime.block_on(serve(tokio::io::stdin(), tokio::io::stdout(), dir)));
    // Exits here: a read of stdin that still waits would hold up the end of the runtime.
    match served {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            eprintln!("flint: {error}");
            std::process::exit(1);
        }
    }
}

pub(super) async fn serve(
    reader: impl AsyncRead + Send + Unpin + 'static,
    mut writer: impl AsyncWrite + Unpin,
    dir: PathBuf,
) -> io::Result<()> {
    let (line_tx, mut lines) = mpsc::channel(1);
    let reading = tokio::spawn(read_lines(reader, line_tx));
    let (done_tx, mut done) = mpsc::unbounded_channel::<(String, Era, Answer)>();
    let mut session = Session::default();
    let mut running: HashMap<String, (serde_json::Value, AbortHandle)> = HashMap::new();

    loop {
        let message = tokio::select! {
            line = lines.recv() => match line {
                None => break,
                Some(line) => match session.step(&line, |id| running.contains_key(id)) {
                    Step::Nothing => None,
                    Step::Answer(message) => Some(message),
                    Step::Cancel(id) => {
                        if let Some((_, call)) = running.remove(&id) {
                            call.abort();
                        }
                        None
                    }
                    Step::Call { id, era, request } => {
                        let (key, dir, done) = (id.to_string(), dir.clone(), done_tx.clone());
                        let call = tokio::spawn({
                            let key = key.clone();
                            async move {
                                let answer = relay(&dir, &request).await;
                                let _ = done.send((key, era, answer));
                            }
                        });
                        running.insert(key, (id, call.abort_handle()));
                        None
                    }
                },
            },
            // The answer to a cancelled call finds no entry and is not sent.
            Some((key, era, answer)) = done.recv() => running
                .remove(&key)
                .map(|(id, _)| era.tool_result(id, answer)),
        };
        if let Some(message) = message {
            let mut line = serde_json::to_vec(&message)?;
            line.push(b'\n');
            writer.write_all(&line).await?;
            writer.flush().await?;
        }
    }
    for (_, call) in running.values() {
        call.abort();
    }
    reading.await.map_err(io::Error::other)?
}

/// Ends with the input, or with a line no message can be as long as.
async fn read_lines(
    reader: impl AsyncRead + Unpin,
    lines: mpsc::Sender<Vec<u8>>,
) -> io::Result<()> {
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = Vec::new();
        let mut limited = (&mut reader).take(MAX_LINE as u64);
        if limited.read_until(b'\n', &mut line).await? == 0 {
            return Ok(());
        }
        if line.len() == MAX_LINE && !line.ends_with(b"\n") {
            return Err(io::Error::other(
                "the agent sent a message that is too long",
            ));
        }
        if lines.send(line).await.is_err() {
            return Ok(());
        }
    }
}

async fn relay(dir: &Path, request: &Request) -> Answer {
    let stream = tokio::time::timeout(CONNECT_LIMIT, socket::connect(dir)).await;
    let Ok(Ok(stream)) = stream else {
        return Answer::error(NOT_REACHED);
    };
    exchange(stream, request)
        .await
        .unwrap_or_else(|_| Answer::error(NO_ANSWER))
}

async fn exchange(stream: socket::Stream, request: &Request) -> io::Result<Answer> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    // Refused calls are answered before the request is read, which can break the writing.
    let written = writer.write_all(&line).await;
    let mut answer = Vec::new();
    BufReader::new(reader)
        .take(MAX_LINE as u64)
        .read_until(b'\n', &mut answer)
        .await?;
    if answer.is_empty() {
        written?;
    }
    Ok(serde_json::from_slice(&answer)?)
}
