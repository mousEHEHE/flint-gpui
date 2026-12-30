//! Import hosts, keys and snippets straight from an installed Termius.
//! Reads the Chromium IndexedDB (LevelDB), decrypts the fields with the vault
//! key from Credential Manager (libsodium secretbox), and builds the same
//! `termius-export` model the file importer consumes.
//!
//! Windows only (gated in `main.rs`): on macOS and Linux a signed-in Termius
//! encrypts its hosts with an account key that is not stored locally.
//!
//! The LevelDB and V8 parsers track the on-disk formats Termius ships today; an
//! Electron bump can change either and break the read.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{json, Value as Json};

mod keychain;
mod leveldb;
mod secretbox;
mod v8;

use crate::core_errors::tr_error;
use crate::i18n::tr;
use crate::{trf, trn};
use leveldb::StoredRecord;
use secretbox::Decryptor;
use v8::V8Value;

/// What was read from the installed Termius, plus user-facing warnings about
/// how complete the read is.
pub struct InstalledImport {
    pub import: crate::import::TermiusImport,
    pub warnings: Vec<String>,
}

/// Read the installed Termius database and return its hosts, keys and
/// snippets. The error string is user-facing.
pub fn import_from_installed_termius() -> Result<InstalledImport, String> {
    let dir = find_leveldb_dir().ok_or_else(|| {
        tr("Could not find Termius data on this computer. Is Termius installed and signed in?")
            .to_string()
    })?;
    tracing::info!(dir = %dir.display(), "reading installed Termius database");

    let mut warnings = Vec::new();
    if is_termius_running() {
        // A live Termius keeps rewriting the database, so the read can miss
        // recent changes. Still try, but tell the user.
        tracing::warn!("Termius appears to be running; import may be incomplete");
        warnings.push(
            tr("Termius is running, so recent changes may be missing. \
             Quit Termius and import again for a complete read.")
            .to_string(),
        );
    }

    let key = keychain::read_local_key().map_err(|e| {
        tracing::error!(?e, "could not read Termius local key");
        trf!(
            "Could not read the Termius encryption key: {error}",
            error = tr_error(&e)
        )
    })?;
    let decryptor = Decryptor::new(key);

    let records = leveldb::extract_records(&dir, &decryptor).map_err(|e| {
        tracing::error!(?e, "could not read Termius LevelDB");
        trf!(
            "Could not read the Termius database: {error}",
            error = tr_error(&e)
        )
    })?;
    let opened = decryptor.opened_count();
    let failed = decryptor.failed_count();
    tracing::info!(
        records = records.len(),
        opened,
        failed,
        "parsed Termius records"
    );

    if failed > 0 && opened == 0 {
        return Err(trn!(
            failed,
            "The Termius key in the system keychain does not match its database \
             ({count} encrypted field could not be opened). \
             Open Termius and sign in again, then retry.",
            "The Termius key in the system keychain does not match its database \
             ({count} encrypted fields could not be opened). \
             Open Termius and sign in again, then retry."
        ));
    }
    if failed > 0 {
        tracing::warn!(failed, opened, "some Termius fields could not be decrypted");
        warnings.push(trn!(
            failed,
            "{count} encrypted field could not be decrypted and was left empty.",
            "{count} encrypted fields could not be decrypted and were left empty."
        ));
    }

    log_store_counts(&records);
    let export = build_export(records);
    let text = serde_json::to_string(&export).map_err(|e| e.to_string())?;
    let import = crate::import::parse_termius_export(&text)?;
    if import.hosts.is_empty() && import.snippets.is_empty() && import.unused_keys.is_empty() {
        tracing::warn!(dir = %dir.display(), "Termius database read but no hosts or snippets found");
        return Err(tr(
            "Found the Termius database but could not read any hosts or snippets from it. \
             This Termius version may store its data in a way flint cannot read yet.",
        )
        .to_string());
    }
    Ok(InstalledImport { import, warnings })
}

/// One record read from the database: its fields by name. `local_id` carries
/// the record's own id (from the value or recovered from the LevelDB key).
type Record = BTreeMap<String, V8Value>;

/// Termius keeps its data under `%APPDATA%\Termius`. The folder name
/// `file__0.indexeddb.leveldb` is Chromium's per-origin name for a `file://`
/// renderer.
pub fn find_leveldb_dir() -> Option<PathBuf> {
    let base = dirs::config_dir()?.join("Termius");
    let dir = base.join("IndexedDB").join("file__0.indexeddb.leveldb");
    dir.is_dir().then_some(dir)
}

fn is_termius_running() -> bool {
    use std::os::windows::process::CommandExt as _;
    // Keeps tasklist from flashing a console window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq Termius.exe", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .to_lowercase()
                .contains("termius.exe")
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Classify records and join them into the termius-export model.
// ---------------------------------------------------------------------------

/// The classified record tables, keyed by `local_id`. A record's table is its
/// object store, or is guessed from its fields when the store has no name.
#[derive(Default)]
struct Tables {
    hosts: BTreeMap<i64, Record>,
    configs: BTreeMap<i64, Record>,
    identities: BTreeMap<i64, Record>,
    keys: BTreeMap<i64, Record>,
    config_identity: Vec<Record>,
    groups: BTreeMap<i64, Record>,
    tags: BTreeMap<i64, Record>,
    tag_hosts: Vec<Record>,
    snippets: BTreeMap<i64, Record>,
}

fn log_store_counts(records: &[StoredRecord]) {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for stored in records {
        let store = stored.store.as_deref().unwrap_or("(unnamed)");
        *counts.entry(store).or_default() += 1;
    }
    tracing::info!(?counts, "Termius records per store");
}

fn build_export(records: Vec<StoredRecord>) -> Json {
    let tables = classify(records);
    let config_to_identity = map_config_to_identity(&tables);
    let host_tags = map_host_tags(&tables);

    let keys = build_keys(&tables);
    let groups = build_groups(&tables);
    let tags = build_tags(&tables);
    let snippets = build_snippets(&tables);
    let hosts = build_hosts(&tables, &config_to_identity, &host_tags, &snippets);

    json!({
        "format": "termius-export",
        "version": 1,
        "groups": groups,
        "tags": tags,
        "keys": keys.values().collect::<Vec<_>>(),
        "snippets": snippets.values().collect::<Vec<_>>(),
        "hosts": hosts,
    })
}

fn classify(records: Vec<StoredRecord>) -> Tables {
    let mut tables = Tables::default();
    for StoredRecord { store, record } in records {
        match store {
            Some(store) => classify_by_store(&mut tables, &store, record),
            None => classify_by_fields(&mut tables, record),
        }
    }
    tables
}

fn classify_by_store(tables: &mut Tables, store: &str, record: Record) {
    match store {
        "hosts" => merge_into(&mut tables.hosts, record),
        "ssh_configs" => merge_into(&mut tables.configs, record),
        "ssh_identities" => merge_into(&mut tables.identities, record),
        "ssh_config_identities" | "ssh_config_identities_shared" => {
            tables.config_identity.push(record)
        }
        "groups" => merge_into(&mut tables.groups, record),
        "tags" => merge_into(&mut tables.tags, record),
        "tag_hosts" => tables.tag_hosts.push(record),
        "snippets" => merge_into(&mut tables.snippets, record),
        "keys" => merge_into(&mut tables.keys, record),
        _ => {}
    }
}

/// The fallback for a database whose store names cannot be read.
fn classify_by_fields(tables: &mut Tables, record: Record) {
    let has = |k: &str| record.contains_key(k);
    if has("address") && has("label") {
        merge_into(&mut tables.hosts, record);
    } else if has("parent_group") {
        merge_into(&mut tables.groups, record);
    } else if has("host") && has("tag") {
        tables.tag_hosts.push(record);
    } else if has("private_key") {
        merge_into(&mut tables.keys, record);
    } else if has("username") && has("ssh_key") {
        merge_into(&mut tables.identities, record);
    } else if has("ssh_config") && has("identity") {
        tables.config_identity.push(record);
    } else if (has("port") || has("identity")) && has("env_variables") {
        merge_into(&mut tables.configs, record);
    } else if has("script") && has("label") {
        // Snippets carry {label, script}. Command history shares `script`
        // but has no label, so both keys are required. This must precede
        // the tag rule: a snippet also looks like {label, is_shared}.
        merge_into(&mut tables.snippets, record);
    } else if has("label")
        && has("is_shared")
        && !(has("username") || has("private_key") || has("ssh_config") || has("script"))
    {
        merge_into(&mut tables.tags, record);
    }
}

/// Merge a record into its table by `local_id`. A later partial record fills
/// only the fields the earlier one left empty.
fn merge_into(table: &mut BTreeMap<i64, Record>, record: Record) {
    let Some(id) = local_id(&record) else {
        return;
    };
    match table.get_mut(&id) {
        Some(existing) => {
            for (key, value) in record {
                if value.is_meaningful()
                    && existing
                        .get(&key)
                        .map(|v| !v.is_meaningful())
                        .unwrap_or(true)
                {
                    existing.insert(key, value);
                }
            }
        }
        None => {
            table.insert(id, record);
        }
    }
}

fn local_id(record: &Record) -> Option<i64> {
    record.get("local_id").and_then(V8Value::as_i64)
}

/// A foreign key is either a nested record (take its `local_id`) or a scalar
/// id.
fn foreign_key(value: Option<&V8Value>) -> Option<i64> {
    let value = value?;
    match value.as_object() {
        Some(map) => map.get("local_id").and_then(V8Value::as_i64),
        None => value.as_i64(),
    }
}

/// ssh_config id -> identity id, from the join table.
fn map_config_to_identity(tables: &Tables) -> BTreeMap<i64, i64> {
    let mut map = BTreeMap::new();
    for record in &tables.config_identity {
        let config = foreign_key(record.get("ssh_config"));
        let identity = foreign_key(record.get("identity"));
        if let (Some(config), Some(identity)) = (config, identity) {
            map.insert(config, identity);
        }
    }
    map
}

/// host id -> tag export ids, from the tag_hosts junction.
fn map_host_tags(tables: &Tables) -> BTreeMap<i64, Vec<String>> {
    let mut map: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for record in &tables.tag_hosts {
        let host = foreign_key(record.get("host"));
        let tag = foreign_key(record.get("tag"));
        if let (Some(host), Some(tag)) = (host, tag) {
            map.entry(host).or_default().push(format!("t{tag}"));
        }
    }
    map
}

fn build_keys(tables: &Tables) -> BTreeMap<i64, Json> {
    let mut keys = BTreeMap::new();
    for (&id, key) in &tables.keys {
        keys.insert(
            id,
            json!({
                "id": format!("k{id}"),
                "name": string_field(key, "label"),
                "pem": string_field(key, "private_key"),
                "passphrase": optional_field(key, "passphrase"),
            }),
        );
    }
    keys
}

fn build_groups(tables: &Tables) -> Vec<Json> {
    tables
        .groups
        .iter()
        .map(|(&id, group)| {
            let parent = foreign_key(group.get("parent_group"));
            json!({
                "id": format!("g{id}"),
                "name": string_field(group, "label"),
                "parent_id": parent.map(|p| format!("g{p}")),
            })
        })
        .collect()
}

fn build_tags(tables: &Tables) -> Vec<Json> {
    tables
        .tags
        .iter()
        .map(|(&id, tag)| {
            json!({
                "id": format!("t{id}"),
                "name": string_field(tag, "label"),
            })
        })
        .collect()
}

fn build_snippets(tables: &Tables) -> BTreeMap<i64, Json> {
    let mut snippets = BTreeMap::new();
    for (&id, snippet) in &tables.snippets {
        snippets.insert(
            id,
            json!({
                "id": format!("s{id}"),
                "name": string_field(snippet, "label"),
                "script": string_field(snippet, "script"),
            }),
        );
    }
    snippets
}

fn build_hosts(
    tables: &Tables,
    config_to_identity: &BTreeMap<i64, i64>,
    host_tags: &BTreeMap<i64, Vec<String>>,
    snippets: &BTreeMap<i64, Json>,
) -> Vec<Json> {
    let mut hosts = Vec::new();
    for (&host_id, host) in &tables.hosts {
        hosts.push(build_host(
            host_id,
            host,
            tables,
            config_to_identity,
            host_tags,
            snippets,
        ));
    }
    hosts.sort_by(|a, b| host_label(a).cmp(host_label(b)));
    hosts
}

fn build_host(
    host_id: i64,
    host: &Record,
    tables: &Tables,
    config_to_identity: &BTreeMap<i64, i64>,
    host_tags: &BTreeMap<i64, Vec<String>>,
    snippets: &BTreeMap<i64, Json>,
) -> Json {
    let config = host.get("ssh_config");
    let config_id = foreign_key(config);

    // Termius takes each field from the nearest level that sets it.
    let levels = host_levels(host, tables);
    let port = levels
        .iter()
        .find_map(|level| resolve_port(level.get("ssh_config"), tables))
        .unwrap_or(22);
    let identities: Vec<&Record> = levels
        .iter()
        .filter_map(|level| resolve_identity(level.get("ssh_config"), config_to_identity, tables))
        .collect();
    let username = identities
        .iter()
        .find_map(|i| optional_field(i, "username"))
        .unwrap_or_default();
    let password = identities
        .iter()
        .find_map(|i| optional_field(i, "password"))
        .unwrap_or_default();
    let key_id = identities
        .iter()
        .find_map(|i| foreign_key(i.get("ssh_key")));
    // A key whose PEM could not be decrypted is empty: treat it as no key.
    let key_ref = key_id
        .filter(|id| {
            tables
                .keys
                .get(id)
                .is_some_and(|key| !string_field(key, "private_key").is_empty())
        })
        .map(|id| format!("k{id}"));

    let method = if key_ref.is_some() {
        "key"
    } else if !password.is_empty() {
        "password"
    } else {
        "none"
    };

    let group = foreign_key(host.get("group")).map(|g| format!("g{g}"));
    let tags = host_tags.get(&host_id).cloned().unwrap_or_default();
    let startup = resolve_startup_snippet(config, config_id, tables, snippets);

    json!({
        "label": string_field(host, "label"),
        "host": string_field(host, "address"),
        "port": port,
        "username": username,
        "os": optional_field(host, "os_name"),
        "group": group,
        "tags": tags,
        "startup_snippet": startup,
        "auth": {
            "method": method,
            "key_id": key_ref,
            "password": non_empty(password),
        },
    })
}

/// The host, then its groups, nearest first.
fn host_levels<'a>(host: &'a Record, tables: &'a Tables) -> Vec<&'a Record> {
    let mut levels = vec![host];
    let mut seen = BTreeSet::new();
    let mut next = foreign_key(host.get("group"));
    // `seen` stops a parent_group cycle in malformed data.
    while let Some(group) = next
        .filter(|&id| seen.insert(id))
        .and_then(|id| tables.groups.get(&id))
    {
        levels.push(group);
        next = foreign_key(group.get("parent_group"));
    }
    levels
}

/// The identity of an ssh_config: inline, else on the standalone config
/// record, else via the join table.
fn resolve_identity<'a>(
    config: Option<&V8Value>,
    config_to_identity: &BTreeMap<i64, i64>,
    tables: &'a Tables,
) -> Option<&'a Record> {
    let config_id = foreign_key(config);
    let inline = config
        .and_then(V8Value::as_object)
        .and_then(|map| foreign_key(map.get("identity")));
    let standalone = config_id
        .and_then(|id| tables.configs.get(&id))
        .and_then(|c| foreign_key(c.get("identity")));
    let identity_id = inline
        .or(standalone)
        .or_else(|| config_id.and_then(|id| config_to_identity.get(&id).copied()))?;
    tables.identities.get(&identity_id)
}

/// Startup snippet id for a host: inline on the ssh_config, else on the
/// standalone config record with the same id.
fn resolve_startup_snippet(
    config: Option<&V8Value>,
    config_id: Option<i64>,
    tables: &Tables,
    snippets: &BTreeMap<i64, Json>,
) -> Option<String> {
    let inline = config
        .and_then(V8Value::as_object)
        .and_then(|map| foreign_key(map.get("startup_snippet")));
    let standalone = config_id
        .and_then(|id| tables.configs.get(&id))
        .and_then(|c| foreign_key(c.get("startup_snippet")));
    let snippet_id = inline.or(standalone)?;
    snippets
        .contains_key(&snippet_id)
        .then(|| format!("s{snippet_id}"))
}

/// The port of an ssh_config: inline, else on the standalone config record.
fn resolve_port(config: Option<&V8Value>, tables: &Tables) -> Option<u16> {
    let inline = config
        .and_then(V8Value::as_object)
        .and_then(|map| port_number(map.get("port")));
    inline.or_else(|| {
        let standalone = tables.configs.get(&foreign_key(config)?)?;
        port_number(standalone.get("port"))
    })
}

fn port_number(value: Option<&V8Value>) -> Option<u16> {
    value
        .and_then(V8Value::as_i64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p != 0)
}

// ---------------------------------------------------------------------------
// Field helpers.
// ---------------------------------------------------------------------------

fn string_field(record: &Record, key: &str) -> String {
    record
        .get(key)
        .and_then(V8Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn optional_field(record: &Record, key: &str) -> Option<String> {
    non_empty(string_field(record, key))
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn host_label(host: &Json) -> &str {
    host.get("label").and_then(Json::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(n: i64) -> V8Value {
        V8Value::Int(n)
    }
    fn s(text: &str) -> V8Value {
        V8Value::String(text.to_string())
    }
    fn obj(pairs: &[(&str, V8Value)]) -> V8Value {
        let mut map = BTreeMap::new();
        for (k, v) in pairs {
            map.insert(k.to_string(), v.clone());
        }
        V8Value::Object(map)
    }
    fn record(pairs: &[(&str, V8Value)]) -> StoredRecord {
        let V8Value::Object(record) = obj(pairs) else {
            unreachable!()
        };
        StoredRecord {
            store: None,
            record,
        }
    }
    fn stored(store: &str, pairs: &[(&str, V8Value)]) -> StoredRecord {
        StoredRecord {
            store: Some(store.to_string()),
            ..record(pairs)
        }
    }

    #[test]
    fn classifies_and_joins_into_hosts() {
        let records = vec![
            record(&[
                ("local_id", int(1)),
                ("label", s("web-1")),
                ("address", s("10.0.0.1")),
                (
                    "ssh_config",
                    obj(&[
                        ("local_id", int(10)),
                        ("port", int(2222)),
                        ("identity", int(20)),
                        ("startup_snippet", int(30)),
                    ]),
                ),
            ]),
            record(&[
                ("local_id", int(20)),
                ("username", s("deploy")),
                ("ssh_key", int(40)),
                ("password", s("secret")),
            ]),
            record(&[
                ("local_id", int(40)),
                ("label", s("mykey")),
                ("private_key", s("-----BEGIN KEY-----")),
            ]),
            record(&[
                ("local_id", int(30)),
                ("label", s("tail logs")),
                ("script", s("tail -f x")),
            ]),
            record(&[
                ("local_id", int(50)),
                ("label", s("prod")),
                ("is_shared", V8Value::Bool(false)),
                ("status", int(0)),
            ]),
            record(&[("local_id", int(60)), ("host", int(1)), ("tag", int(50))]),
            record(&[
                ("local_id", int(70)),
                ("label", s("infra")),
                ("parent_group", V8Value::Null),
            ]),
        ];

        let import = {
            let export = build_export(records);
            let text = serde_json::to_string(&export).unwrap();
            crate::import::parse_termius_export(&text).unwrap()
        };

        assert_eq!(import.hosts.len(), 1);
        let host = &import.hosts[0];
        assert_eq!(host.label, "web-1");
        assert_eq!(host.host, "10.0.0.1");
        assert_eq!(host.port, 2222);
        assert_eq!(host.username.as_deref(), Some("deploy"));
        assert_eq!(host.key_pem.as_deref(), Some("-----BEGIN KEY-----"));
        assert_eq!(host.password.as_deref(), Some("secret"));
        assert_eq!(host.tags, vec!["prod".to_string()]);
        assert_eq!(host.startup_snippet.as_deref(), Some("tail logs"));
        assert_eq!(import.snippets.len(), 1);
    }

    #[test]
    fn identity_joined_through_config_identity_table() {
        let records = vec![
            record(&[
                ("local_id", int(1)),
                ("label", s("db")),
                ("address", s("db.local")),
                ("ssh_config", int(10)),
            ]),
            record(&[
                ("local_id", int(100)),
                ("ssh_config", int(10)),
                ("identity", int(20)),
            ]),
            record(&[
                ("local_id", int(20)),
                ("username", s("root")),
                ("ssh_key", V8Value::Null),
            ]),
        ];
        let export = build_export(records);
        let text = serde_json::to_string(&export).unwrap();
        let import = crate::import::parse_termius_export(&text).unwrap();
        assert_eq!(import.hosts.len(), 1);
        assert_eq!(import.hosts[0].username.as_deref(), Some("root"));
    }

    fn parse(records: Vec<StoredRecord>) -> crate::import::TermiusImport {
        let text = serde_json::to_string(&build_export(records)).unwrap();
        crate::import::parse_termius_export(&text).unwrap()
    }

    fn group(id: i64, name: &str, parent: V8Value, config: V8Value) -> StoredRecord {
        record(&[
            ("local_id", int(id)),
            ("label", s(name)),
            ("parent_group", parent),
            ("ssh_config", config),
        ])
    }

    fn identity(id: i64, username: &str, ssh_key: V8Value) -> StoredRecord {
        record(&[
            ("local_id", int(id)),
            ("username", s(username)),
            ("ssh_key", ssh_key),
        ])
    }

    fn key(id: i64, pem: &str) -> StoredRecord {
        record(&[
            ("local_id", int(id)),
            ("label", s("key")),
            ("private_key", s(pem)),
        ])
    }

    #[test]
    fn a_key_no_host_uses_is_kept() {
        let import = parse(vec![key(40, "SPARE KEY")]);
        assert_eq!(import.unused_keys[0].pem, "SPARE KEY");
    }

    #[test]
    fn host_inherits_each_field_from_its_groups() {
        let import = parse(vec![
            record(&[
                ("local_id", int(1)),
                ("label", s("web")),
                ("address", s("10.0.0.1")),
                ("group", int(3)),
            ]),
            group(
                3,
                "child",
                int(2),
                obj(&[("local_id", int(10)), ("identity", int(20))]),
            ),
            group(2, "parent", V8Value::Null, int(11)),
            record(&[
                ("local_id", int(11)),
                ("port", int(2200)),
                ("env_variables", V8Value::Null),
            ]),
            record(&[
                ("local_id", int(100)),
                ("ssh_config", int(11)),
                ("identity", int(21)),
            ]),
            identity(20, "child-user", V8Value::Null),
            identity(21, "parent-user", int(40)),
            key(40, "PARENT KEY"),
        ]);

        let host = &import.hosts[0];
        assert_eq!(host.username.as_deref(), Some("child-user"));
        assert_eq!(host.key_pem.as_deref(), Some("PARENT KEY"));
        assert_eq!(host.port, 2200);
        assert_eq!(host.group_path, vec!["parent", "child"]);
    }

    #[test]
    fn host_values_win_over_group_values() {
        let import = parse(vec![
            record(&[
                ("local_id", int(1)),
                ("label", s("web")),
                ("address", s("10.0.0.1")),
                ("group", int(2)),
                ("ssh_config", int(10)),
            ]),
            record(&[
                ("local_id", int(10)),
                ("port", int(2222)),
                ("identity", int(20)),
                ("env_variables", V8Value::Null),
            ]),
            group(
                2,
                "infra",
                V8Value::Null,
                obj(&[
                    ("local_id", int(11)),
                    ("port", int(2200)),
                    ("identity", int(21)),
                ]),
            ),
            identity(20, "own-user", V8Value::Null),
            identity(21, "group-user", int(40)),
            key(40, "GROUP KEY"),
        ]);

        let host = &import.hosts[0];
        assert_eq!(host.port, 2222);
        assert_eq!(host.username.as_deref(), Some("own-user"));
        assert_eq!(host.key_pem.as_deref(), Some("GROUP KEY"));
    }

    #[test]
    fn group_cycle_terminates() {
        let import = parse(vec![
            record(&[
                ("local_id", int(1)),
                ("label", s("web")),
                ("address", s("10.0.0.1")),
                ("group", int(2)),
            ]),
            group(2, "a", int(3), V8Value::Null),
            group(3, "b", int(2), V8Value::Null),
        ]);
        assert_eq!(import.hosts.len(), 1);
        assert_eq!(import.hosts[0].port, 22);
    }

    #[test]
    fn other_stores_do_not_become_tags() {
        let labelled = |store: &str, id: i64, name: &str| {
            stored(
                store,
                &[
                    ("local_id", int(id)),
                    ("label", s(name)),
                    ("is_shared", V8Value::Bool(false)),
                ],
            )
        };
        let export = build_export(vec![
            stored(
                "hosts",
                &[
                    ("local_id", int(1)),
                    ("label", s("web")),
                    ("address", s("10.0.0.1")),
                ],
            ),
            labelled("pf_rules", 5, "forward"),
            labelled("tags", 5, "prod"),
            labelled("pf_rules", 6, "other forward"),
            labelled("snippets_packages", 7, "package"),
            stored("tag_hosts", &[("host", int(1)), ("tag", int(5))]),
        ]);
        assert_eq!(export["tags"], json!([{ "id": "t5", "name": "prod" }]));
        assert_eq!(export["hosts"][0]["tags"], json!(["t5"]));
    }

    #[test]
    fn a_host_resolves_from_named_stores() {
        let reference = |id: i64| obj(&[("id", int(900 + id)), ("local_id", int(id))]);
        let import = parse(vec![
            stored(
                "hosts",
                &[
                    ("local_id", int(1)),
                    ("label", s("web")),
                    ("address", s("10.0.0.1")),
                    ("group", reference(2)),
                    ("ssh_config", reference(10)),
                ],
            ),
            stored("ssh_configs", &[("local_id", int(10)), ("port", int(2222))]),
            // The two join stores repeat ids, and both must count.
            stored(
                "ssh_config_identities_shared",
                &[
                    ("local_id", int(1)),
                    ("ssh_config", reference(11)),
                    ("identity", reference(21)),
                ],
            ),
            stored(
                "ssh_config_identities",
                &[
                    ("local_id", int(1)),
                    ("ssh_config", reference(10)),
                    ("identity", reference(20)),
                ],
            ),
            stored(
                "ssh_identities",
                &[
                    ("local_id", int(20)),
                    ("username", s("deploy")),
                    ("ssh_key", reference(40)),
                ],
            ),
            stored("keys", &[("local_id", int(40)), ("private_key", s("PEM"))]),
            stored("groups", &[("local_id", int(2)), ("label", s("infra"))]),
        ]);

        let host = &import.hosts[0];
        assert_eq!(host.port, 2222);
        assert_eq!(host.username.as_deref(), Some("deploy"));
        assert_eq!(host.key_pem.as_deref(), Some("PEM"));
        assert_eq!(host.group_path, vec!["infra"]);
    }
}
