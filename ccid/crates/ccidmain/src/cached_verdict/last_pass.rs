//! What the last stored pass of each check was keyed on, so a miss can say which part of the key is another one now.
//! It only reports: no lookup reads it, and a file that is missing or unreadable says "first run".

use super::*;

/// The directory below the verdict store.
const DIRECTORY: &str = "last";

/// Digests of what `check_identity` hashes: the check's declaration and each variable of its declared environment.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Declared {
    manifest: String,
    environment: BTreeMap<String, String>,
}

impl Declared {
    pub(super) fn of(identity: &serde_json::Value) -> Self {
        let digest = |value: &serde_json::Value| hex::encode(Sha256::digest(value.to_string()));
        Self {
            manifest: digest(&identity["declaration"]),
            environment: identity["env"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, value)| (name.clone(), digest(value)))
                .collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Pass {
    scope: String,
    tree: String,
    full_tree: String,
    git_dependencies: BTreeMap<String, String>,
    toolchain: BTreeMap<String, String>,
    profile: String,
    epoch: u32,
    declared: Declared,
    ccid: String,
    /// The seconds the check worked in that run, its waits left out.
    #[serde(default)]
    work_seconds: u64,
}

impl Pass {
    fn of(prepared: &Prepared, ccid: String) -> Self {
        let components = &prepared.components;
        Self {
            scope: prepared.scope().to_owned(),
            tree: components.tree.clone(),
            full_tree: prepared.full_tree.clone(),
            git_dependencies: components.git_dependencies.clone(),
            toolchain: components.toolchain.clone(),
            profile: components.profile.clone(),
            epoch: components.epoch,
            declared: prepared.declared.clone(),
            ccid,
            work_seconds: 0,
        }
    }
}

fn path(directory: &Path, prepared: &Prepared) -> PathBuf {
    let check = format!("{}\0{}", prepared.repository, prepared.check);
    directory
        .join(DIRECTORY)
        .join(format!("{}.json", hex::encode(Sha256::digest(check))))
}

pub(super) fn remember(directory: &Path, record: &Record, prepared: &Prepared) -> Result<()> {
    ensure_store(&directory.join(DIRECTORY))?;
    let mut file = tempfile::NamedTempFile::new_in(directory.join(DIRECTORY))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if fs::metadata(directory).is_ok_and(|meta| meta.mode() & 0o020 != 0) {
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o660))?;
        }
    }
    let mut pass = Pass::of(prepared, record.tool.sha256.clone());
    pass.work_seconds = record
        .time
        .as_ref()
        .map_or(record.duration_seconds, |time| {
            time.total_seconds.saturating_sub(time.waiting_seconds)
        });
    serde_json::to_writer(&mut file, &pass)?;
    file.persist(path(directory, prepared))
        .map_err(|error| failure(format!("Cannot keep the last pass: {error}")))?;
    Ok(())
}

/// What the check worked at its last stored pass, where that says something.
pub(crate) fn usual(prepared: &Prepared) -> Option<u64> {
    let bytes = fs::read(path(prepared.store.as_deref()?, prepared)).ok()?;
    let seconds = serde_json::from_slice::<Pass>(&bytes).ok()?.work_seconds;
    (seconds > 0).then_some(seconds)
}

/// The names of the entries that are not equal in both maps.
fn names<V: PartialEq>(old: &BTreeMap<String, V>, new: &BTreeMap<String, V>) -> BTreeSet<String> {
    old.keys()
        .chain(new.keys())
        .filter(|name| old.get(*name) != new.get(*name))
        .cloned()
        .collect()
}

/// The `cache-miss` event of a check: the parts that differ from its last stored pass, and the names of the variables and
/// tools among them. Never a value.
pub(crate) fn miss(prepared: &Prepared) -> serde_json::Value {
    let mut event = json!({"event": "cache-miss", "check": prepared.check, "key": prepared.key});
    let last = prepared.store.as_deref().and_then(|store| {
        let bytes = fs::read(path(store, prepared)).ok()?;
        serde_json::from_slice::<Pass>(&bytes).ok()
    });
    let Some(last) = last else {
        event["reason"] = json!("first run");
        return event;
    };
    let now = Pass::of(
        prepared,
        own_tool().map(|tool| tool.sha256).unwrap_or_default(),
    );
    // A key over the read-set and one over the whole tree are compared by the whole tree.
    let sources = if last.scope == now.scope {
        last.tree != now.tree
    } else {
        last.full_tree != now.full_tree
    };
    let tools = names(&last.toolchain, &now.toolchain);
    let variables = names(&last.declared.environment, &now.declared.environment);
    let differs: Vec<&str> = [
        ("sources", sources),
        (
            "git dependencies",
            last.git_dependencies != now.git_dependencies,
        ),
        ("tool", !tools.is_empty()),
        ("environment", !variables.is_empty()),
        ("manifest", last.declared.manifest != now.declared.manifest),
        ("profile", last.profile != now.profile),
        ("ccid", last.ccid != now.ccid || last.epoch != now.epoch),
    ]
    .into_iter()
    .filter_map(|(part, differs)| differs.then_some(part))
    .collect();
    if differs.is_empty() {
        event["reason"] =
            json!("no part differs: the last pass is no longer in the store or was not accepted");
    }
    event["differs"] = json!(differs);
    if !variables.is_empty() {
        event["variables"] = json!(variables);
    }
    if !tools.is_empty() {
        event["tools"] = json!(tools);
    }
    event
}
