//! The SSH agents the user can pick instead of the system's own.

use std::path::PathBuf;

use flint_core::ssh_agent::AgentSocket;

use crate::import::expand_path;
use crate::key;

/// Where these agents listen, by their own documentation.
const KNOWN: &[(&str, &str)] = &[
    #[cfg(target_os = "macos")]
    (
        "1Password",
        "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock",
    ),
    #[cfg(target_os = "macos")]
    (
        "Secretive",
        "~/Library/Containers/com.maxgoedjen.Secretive.SecretAgent/Data/socket.ssh",
    ),
    #[cfg(target_os = "macos")]
    (
        "Bitwarden",
        "~/Library/Containers/com.bitwarden.desktop/Data/.bitwarden-ssh-agent.sock",
    ),
    #[cfg(not(target_os = "macos"))]
    ("1Password", "~/.1password/agent.sock"),
    #[cfg(not(target_os = "macos"))]
    (
        "Bitwarden",
        "~/snap/bitwarden/current/.bitwarden-ssh-agent.sock",
    ),
    #[cfg(not(target_os = "macos"))]
    (
        "Bitwarden",
        "~/.var/app/com.bitwarden.desktop/data/.bitwarden-ssh-agent.sock",
    ),
    ("Bitwarden", "~/.bitwarden-ssh-agent.sock"),
];

/// Stands for the name of any other agent. `tr_error` translates it.
pub const CHOSEN_AGENT: &str = key!("The chosen agent");

/// Name and path of every known agent that has its socket on this computer.
pub fn installed() -> Vec<(&'static str, &'static str)> {
    KNOWN
        .iter()
        .copied()
        .filter(|(_, path)| expand_path(path).exists())
        .collect()
}

/// The name of the known agent at this path, as it is saved in the settings.
pub fn known_name(path: &str) -> Option<&'static str> {
    KNOWN
        .iter()
        .find(|(_, known)| *known == path)
        .map(|(name, _)| *name)
}

/// What a saved choice means to the core; `None` is the system's agent. An empty path stays
/// a choice, so signing in fails instead of using keys the user did not pick.
pub fn socket(choice: Option<&str>) -> Option<AgentSocket> {
    let path = choice?.trim();
    Some(AgentSocket {
        name: known_name(path).unwrap_or(CHOSEN_AGENT).to_string(),
        path: match path {
            "" => PathBuf::new(),
            path => expand_path(path),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_becomes_a_named_socket() {
        assert_eq!(socket(None), None);

        let (name, path) = KNOWN[0];
        let known = socket(Some(path)).unwrap();
        assert_eq!(known.name, name);

        let home = dirs::home_dir().unwrap();
        assert_eq!(known.path, home.join(&path[2..]));
        let own = socket(Some(" ~/my agent.sock ")).unwrap();
        assert_eq!(own.name, "The chosen agent");
        assert_eq!(own.path, home.join("my agent.sock"));
    }

    #[test]
    fn other_without_a_path_is_not_the_system_agent() {
        let empty = socket(Some("")).unwrap();
        assert_eq!(empty.path, PathBuf::new());
    }
}
