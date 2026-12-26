//! `flint mcp`: lets a coding agent run commands and move files on the hosts the user allowed.
//!
//! The agent starts this binary with `mcp`, which speaks the Model Context Protocol on stdin
//! and stdout ([`bridge`], [`protocol`]) and knows nothing about hosts. Each tool call goes over
//! a local socket ([`socket`]) to the running app ([`server`]), and only the app decides
//! (`ui::agent_service`, with the rules in [`gate`]).

pub mod bridge;
pub mod calls;
pub mod escape;
pub mod gate;
mod protocol;
pub mod server;
mod socket;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A text file of 1 MB can grow to six times that as JSON.
const MAX_LINE: usize = 8 * 1024 * 1024;

/// What the bridge sends to the app: one line, on a connection of its own.
#[derive(Debug, Serialize, Deserialize)]
struct Request {
    tool: String,
    arguments: serde_json::Value,
    /// The name the calling program gives itself.
    client: String,
}

/// What the agent gets back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    pub is_error: bool,
}

impl Answer {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// The folder of the socket, next to the vault.
pub fn socket_dir() -> Option<PathBuf> {
    crate::vault::app_data_dir().map(|dir| dir.join("mcp"))
}

/// What a user types to add this binary to Claude Code.
pub fn setup_command(binary: &str) -> String {
    format!("claude mcp add flint -- {} mcp", quoted(binary))
}

#[cfg(unix)]
fn quoted(path: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(is_plain) {
        return path.to_string();
    }
    format!("'{}'", path.replace('\'', r"'\''"))
}

/// A Windows path cannot hold a quote.
#[cfg(windows)]
fn quoted(path: &str) -> String {
    format!("\"{path}\"")
}
