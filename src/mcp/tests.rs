//! The bridge, the socket and the server together, with a stand-in for the hosts.

use std::path::{Path, PathBuf};
use std::time::Duration;

use flint_core::remote_command::CommandOutput;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::io::{DuplexStream, Lines, ReadHalf, WriteHalf};

use super::calls::{output_text, Action, Call};
use super::server::{Incoming, Server};
use super::{bridge, socket, Answer};

const HOST: &str = "3e0b5f0a-9b0e-4c55-8f8a-0f3f5a1d2c3b";

/// An agent at the other end of a bridge.
struct Agent {
    input: Option<WriteHalf<DuplexStream>>,
    output: Lines<BufReader<ReadHalf<DuplexStream>>>,
    bridge: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Agent {
    fn new(dir: &Path) -> Self {
        let (near, far) = tokio::io::duplex(1024);
        let (reader, writer) = tokio::io::split(far);
        let bridge = tokio::spawn(bridge::serve(reader, writer, PathBuf::from(dir)));
        let (output, input) = tokio::io::split(near);
        Self {
            input: Some(input),
            output: BufReader::new(output).lines(),
            bridge,
        }
    }

    async fn send(&mut self, message: Value) {
        let input = self.input.as_mut().unwrap();
        input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.output.next_line());
        let line = line.await.expect("no answer in time").unwrap();
        serde_json::from_str(&line.expect("the bridge ended")).unwrap()
    }

    async fn initialize(&mut self) {
        let params = json!({ "protocolVersion": "2025-11-25", "clientInfo": { "name": "e2e" } });
        self.send(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params }))
            .await;
        assert_eq!(self.next().await["id"], 0);
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
    }

    async fn call(&mut self, id: u64, tool: &str, arguments: Value) {
        let params = json!({ "name": tool, "arguments": arguments });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params }))
            .await;
    }

    async fn run(&mut self, id: u64, command: &str) {
        self.call(
            id,
            "run_command",
            json!({ "host": HOST, "command": command }),
        )
        .await;
    }

    async fn cancel(&mut self, id: u64) {
        let params = json!({ "requestId": id });
        self.send(json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled", "params": params
        }))
        .await;
    }
}

fn text(message: &Value) -> &str {
    message["result"]["content"][0]["text"].as_str().unwrap()
}

/// Answers `echo` like a host would, and never answers `sleep`.
fn fake_host(incoming: Incoming) -> Option<Incoming> {
    let answer = match Call::parse(&incoming.tool, incoming.arguments.clone()) {
        Err(error) => Answer::error(error),
        Ok(Call::ListHosts) => Answer::ok(format!("[{{\"id\":\"{HOST}\"}}]")),
        Ok(Call::OnHost(_, Action::Run { command, .. })) if command == "sleep" => {
            return Some(incoming)
        }
        Ok(Call::OnHost(_, action)) => Answer::ok(output_text(&CommandOutput {
            stdout: format!("{} by {}", action.subject(), incoming.client),
            exit_code: Some(0),
            ..Default::default()
        })),
    };
    let _ = incoming.reply.send(answer);
    None
}

fn start(dir: &Path) -> (Server, async_channel::Receiver<Incoming>) {
    let (calls, incoming) = async_channel::unbounded();
    (Server::start(dir, calls).unwrap(), incoming)
}

#[tokio::test]
async fn a_command_goes_to_the_host_and_its_output_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let (server, incoming) = start(dir.path());
    let hosts = tokio::spawn(async move {
        let mut waiting = Vec::new();
        while let Ok(call) = incoming.recv().await {
            waiting.extend(fake_host(call));
        }
    });
    let mut agent = Agent::new(dir.path());
    agent.initialize().await;

    agent.call(1, "list_hosts", json!({})).await;
    assert!(text(&agent.next().await).contains(HOST));
    agent.run(2, "uptime\n'привет'").await;
    let answer = agent.next().await;
    assert_eq!(
        (&answer["id"], &answer["result"]["isError"]),
        (&json!(2), &json!(false))
    );
    let output: Value = serde_json::from_str(text(&answer)).unwrap();
    assert_eq!(output["stdout"], "uptime\n'привет' by e2e");
    agent.call(3, "read_file", json!({ "host": HOST })).await;
    assert_eq!(agent.next().await["result"]["isError"], true);

    // The largest file there can be, in its longest spelling.
    let content = "\u{1}".repeat(1024 * 1024);
    let write = json!({ "host": HOST, "path": "/a", "content": content });
    agent.call(4, "write_file", write).await;
    assert_eq!(agent.next().await["result"]["isError"], false);

    // Two at once: the second does not wait for the first.
    agent.run(5, "sleep").await;
    agent.run(6, "echo").await;
    assert_eq!(agent.next().await["id"], 6);

    drop(server);
    let stopped = agent.next().await;
    assert_eq!(
        (&stopped["id"], &stopped["result"]["isError"]),
        (&json!(5), &json!(true))
    );
    hosts.await.unwrap();
}

#[tokio::test]
async fn a_cancelled_call_is_not_answered_and_the_app_hears_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_server, incoming) = start(dir.path());
    let mut agent = Agent::new(dir.path());
    agent.initialize().await;
    agent.run(1, "sleep").await;
    let mut call = incoming.recv().await.unwrap();
    assert!(!call.reply.is_closed());

    agent.cancel(99).await;
    agent.cancel(1).await;
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, call.reply.closed())
        .await
        .unwrap();
    // The next answer is the one of the next request.
    agent
        .send(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }))
        .await;
    assert_eq!(agent.next().await["id"], 2);

    // The program goes away with a call running.
    agent.run(3, "sleep").await;
    let mut call = incoming.recv().await.unwrap();
    agent.input.take().unwrap().shutdown().await.unwrap();
    tokio::time::timeout(limit, call.reply.closed())
        .await
        .unwrap();
    tokio::time::timeout(limit, agent.bridge)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_bridge_lives_on_while_the_app_is_closed_and_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut agent = Agent::new(dir.path());
    agent.initialize().await;
    agent.run(1, "echo").await;
    let answer = agent.next().await;
    assert_eq!(answer["result"]["isError"], true);
    assert!(text(&answer).contains("Settings > AI agents"));

    for id in [2, 3] {
        let (server, incoming) = start(dir.path());
        agent.run(id, "echo").await;
        fake_host(incoming.recv().await.unwrap());
        assert_eq!(agent.next().await["result"]["isError"], false);
        drop(server);
    }
    agent.run(4, "echo").await;
    assert_eq!(agent.next().await["result"]["isError"], true);
}

#[tokio::test]
async fn a_program_that_skips_the_bridge_gets_no_further() {
    let dir = tempfile::tempdir().unwrap();
    let (_server, incoming) = start(dir.path());
    let mut stream = socket::connect(dir.path()).await.unwrap();
    stream.write_all(b"{\"tool\":1}\n").await.unwrap();
    let mut answer = String::new();
    let mut stream = BufReader::new(stream);
    stream.read_line(&mut answer).await.unwrap();
    assert!(serde_json::from_str::<Answer>(&answer).unwrap().is_error);
    assert!(incoming.is_empty());

    // Seventeen at once: sixteen wait for the app, and one is refused.
    let mut agent = Agent::new(dir.path());
    agent.initialize().await;
    for id in 1..=17 {
        agent.run(id, "sleep").await;
    }
    assert!(text(&agent.next().await).contains("Too many"));
}

#[test]
fn the_setup_line_survives_a_shell() {
    let line = super::setup_command("/Applications/Flint.app/Contents/MacOS/flint");
    let expected = "claude mcp add flint -- /Applications/Flint.app/Contents/MacOS/flint mcp";
    assert_eq!(line, expected);
    #[cfg(unix)]
    for path in ["/My Apps/flint", "/it's $HOME/`id`/\"flint\"", "/a\\b;c"] {
        let command = super::setup_command(path).replace("claude mcp add flint -- ", "printf %s ");
        let command = command.strip_suffix(" mcp").unwrap();
        let output = std::process::Command::new("sh")
            .args(["-c", command])
            .output();
        assert_eq!(String::from_utf8(output.unwrap().stdout).unwrap(), path);
    }
}
