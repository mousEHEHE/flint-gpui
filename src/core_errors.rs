//! Errors of flint-core and of our own lower layers are English text. Here they get
//! their Russian on the way to the screen; what is not listed stays English.

use std::fmt::Display;

use crate::i18n::{fill, next_name, tr, tr_known};
use crate::key;
#[cfg(unix)]
use crate::ssh_agents::CHOSEN_AGENT;
use crate::ui::server_session::capitalize_first;

/// Listed for the test that looks for texts without a translation.
const _: &[&str] = &[
    key!("A code secret has only the letters A to Z and the digits 2 to 7."),
    key!("Codes that count up (HOTP) do not work here, only timed ones (TOTP)."),
    key!("GitHub sign-in was declined"),
    key!("GitHub sign-in was not finished in time"),
    key!("HTTP proxy authentication failed (407)"),
    key!("HTTP proxy closed the connection"),
    key!("Sudo cannot take this password: it is too long or has a line break."),
    key!("Sudo did not answer in time."),
    key!("Sudo does not let this user open files as root."),
    key!("Sudo wants a password."),
    key!("The algorithm must be SHA1, SHA256 or SHA512."),
    key!("The code must have 6 to 8 digits."),
    key!("The code secret is empty or too short."),
    key!("The connection is closed."),
    key!("The link has no secret in it."),
    key!("The period must be 15 to 120 seconds."),
    key!("The sign-in expired. Sign in with GitHub again."),
    key!("This GitHub account already has a flint account. Sign in with GitHub again."),
    key!("This host has no sftp-server to run as root."),
    key!("This host has no sudo."),
    key!("This host lets sudo run only in a terminal (requiretty)."),
    key!("This link cannot be read."),
    key!("This server only knows old, weak algorithms. Turn on “Old servers and routers” in Settings > Sidebar & panels, then “Allow old encryption” in this host's settings."),
    key!("This link is not a one-time code link (otpauth://totp/...)."),
    key!("This text is too long for a code secret."),
    key!("Too many wrong passwords. Try again in an hour."),
    key!("Wrong password for this account."),
    key!("The host closed the connection."),
    key!("The host refused to show its windows here. Its sshd_config needs “X11Forwarding yes”, and xauth must be installed on it."),
    key!("A program on the host wants to open a window, but no X server answers on this computer. Install an X server and start it."),
    key!("The root session ended."),
    key!("Wrong password."),
    key!("You stopped reconnecting."),
    key!("a member has a malformed key"),
    key!("a member's keys changed"),
    key!("a roster does not follow the one before it"),
    key!("a roster has no single owner"),
    key!("a roster is malformed"),
    key!("a roster signature is wrong"),
    key!("a team has at most 10 vaults"),
    key!("a vault is missing"),
    key!("a vault key did not arrive or does not open"),
    key!("a vault key is missing on this device"),
    key!("a vault key is not the one the roster names"),
    key!("a vault name has 1 to 60 characters"),
    key!("agent signing failed"),
    key!("authentication canceled"),
    key!("connection closed"),
    key!("could not find the config directory"),
    key!("enter your master password to set up team keys"),
    key!("host key verification failed"),
    key!("Connection reset by peer (os error 54)"),
    key!("Directory not empty (os error 66)"),
    key!("Failure: Failure"),
    key!("File exists (os error 17)"),
    key!("Is a directory (os error 21)"),
    key!("No space left on device (os error 28)"),
    key!("No such file or directory (os error 2)"),
    key!("No such file: No such file"),
    key!("No common MAC algorithm"),
    key!("No common compression algorithm"),
    key!("No common key algorithm"),
    key!("No common key cipher"),
    key!("No common key exchange algorithm"),
    key!("Permission denied (os error 13)"),
    key!("Permission denied: Permission denied"),
    key!("Read-only file system (os error 30)"),
    key!("The server refused the sign-in. If it was the one-time code that flint filled in, check that the clock of this computer is right."),
    key!("a ProxyCommand is not a network proxy"),
    key!("a copy between servers cannot go on halfway"),
    key!("a file with this name has appeared or changed there since the transfer began; rename or move it, then try again"),
    key!("a local terminal is not available on Windows yet"),
    key!("incorrect passphrase for the private key"),
    key!("it prints too much"),
    key!("its answer is too long"),
    key!("malformed HTTP proxy response"),
    key!("HTTP proxy response header too large"),
    key!("preview closed"),
    key!("sftp channel closed"),
    key!("the disk is too slow"),
    key!("sftp reply dropped"),
    key!("sftp-server ended"),
    key!("ss, netstat and lsof are missing or do not work here."),
    key!("sudo ended without a word"),
    key!("unexpected output"),
    key!("the connection to the source server was lost"),
    key!("the server has no SFTP"),
    key!("the server refused to listen: check AllowTcpForwarding, and GatewayPorts for a non-loopback address, in its sshd_config"),
    key!("invalid master password"),
    key!("invalid recovery phrase"),
    key!("it allows no commands"),
    key!("no more sessions on this connection (MaxSessions)"),
    key!("no such member"),
    key!("no such vault"),
    key!("no Termius key in Credential Manager"),
    key!("not a regular file"),
    key!("only the owner and admins can change the team"),
    key!("only the owner can hand the team to a member"),
    key!("only versions 2 and 3 are known"),
    key!("refused to open a tunnel: TCP forwarding is not allowed there"),
    key!("sign-in was cancelled"),
    key!("the SSH agent holds no keys"),
    key!("the account asks for key settings this build refuses to use"),
    key!("the backup file is damaged"),
    key!("the build on the server is not signed by the flint developer"),
    key!("the connection is closed"),
    key!("the copy on the server has a wrong size"),
    key!("the file changed during the download"),
    key!("the file changed during the upload"),
    key!("the file does not match the checksum the server announced, so it was not kept"),
    key!("the file is larger than flint accepts"),
    key!("the file is not the size the server announced, so it was not kept"),
    key!("the first vault of a team cannot be deleted"),
    key!("the host did not answer in time"),
    key!("the invite was not made on this device"),
    key!("the inviter's confirmation matches no roster"),
    key!("the join request has a malformed key"),
    key!("the master password cannot be empty"),
    key!("the master password was changed while this change was being prepared"),
    key!("the private key is encrypted, enter its passphrase"),
    key!("the remote file got shorter during the download"),
    key!("the roster chain has a gap"),
    key!("the roster lists this account with other keys"),
    key!("the saved key no longer opens the vault"),
    key!("the server refused the sign-in with a one-time code. Check that the clock of this computer is right"),
    key!("the server rejected the authentication answers"),
    key!("the server sent an answer flint does not understand"),
    key!("the server's history of the team does not match what this account saw"),
    key!("the signer is unknown"),
    key!("the sync server sent an answer flint does not understand"),
    key!("the team is not known on this device"),
    key!("the team keys on the server do not open"),
    key!("this PuTTY key is protected by a passphrase"),
    key!("this SSH key is no longer in the vault"),
    key!("this account is not in the roster"),
    key!("this backup was made by a newer version of flint. Update flint to open it"),
    key!("this belongs to a team vault that is not open here. Sign in to restore it"),
    key!("this build is no longer on the server"),
    key!("this group is no longer in the vault"),
    key!("this host is no longer in the vault"),
    key!("this is no longer in Recently deleted"),
    key!("this certificate is for a host, not for signing in"),
    key!("this certificate is for another key"),
    key!("this file is not an SSH certificate"),
    key!("this is not a flint backup"),
    key!("this is not a flint invite link"),
    key!("this proxy is no longer in the vault"),
    key!("this snippet is no longer in the vault"),
    key!("transfer canceled"),
    key!("unrecognized key format (is this a PEM file?)"),
    key!("wrong backup password"),
    key!("wrong passphrase for this PuTTY key"),
    key!("wrong password"),
];

/// Texts with values in them. The first that fits wins, so the longest stand first.
const TEMPLATES: &[&str] = &[
    key!(
        "the server rejected this key for user '{user}'. Its certificate is valid only from {date}"
    ),
    key!("the server rejected this key for user '{user}'. Its certificate expired on {date}"),
    key!("A program on the host wants to open a window, but no X server answers on this computer. Install {name} and start it."),
    key!("'{name}' is a team host with a ProxyCommand, and flint never runs one from a team."),
    key!("{path} is written, but the rest of the old file could not be cut off: {reason}"),
    key!("'{name}' uses an encrypted key. Save its passphrase with the key in Settings."),
    key!("the server did not answer the listen request within {seconds}s"),
    key!("The address or user of '{name}' has characters its ProxyCommand cannot take."),
    key!("the server accepted none of the {count} key(s) offered by the SSH agent"),
    key!("that would put this host behind more than {count} jump hosts"),
    key!("SSH key for '{name}' not found. Reassign it in Settings."),
    key!("The saved passphrase no longer decrypts '{name}'s key."),
    key!("'{name}' points at a jump host that no longer exists"),
    key!("the backup password needs at least {count} characters"),
    key!("replace {path}: {reason}; the previous version is kept as {old}"),
    key!("jump host '{host}' did not open a tunnel within {seconds}s"),
    key!("the server rejected this key for user '{user}'"),
    key!("this PuTTY key file cannot be read: {reason}"),
    key!("the host refused to run a command: {reason}"),
    key!("Windows Hello did not verify you ({reason})"),
    key!("'{name}' would be reached through itself"),
    key!("'{name}' is behind more than {count} jump hosts"),
    key!("could not start the ProxyCommand: {reason}"),
    key!("{path} is neither a file nor a directory"),
    key!("The bases of theme \"{theme}\" form a loop"),
    key!("{path} exists and is not a regular file"),
    key!("the theme could not be saved ({reason})."),
    key!("could not wait for the browser: {reason}"),
    key!("the team could not be verified: {reason}"),
    key!("authentication timed out after {seconds}s"),
    key!("the server answered with status {status}"),
    key!("the copy could not be saved ({reason})."),
    key!("SSH handshake timed out after {seconds}s"),
    key!("jump host '{host}' could not reach {address}: {reason}"),
    key!("the file could not be read ({reason})."),
    key!("the file is not valid JSON ({reason})."),
    key!("Could not open files as root: {reason}"),
    key!("invalid private key format: {reason}"),
    key!("could not reach the server: {reason}"),
    key!("unsupported vault version: {version}"),
    key!("HTTP proxy refused tunnel: {reason}"),
    key!("failed to initialize SFTP: {reason}"),
    key!("Could not save the vault: {reason}"),
    key!("vault file is corrupted: {reason}"),
    key!("could not save the file: {reason}"),
    key!("failed to open channel: {reason}"),
    key!("SSH agent unavailable: {reason}"),
    key!("flint may not write to {folder}"),
    key!("agent did not respond: {reason}"),
    key!("Theme \"{theme}\" was not found"),
    key!("failed to open shell: {reason}"),
    key!("could not be read: {reason}"),
    key!("is not valid JSON: {reason}"),
    key!("could not connect: {reason}"),
    key!("{name} has no socket path"),
    key!("{reason}. Using {fallback} instead."),
    key!("invalid SSH key: {reason}"),
    key!("timed out after {seconds}s"),
    key!("create folder {path}: {reason}"),
    key!("{name} does not answer at {path}: {reason}"),
    key!("no source server to read {path} from"),
    key!("the copy has a wrong size: {count} bytes"),
    key!("could not watch the terminal: {reason}"),
    key!("Password rejected for {address}"),
    key!("Could not open a shell: {reason}"),
    key!("Jump host {name}: {reason}"),
    key!("could not listen on {address}: {reason}"),
    key!("cannot write {path}: {reason}"),
    key!("SOCKS5 proxy: {reason}"),
    key!("could not run {command}"),
    key!("{method} was cancelled"),
    key!("ProxyCommand: {reason}"),
    key!("rename {path} to {target}: {reason}"),
    key!("{path} is read-only"),
    key!("HTTP proxy: {reason}"),
    key!("{path} is a folder"),
    key!("SSH error: {reason}"),
    key!("download {path}: {reason}"),
    key!("the file {reason}."),
    key!("replace {path}: {reason}"),
    key!("create dir {path}: {reason}"),
    key!("create {path}: {reason}"),
    key!("list {path}: {reason}"),
    key!("open {path}: {reason}"),
    key!("read {path}: {reason}"),
];

/// `ApiError::Network` goes on with a URL and a system error, which only the log needs.
const NO_SYNC_SERVER: &str = "could not reach the sync server: ";

/// `error` in the language of the interface.
pub fn tr_error(error: impl Display) -> String {
    translate(&error.to_string())
}

fn translate(text: &str) -> String {
    if text.starts_with(NO_SYNC_SERVER) {
        return tr("No connection to the sync server").to_string();
    }
    if let Some(known) = tr_known(text) {
        return known.to_string();
    }
    // Some places show an error with a capital letter.
    let mut rest = text.chars();
    if let Some(first) = rest.next().filter(|first| first.is_uppercase()) {
        let lowered: String = first.to_lowercase().chain(rest).collect();
        if let Some(known) = tr_known(&lowered) {
            return capitalize_first(known);
        }
        if let Some(filled) = from_template(&lowered) {
            return capitalize_first(&filled);
        }
    }
    from_template(text).unwrap_or_else(|| without_repeat(text).to_string())
}

/// SFTP errors are a status and the host's text for it, often the same words.
fn without_repeat(text: &str) -> &str {
    match text.split_once(": ") {
        Some((status, message)) if status == message => status,
        _ => text,
    }
}

fn from_template(text: &str) -> Option<String> {
    let fits = |template: &&'static str| Some((*template, values_in(template, text)?));
    let (template, values) = TEMPLATES.iter().find_map(fits)?;
    // Only a reason is a text of ours; a name of a host or a file stays as it is.
    let values: Vec<(&str, String)> = values
        .into_iter()
        .map(|(name, value)| match name {
            "reason" => (name, translate(value)),
            #[cfg(unix)]
            "name" if value == CHOSEN_AGENT => (name, tr(CHOSEN_AGENT).to_string()),
            _ => (name, value.to_string()),
        })
        .collect();
    let values: Vec<(&str, &dyn Display)> = values
        .iter()
        .map(|(name, value)| (*name, value as &dyn Display))
        .collect();
    Some(fill(tr(template), &values))
}

/// What stands in `text` at each `{name}` of the template, if the rest is the same.
fn values_in<'a>(template: &'static str, text: &'a str) -> Option<Vec<(&'static str, &'a str)>> {
    let Some((before, name, after)) = next_name(template) else {
        return (template == text).then(Vec::new);
    };
    let rest = text.strip_prefix(before)?;
    let end = match next_name(after) {
        Some((between, ..)) => rest.find(between)?,
        None => rest.len().checked_sub(after.len())?,
    };
    let mut values = values_in(after, rest.get(end..)?)?;
    values.insert(0, (name, &rest[..end]));
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_back_from_a_text() {
        let tunnel = "jump host '{host}' could not reach {address}: {reason}";
        let text = "jump host 'gate' could not reach db:22: refused: no";
        let values = values_in(tunnel, text).unwrap();
        let expected = [
            ("host", "gate"),
            ("address", "db:22"),
            ("reason", "refused: no"),
        ];
        assert_eq!(values, expected);
        assert_eq!(values_in("{method} was cancelled", "Touch ID failed"), None);
        assert_eq!(values_in("the file {reason}.", "the file"), None);
        assert_eq!(values_in("wrong password", "wrong password"), Some(vec![]));
        // A cut inside a letter must not panic.
        assert_eq!(values_in("({reason})", "(я"), None);
    }

    #[test]
    fn english_and_unknown_texts_stay_as_they_are() {
        let vault = crate::vault::VaultError::Corrupted("CBOR decode: eof".into());
        for text in [
            "could not connect: timed out after 10s",
            "disk full",
            "Jump host bastion: The SSH agent holds no keys",
            "Jump host 'gate' could not reach db:22: refused",
            &vault.to_string(),
        ] {
            assert_eq!(tr_error(text), text);
        }
    }

    #[test]
    fn a_status_and_the_same_text_are_said_once() {
        for (text, shown) in [
            ("Permission denied: Permission denied", "Permission denied"),
            ("Failure: disk quota", "Failure: disk quota"),
        ] {
            assert_eq!(tr_error(text), shown);
        }
    }

    #[test]
    fn no_connection_to_the_sync_server_is_said_without_the_url() {
        let reason = "https://flint.example/api/v1/pull: Connection refused (os error 61)";
        let error = crate::account::ApiError::Network(reason.into());
        assert_eq!(tr_error(&error), "No connection to the sync server");
        let refused = "could not connect: refused";
        assert_eq!(tr_error(refused), refused);
    }

    #[test]
    fn a_core_error_with_values_fits_its_template() {
        use crate::vault::VaultError;
        let errors = [
            VaultError::Corrupted("eof".into()),
            VaultError::UnsupportedVersion(9),
            VaultError::InvalidKey("bad".into()),
            VaultError::JumpCycle("gate".into()),
            VaultError::JumpTooDeep(5),
        ];
        for error in errors.map(|error| error.to_string()) {
            let is_known = TEMPLATES.iter().any(|t| values_in(t, &error).is_some());
            assert!(is_known, "{error}");
        }
    }
}
