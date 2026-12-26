//! The four tools: what a call may contain, and how its result is written for the agent.

use std::time::Duration;

use flint_core::remote_command::CommandOutput;
use flint_core::ssh::FileHead;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

/// Longer ones cannot be read in a question, and some systems refuse them.
const MAX_COMMAND: usize = 32 * 1024;
const MAX_PATH: usize = 4096;
pub const MAX_READ: usize = 256 * 1024;
const MAX_WRITE: usize = 1024 * 1024;
const MAX_OUTPUT: usize = 64 * 1024;
/// Errors are mostly at the end of a build, and must not lose their place to a long stdout.
const MAX_STDERR: usize = 16 * 1024;
const DEFAULT_TIMEOUT: u64 = 60;
const MAX_TIMEOUT: u64 = 600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    ListHosts,
    OnHost(Uuid, Action),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Run { command: String, timeout: Duration },
    Read { path: String },
    Write { path: String, content: String },
}

impl Action {
    pub fn tool(&self) -> &'static str {
        match self {
            Self::Run { .. } => "run_command",
            Self::Read { .. } => "read_file",
            Self::Write { .. } => "write_file",
        }
    }

    /// The command or the path.
    pub fn subject(&self) -> &str {
        match self {
            Self::Run { command, .. } => command,
            Self::Read { path } | Self::Write { path, .. } => path,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArguments {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArguments {
    host: Uuid,
    command: String,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArguments {
    host: Uuid,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArguments {
    host: Uuid,
    path: String,
    content: String,
}

impl Call {
    /// The error is written for the agent.
    pub fn parse(tool: &str, arguments: Value) -> Result<Self, String> {
        let call = match tool {
            "list_hosts" => {
                read::<NoArguments>(arguments)?;
                Self::ListHosts
            }
            "run_command" => {
                let run: RunArguments = read(arguments)?;
                let timeout = run.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT);
                let action = Action::Run {
                    command: run.command,
                    timeout: Duration::from_secs(timeout.clamp(1, MAX_TIMEOUT)),
                };
                Self::OnHost(run.host, action)
            }
            "read_file" => {
                let read: ReadArguments = read(arguments)?;
                Self::OnHost(read.host, Action::Read { path: read.path })
            }
            "write_file" => {
                let write: WriteArguments = read(arguments)?;
                let action = Action::Write {
                    path: write.path,
                    content: write.content,
                };
                Self::OnHost(write.host, action)
            }
            _ => return Err("This flint does not know that tool.".to_string()),
        };
        if let Self::OnHost(_, action) = &call {
            check(action)?;
        }
        Ok(call)
    }
}

fn read<T: serde::de::DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| format!("Invalid arguments: {error}"))
}

fn check(action: &Action) -> Result<(), String> {
    let (name, limit) = match action {
        Action::Run { .. } => ("command", MAX_COMMAND),
        Action::Read { .. } | Action::Write { .. } => ("path", MAX_PATH),
    };
    let subject = action.subject();
    if subject.trim().is_empty() {
        return Err(format!("The {name} is empty."));
    }
    if subject.contains('\0') {
        return Err(format!("The {name} has a null character."));
    }
    if subject.len() > limit {
        return Err(format!("The {name} is longer than {limit} bytes."));
    }
    match action {
        Action::Write { content, .. } if content.len() > MAX_WRITE => {
            Err("The content is larger than 1 MB.".to_string())
        }
        _ => Ok(()),
    }
}

pub fn output_text(output: &CommandOutput) -> String {
    let stderr = head(&output.stderr, MAX_STDERR);
    let stdout = head(&output.stdout, MAX_OUTPUT - stderr.len());
    let mut result = json!({
        "exit_code": output.exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "truncated": false,
    });
    let mut cut = Vec::new();
    for (name, kept, whole) in [
        ("stdout", stdout.len(), output.stdout.len()),
        ("stderr", stderr.len(), output.stderr.len()),
    ] {
        if kept < whole {
            cut.push(format!("{name}: only the first {kept} bytes are here."));
        }
    }
    if output.is_truncated {
        cut.push("The command printed more than flint keeps.".to_string());
    }
    if !cut.is_empty() {
        result["truncated"] = json!(true);
        result["note"] = json!(cut.join(" "));
    }
    result.to_string()
}

fn head(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

/// Never a part of a file: an agent that writes it back would cut the file.
pub fn file_text(file: FileHead) -> Result<String, String> {
    if file.bytes.len() > MAX_READ || file.size > MAX_READ as u64 {
        return Err("The file is larger than 256 KB. Read a part of it with a command.".into());
    }
    let is_binary = file.bytes.contains(&0);
    match String::from_utf8(file.bytes) {
        Ok(text) if !is_binary => Ok(text),
        _ => Err("This is a binary file.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "3e0b5f0a-9b0e-4c55-8f8a-0f3f5a1d2c3b";

    fn error(tool: &str, arguments: Value) -> String {
        Call::parse(tool, arguments).unwrap_err()
    }

    #[test]
    fn arguments_are_checked() {
        let host = Uuid::parse_str(HOST).unwrap();
        let run =
            |timeout: Value| json!({"host": HOST, "command": "uptime", "timeout_seconds": timeout});
        for (given, seconds) in [
            (json!(null), 60),
            (json!(5), 5),
            (json!(0), 1),
            (json!(9999), 600),
        ] {
            let action = Action::Run {
                command: "uptime".into(),
                timeout: Duration::from_secs(seconds),
            };
            let call = Call::parse("run_command", run(given)).unwrap();
            assert_eq!(call, Call::OnHost(host, action));
        }
        assert_eq!(Call::parse("list_hosts", json!({})), Ok(Call::ListHosts));

        assert!(error("run_command", run(json!("5"))).contains("Invalid arguments"));
        assert!(error("run_command", json!({"command": "ls"})).contains("host"));
        assert!(error("run_command", json!({"host": "web", "command": "ls"})).contains("Invalid"));
        let sudo = json!({"host": HOST, "command": "ls", "sudo": true});
        assert!(error("run_command", sudo).contains("sudo"));
        assert!(error("list_hosts", json!({"all": true})).contains("all"));
        for command in ["", " \n", "a\0b", &"x".repeat(MAX_COMMAND + 1)] {
            error("run_command", json!({"host": HOST, "command": command}));
        }
        for path in ["", "a\0b", &"x".repeat(MAX_PATH + 1)] {
            error("read_file", json!({"host": HOST, "path": path}));
        }
        let content = "x".repeat(MAX_WRITE + 1);
        let write = json!({"host": HOST, "path": "/a", "content": content});
        assert!(error("write_file", write).contains("1 MB"));
        error("delete_host", json!({}));
    }

    fn output(stdout: String, stderr: String) -> CommandOutput {
        CommandOutput {
            stdout,
            stderr,
            exit_code: Some(3),
            is_truncated: false,
        }
    }

    fn written(output: &CommandOutput) -> Value {
        serde_json::from_str(&output_text(output)).unwrap()
    }

    #[test]
    fn short_output_is_whole() {
        let result = written(&output("out".into(), "err".into()));
        let expected = json!({
            "exit_code": 3, "stdout": "out", "stderr": "err", "truncated": false
        });
        assert_eq!(result, expected);
    }

    #[test]
    fn long_output_is_cut_between_characters_and_says_so() {
        // Three bytes each, and neither limit is a multiple of three.
        let result = written(&output("你".repeat(40_000), "好".repeat(10_000)));
        let (stdout, stderr) = (&result["stdout"], &result["stderr"]);
        let (stdout, stderr) = (stdout.as_str().unwrap(), stderr.as_str().unwrap());
        assert_eq!(stderr.len(), MAX_STDERR - 1);
        assert!((MAX_OUTPUT - 4..=MAX_OUTPUT).contains(&(stdout.len() + stderr.len())));
        assert!(stdout.chars().all(|c| c == '你') && stderr.chars().all(|c| c == '好'));
        assert_eq!(result["truncated"], true);
        let note = result["note"].as_str().unwrap();
        assert!(note.contains(&format!("stdout: only the first {} bytes", stdout.len())));
        assert!(note.contains("stderr"));

        let mut cut_before = output("a".into(), String::new());
        cut_before.is_truncated = true;
        assert_eq!(written(&cut_before)["truncated"], true);
    }

    #[test]
    fn only_whole_text_files_are_read() {
        let file = |bytes: Vec<u8>, size: u64| file_text(FileHead { bytes, size });
        assert_eq!(file("при".into(), 6), Ok("при".to_string()));
        // Files in /proc have no size.
        assert_eq!(file(b"MemTotal".to_vec(), 0), Ok("MemTotal".to_string()));
        assert!(file(vec![b'a'; MAX_READ], MAX_READ as u64).is_ok());
        assert!(file(vec![b'a'; MAX_READ + 1], 0).is_err());
        assert!(file(b"start".to_vec(), MAX_READ as u64 + 1).is_err());
        assert!(file(b"a\0b".to_vec(), 3).is_err());
        assert!(file(vec![0xff, 0xfe], 2).is_err());
    }
}
