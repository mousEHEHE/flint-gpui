//! Signs a build for the update server. flint installs only builds signed
//! with this key, so keep the key file safe and keep a copy of it: without it
//! no installed copy of flint can update itself.
//!
//!   cargo run --example sign_release -- keygen
//!   cargo run --example sign_release -- sign <platform> <version> <file>
//!   cargo run --example sign_release -- announce <version> <output file>
//!
//! `announce` packs the version's highlight, its pictures and its full notes from
//! assets/whats-new, for the update screen of the versions before it.
//!
//! The key is ~/.config/flint-release/update-signing.key, or $FLINT_RELEASE_KEY.

use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context as _, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest as _, Sha256};

#[path = "../src/release_message.rs"]
mod release_message;

/// What the server stores and the app reads at most.
const MAX_ANNOUNCEMENT_BYTES: usize = 2 * 1024 * 1024;
/// The app cuts longer notes off.
const MAX_NOTES_CHARS: usize = 2000;

fn key_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FLINT_RELEASE_KEY") {
        return Ok(path.into());
    }
    let home = dirs::home_dir().context("no home folder")?;
    Ok(home.join(".config/flint-release/update-signing.key"))
}

fn keygen() -> Result<()> {
    let path = key_path()?;
    let mut seed = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
    std::fs::create_dir_all(path.parent().context("no folder for the key")?)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&path)
        .with_context(|| format!("{} exists already or cannot be made", path.display()))?;
    std::io::Write::write_all(&mut file, STANDARD.encode(seed).as_bytes())?;
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    println!("key saved to {}", path.display());
    println!("public key for src/update.rs: {public:?}");
    Ok(())
}

fn sign(message: &str) -> Result<String> {
    let path = key_path()?;
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("no key at {}", path.display()))?;
    let seed: [u8; 32] = STANDARD
        .decode(text.trim())?
        .try_into()
        .map_err(|_| anyhow::anyhow!("the key file does not hold a 32-byte key"))?;
    let key = SigningKey::from_bytes(&seed);
    let signature = key.sign(message.as_bytes());
    key.verifying_key()
        .verify_strict(message.as_bytes(), &signature)?;
    Ok(STANDARD.encode(signature.to_bytes()))
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sign_build(platform: &str, version: &str, file: &str) -> Result<()> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {file}"))?;
    let message = release_message::release_message(platform, version, &sha256(&bytes));
    println!("{}", sign(&message)?);
    Ok(())
}

fn announce(version: &str, output: &str) -> Result<()> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/whats-new");
    let read = |name: &str| {
        std::fs::read_to_string(folder.join(name)).with_context(|| format!("cannot read {name}"))
    };
    let mut body: serde_json::Value = serde_json::from_str(&read("highlight.json")?)?;
    ensure!(
        body["version"] == version,
        "highlight.json is for {}",
        body["version"]
    );
    let languages = body["languages"]
        .as_object_mut()
        .context("highlight.json has no languages")?;
    for (language, part) in languages {
        let file = read(&format!("{language}.txt"))?;
        let notes = entry(&file, version)
            .with_context(|| format!("{language}.txt has no entry for {version}"))?;
        ensure!(
            notes.chars().count() <= MAX_NOTES_CHARS,
            "the entry in {language}.txt is over {MAX_NOTES_CHARS} characters"
        );
        part["notes"] = notes.into();
        for mode in ["dark", "light"] {
            let name = format!("highlight-{language}-{mode}.png");
            match std::fs::read(folder.join(&name)) {
                Ok(picture) => part[mode] = STANDARD.encode(picture).into(),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    eprintln!("no {name}: the English one is shown")
                }
                Err(e) => return Err(e).with_context(|| format!("cannot read {name}")),
            }
        }
    }
    let body = body.to_string();
    let message = release_message::announcement_message(version, &sha256(body.as_bytes()));
    let envelope = serde_json::json!({ "signature": sign(&message)?, "body": body }).to_string();
    ensure!(
        envelope.len() <= MAX_ANNOUNCEMENT_BYTES,
        "the announcement has {} bytes, over the limit of {MAX_ANNOUNCEMENT_BYTES}",
        envelope.len()
    );
    std::fs::write(output, envelope).with_context(|| format!("cannot write {output}"))
}

/// The text under `# version`.
fn entry<'a>(file: &'a str, version: &str) -> Option<&'a str> {
    let entries = file.trim_start_matches("# ").split("\n# ");
    let mut entries = entries.filter_map(|entry| entry.split_once('\n'));
    let (_, notes) = entries.find(|(name, _)| name.trim() == version)?;
    Some(notes.trim())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen"] => keygen(),
        ["sign", platform @ ("macos" | "windows"), version, file] => {
            sign_build(platform, version, file)
        }
        ["announce", version, output] => announce(version, output),
        _ => bail!(
            "usage: sign_release keygen | sign <macos|windows> <version> <file> | \
             announce <version> <output file>"
        ),
    }
}
