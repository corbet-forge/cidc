//! A channel bump must not turn every repository red.
//!
//! `job-run` refuses a repository whose generated adapters differ from what the running ccid renders. When a release changes the
//! rendered bytes and the channel moves to it, every repository not yet re-rendered would fail at once (2026-11-17: infra's render
//! job within seconds of the a37dbc7 bump, rolled back). The channel therefore also names the PREVIOUS releases, newest first, at most
//! four (`MAX_PREVIOUS`); the single-object form of the first version is read as a list of one:
//!
//! ```json
//! "previous": [ { "default": {"revision": "...", "sha256": "..."}, "classes": { "linux": {...} } }, ... ]
//! ```
//!
//! and the adapters pass when they equal the render of the current release OR of ANY listed one (an entry leaves the list when the fleet
//! has re-rendered past it). The previous one is asked, not
//! reimplemented: its own binary (cached and sha256-verified by the shim at `$CCID_TOOL_ROOT/ccid/<rev>/<triple>/ccid`, or in the
//! runner's `ccid-channel/tools` cache) runs `render --check` on the repository. A job room starts empty, so a named release which
//! the machine does not hold is fetched from `CCID_TOOL_URL`, newest first and only until one accepts, and kept only when its
//! bytes match the channel's digest. A release which cannot be fetched, or whose bytes fail that digest, is reported as not
//! known — nobody knows whether the adapters match it — rather than as drift. An adapter set that matches neither current nor
//! any fetched previous release refuses as before. `previous` is dropped with the next bump.
//!
//! The release asked answers for itself alone. Its `render --check` is this very module: with the list at hand it would ask the others
//! in turn, and those it again, one process inside the other without end (2026-12-28: 2,109 of them in ten minutes, from one stale
//! file). It is therefore given a copy of the channel without `previous`, which the published releases heed as well.
use crate::{sha256_file, Environment, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const DRIFT: &str = "Generated job adapters have drifted";
/// Older releases whose output is still accepted; further entries of the channel list are ignored.
pub const MAX_PREVIOUS: usize = 4;

/// `render --check`, accepting the previous channel release's output as well.
pub fn check(
    repo: &Path,
    manifest: &Path,
    environment: &Environment,
) -> Result<crate::render::Report> {
    match crate::render::render(repo, manifest, true) {
        Ok(report) => Ok(report),
        Err(error) if error.to_string().starts_with(DRIFT) => {
            match accepting_previous(environment, crate::SOURCE_REVISION, repo, manifest) {
                Ok(Some(binary)) => {
                    eprintln!(
                        "ccid: the adapters match the previous channel release ({}), not this one ({}): accepted until the repository re-renders",
                        binary.display(),
                        crate::SOURCE_REVISION
                    );
                    Ok(crate::render::Report {
                        checked: true,
                        files: Vec::new(),
                        removed: Vec::new(),
                        transitional: Vec::new(),
                    })
                }
                Ok(None) => Err(error),
                Err(fetch_error) => Err(fetch_error),
            }
        }
        Err(error) => Err(error),
    }
}

/// The first previous release which accepts the repository: those the machine holds before any is fetched.
/// Only when no held or fetched release accepts and at least one fetch failed is that failure returned: with it
/// unknown whether a fetched-but-unusable release would have accepted. One release's failure never stops the next.
fn accepting_previous(
    environment: &Environment,
    own: &str,
    repo: &Path,
    manifest: &Path,
) -> Result<Option<PathBuf>> {
    let held = previous_binaries(environment, own);
    let releases = previous_releases(environment, own);
    if held.is_empty() && releases.is_empty() {
        return Ok(None);
    }
    let alone = channel_without_previous(environment)?;
    if let Some(binary) = held
        .into_iter()
        .find(|binary| run_check(binary, repo, manifest, &alone))
    {
        return Ok(Some(binary));
    }
    let mut failure: Option<Box<dyn std::error::Error + Send + Sync>> = None;
    for (revision, sha256) in releases {
        if verified_binary(environment, own, &revision, &sha256).is_some() {
            continue;
        }
        match fetch_release(environment, own, &revision, &sha256) {
            Ok(Some(binary)) => {
                if run_check(&binary, repo, manifest, &alone) {
                    return Ok(Some(binary));
                }
            }
            Ok(None) => {}
            Err(error) => {
                // Keep the first failure for the report, but still try the next release.
                if failure.is_none() {
                    failure = Some(format!("the previous channel release {revision} could not be fetched, so it is not known whether the adapters match it: {error}").into());
                }
            }
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

/// Fetch one release the channel names into the place [`verified_tool`] looks, from the address the job shim fetches its own
/// release from. The digest of the channel row decides; anything else is removed again. `Ok(None)` is only "nothing to
/// fetch here" (no `CCID_TOOL_URL`, our own revision, or a system with no digest in the row); a failed download, a wrong
/// digest or a failed write is an error with its cause, since whether the adapters match that release
/// is then unknown rather than refused.
fn fetch_release(
    environment: &Environment,
    own: &str,
    revision: &str,
    sha256: &str,
) -> Result<Option<PathBuf>> {
    let Some(base) = crate::value(environment, "CCID_TOOL_URL") else {
        return Ok(None);
    };
    if revision == own || !is_hex(revision, 40) || !is_hex(sha256, 64) {
        return Ok(None);
    }
    let system = crate::value(environment, "CCID_TOOL_TRIPLE").unwrap_or_else(own_system);
    // A row's `sha256` is its Linux file's: the x86_64 file of another system could never match it.
    if !system.starts_with("aarch64-") && !system.contains("-linux-") {
        return Ok(None);
    }
    let Some(parent) = crate::fleet::shim_channel_copy(environment)
        .parent()
        .map(|p| p.to_owned())
    else {
        return Err("no cache folder for the fetched release".into());
    };
    let folder = parent.join("tools").join(revision).join(&system);
    fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot create {}: {error}", folder.display()))?;
    // Written beside its place and renamed, so that a job running meanwhile never sees half a program.
    let part = tempfile::NamedTempFile::new_in(&folder)
        .map_err(|error| {
            format!(
                "cannot create a temporary file in {}: {error}",
                folder.display()
            )
        })?
        .into_temp_path();
    ccidb::download::fetch(&ccidb::download::Get {
        url: &format!("{base}/{revision}/ccid-{system}"),
        output: &part,
        resume: false,
        args: &[],
        environment: Some(environment),
        // Without it the repository is red: our own forge being away is waited for.
        wait: true,
    })?;
    match sha256_file(&part) {
        Ok(have) if have == sha256 => {}
        Ok(_) => {
            return Err(
                format!("the downloaded bytes do not match the channel's digest {sha256}").into(),
            );
        }
        Err(error) => {
            return Err(format!(
                "cannot read the downloaded bytes to check them against the channel's digest: {error}"
            )
            .into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&part, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot make the downloaded release executable: {error}"))?;
    }
    let path = folder.join("ccid");
    // Check-then-rename stays: the digest was verified above, before this name becomes visible.
    part.persist(&path).map_err(|error| {
        format!(
            "cannot keep the downloaded release at {}: {}",
            path.display(),
            error.error
        )
    })?;
    Ok(Some(path))
}

/// The channel as a release that is asked may see it: it names no further release to ask.
fn channel_without_previous(environment: &Environment) -> Result<tempfile::TempPath> {
    let mut channel = channel_document(environment).ok_or("the channel is not readable")?;
    if let Some(entries) = channel.as_object_mut() {
        entries.remove("previous");
    }
    let file = tempfile::NamedTempFile::new()
        .map_err(|error| format!("cannot write a channel for the previous release: {error}"))?;
    fs::write(file.path(), channel.to_string())
        .map_err(|error| format!("cannot write a channel for the previous release: {error}"))?;
    Ok(file.into_temp_path())
}

/// Whether the release `binary` renders the repository as it is committed; `alone` is the channel it sees.
fn run_check(binary: &Path, repo: &Path, manifest: &Path, alone: &Path) -> bool {
    Command::new(binary)
        .args(["render", "--repo"])
        .arg(repo)
        .arg("--manifest")
        .arg(manifest)
        .arg("--check")
        .env_clear()
        .envs(
            ["PATH", "HOME", "CCID_FLEET_FILE", "CCID_PLACEMENT_FILE"]
                .iter()
                .filter_map(|k| std::env::var_os(k).map(|v| (*k, v))),
        )
        .env("CCID_CHANNEL_FILE", alone)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(crate) fn channel_document(environment: &Environment) -> Option<Value> {
    let path = match crate::value(environment, "CCID_CHANNEL_FILE") {
        Some(path) => PathBuf::from(path),
        None => crate::fleet::shim_channel_copy(environment),
    };
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The verified binaries the machine holds of the channel's previous releases (see [`previous_releases`]).
pub(crate) fn previous_binaries(environment: &Environment, own: &str) -> Vec<PathBuf> {
    previous_releases(environment, own)
        .into_iter()
        .filter_map(|(revision, sha256)| verified_binary(environment, own, &revision, &sha256))
        .collect()
}

/// Revision and digest of the channel's previous releases (newest first, at most `MAX_PREVIOUS`) for the class `own` belongs to.
fn previous_releases(environment: &Environment, own: &str) -> Vec<(String, String)> {
    let Some(channel) = channel_document(environment) else {
        return Vec::new();
    };
    // the class whose CURRENT entry is this binary
    let class = channel
        .get("classes")
        .and_then(Value::as_object)
        .and_then(|classes| {
            classes
                .iter()
                .find(|(_, entry)| entry["revision"] == own)
                .map(|(name, _)| name.clone())
        });
    let entries: Vec<&Value> = match channel.get("previous") {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(single @ Value::Object(_)) => vec![single],
        _ => Vec::new(),
    };
    entries
        .into_iter()
        .take(MAX_PREVIOUS)
        .filter_map(|previous| {
            let entry = class
                .as_deref()
                .and_then(|name| previous.get("classes")?.get(name))
                .or_else(|| previous.get("default"))?;
            let system = crate::value(environment, "CCID_TOOL_TRIPLE").unwrap_or_else(own_system);
            Some((
                entry.get("revision")?.as_str()?.to_owned(),
                digest_of(entry, &system)?.to_owned(),
            ))
        })
        .collect()
}

/// The system whose release runs on this machine, as the job shim names it: the aarch64 Linux release is a static musl
/// binary, every other one is named `<arch>-unknown-linux-gnu`.
fn own_system() -> String {
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-musl".to_owned()
    } else {
        format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
    }
}

/// The digest a channel row names for `system`. A row's `sha256` is the binary of its class's own system (x86_64 Linux,
/// darwin x86_64 for the `macos` class); an aarch64 binary of the same revision is named under `systems` alone, and a row
/// without that entry has none for it: the other digest is never taken in its place.
fn digest_of<'a>(row: &'a Value, system: &str) -> Option<&'a str> {
    if system.starts_with("aarch64-") {
        row.get("systems")?.get(system)?.as_str()
    } else {
        row.get("sha256")?.as_str()
    }
}

fn verified_binary(
    environment: &Environment,
    own: &str,
    revision: &str,
    sha256: &str,
) -> Option<PathBuf> {
    if revision == own {
        return None;
    }
    verified_tool(environment, "ccid", revision, sha256)
}

/// A channel tool (`ccid`, `cidr`) of one revision where this runner already holds it (the tool root, else the shims' own
/// cache), its bytes matching the channel's digest; nothing is fetched.
pub(crate) fn verified_tool(
    environment: &Environment,
    name: &str,
    revision: &str,
    sha256: &str,
) -> Option<PathBuf> {
    if !is_hex(revision, 40) || !is_hex(sha256, 64) {
        return None;
    }
    let triple = crate::value(environment, "CCID_TOOL_TRIPLE").unwrap_or_else(own_system);
    let mut candidates = Vec::new();
    if let Some(root) = crate::value(environment, "CCID_TOOL_ROOT") {
        candidates.push(
            PathBuf::from(root)
                .join(name)
                .join(revision)
                .join(&triple)
                .join(name),
        );
    }
    let cache = crate::fleet::shim_channel_copy(environment)
        .parent()?
        .join("tools");
    // The check shim keeps ccid at `tools/<revision>`, the release shim every tool at `tools/<name>/<revision>`.
    for folder in [cache.join(name), cache] {
        candidates.push(folder.join(revision).join(&triple).join(name));
    }
    candidates
        .into_iter()
        .find(|path| path.is_file() && sha256_file(path).is_ok_and(|have| have == sha256))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const OWN: &str = "a37dbc78f57ea1088588d0fcd35e7b333b2c2fe2";
    const OLD: &str = "0a46dc33f98a6820b789586ed7b5f2eff8db9aa2";

    fn world(script: &str, tamper: bool) -> (tempfile::TempDir, Environment) {
        let dir = tempfile::tempdir().unwrap();
        let triple = own_system();
        let tool = dir.path().join("ccid").join(OLD).join(&triple);
        fs::create_dir_all(&tool).unwrap();
        let binary = tool.join("ccid");
        ccidl::testkit::write_program(&binary, script);
        let sha = sha256_file(&binary).unwrap();
        let sha = if tamper { "0".repeat(64) } else { sha };
        let previous_row = if triple.starts_with("aarch64-") {
            let mut systems = serde_json::Map::new();
            systems.insert(triple, Value::String(sha));
            serde_json::json!({
                "revision": OLD,
                "sha256": "b".repeat(64),
                "systems": systems,
            })
        } else {
            serde_json::json!({"revision": OLD, "sha256": sha})
        };
        let channel = serde_json::json!({
            "default": {"revision": OWN, "sha256": "a".repeat(64)},
            "classes": {"linux": {"revision": OWN, "sha256": "a".repeat(64)}},
            "previous": {"default": previous_row.clone(), "classes": {"linux": previous_row}}
        });
        let file = dir.path().join("channel.json");
        fs::write(&file, channel.to_string()).unwrap();
        let environment: Environment = [
            ("CCID_CHANNEL_FILE".into(), file.into()),
            ("CCID_TOOL_ROOT".into(), dir.path().into()),
        ]
        .into_iter()
        .collect();
        (dir, environment)
    }

    #[test]
    fn the_previous_release_is_found_when_its_digest_matches() {
        let (_dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        assert!(previous_binaries(&environment, OWN).len() == 1);
    }

    #[test]
    fn a_wrong_digest_or_a_missing_binary_or_no_previous_entry_finds_nothing() {
        let (_dir, environment) = world("#!/bin/sh\nexit 0\n", true);
        assert!(
            previous_binaries(&environment, OWN).is_empty(),
            "wrong digest"
        );
        let (dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        let held = dir
            .path()
            .join("ccid")
            .join(OLD)
            .join(own_system())
            .join("ccid");
        fs::remove_file(held).unwrap();
        assert!(
            previous_binaries(&environment, OWN).is_empty(),
            "missing binary"
        );
        let (dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        let file = dir.path().join("channel.json");
        let mut channel: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        channel.as_object_mut().unwrap().remove("previous");
        fs::write(&file, channel.to_string()).unwrap();
        assert!(
            previous_binaries(&environment, OWN).is_empty(),
            "no previous entry"
        );
        // the previous entry naming this very binary is no second opinion
        let (_dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        assert!(previous_binaries(&environment, OLD).is_empty());
    }

    #[test]
    fn the_previous_binary_decides_by_its_exit_status() {
        let (dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        let binary = previous_binaries(&environment, OWN).remove(0);
        let alone = channel_without_previous(&environment).unwrap();
        let manifest = Path::new(".ci/ccid.toml");
        assert!(run_check(&binary, dir.path(), manifest, &alone));
        let (dir, environment) = world("#!/bin/sh\nexit 2\n", false);
        let binary = previous_binaries(&environment, OWN).remove(0);
        assert!(!run_check(&binary, dir.path(), manifest, &alone));
    }

    /// A release asks the ones its channel names, so one that is asked must see none: else two releases ask each other without end.
    #[test]
    fn a_release_that_is_asked_sees_a_channel_that_names_no_other() {
        let (dir, environment) = world(
            "#!/bin/sh\ncp \"$CCID_CHANNEL_FILE\" \"${0%/*}/seen\"\n",
            false,
        );
        let asked = accepting_previous(&environment, OWN, dir.path(), Path::new("ccid.toml"));
        let binary = asked.unwrap().unwrap();
        let seen = fs::read(binary.with_file_name("seen")).unwrap();
        let seen: Value = serde_json::from_slice(&seen).unwrap();
        assert_eq!(seen.get("previous"), None);
        assert_eq!(seen["default"]["revision"], OWN);
    }

    #[test]
    fn an_empty_room_fetches_the_previous_release_and_keeps_it_only_with_its_digest() {
        for tampered in [false, true] {
            let (dir, mut environment) = world("#!/bin/sh\nexit 0\n", tampered);
            let system = own_system();
            // the release leaves the tool root and is served from a folder instead: the room holds nothing
            let held = dir.path().join("ccid").join(OLD).join(&system).join("ccid");
            let served = dir.path().join("served").join(OLD);
            fs::create_dir_all(&served).unwrap();
            fs::rename(&held, served.join(format!("ccid-{system}"))).unwrap();
            let cache = dir.path().join("cache");
            environment.insert("XDG_CACHE_HOME".into(), cache.clone().into());
            environment.insert("PATH".into(), std::env::var_os("PATH").unwrap());
            let kept = cache.join("ccid-channel/tools").join(OLD).join(&system);
            let asked = |environment: &Environment| {
                accepting_previous(environment, OWN, dir.path(), Path::new(".ci/ccid.toml"))
                    .map(|binary| binary.map(|path| path.to_string_lossy().into_owned()))
                    .map_err(|error| error.to_string())
            };
            assert_eq!(asked(&environment), Ok(None), "no CCID_TOOL_URL, no fetch");
            environment.insert(
                "CCID_TOOL_URL".into(),
                format!("file://{}", dir.path().join("served").display()).into(),
            );
            if tampered {
                let error = asked(&environment).unwrap_err();
                assert!(
                    error.starts_with(&format!(
                        "the previous channel release {OLD} could not be fetched, so it is not known whether the adapters match it: "
                    )),
                    "wrong digest is unknown, not drift: {error}"
                );
                assert!(!error.starts_with(DRIFT), "{error}");
                assert_eq!(fs::read_dir(&kept).unwrap().count(), 0, "nothing is left");
            } else {
                assert_eq!(
                    asked(&environment),
                    Ok(Some(kept.join("ccid").to_string_lossy().into_owned()))
                );
                assert_eq!(previous_binaries(&environment, OWN), [kept.join("ccid")]);
            }
        }
    }

    #[test]
    fn a_previous_release_that_cannot_be_fetched_is_unknown_missing_file_and_wrong_digest_and_refusal_is_drift(
    ) {
        // `check()`'s own render is what decides drift; `accepting_previous` decides the error `check()` returns,
        // so this exercises that decision directly. The download must fail fast, not wait for our forge.
        for tamper in [false, true] {
            let (dir, mut environment) = world("#!/bin/sh\nexit 0\n", tamper);
            environment.insert("CCID_RETRY_PAUSE".into(), "0".into());
            environment.insert("XDG_CACHE_HOME".into(), dir.path().join("cache").into());
            environment.insert("PATH".into(), std::env::var_os("PATH").unwrap());
            let system = own_system();
            // The room holds nothing: the held binary exists only as the file the URL would serve.
            let held = dir.path().join("ccid").join(OLD).join(&system).join("ccid");
            fs::remove_file(&held).unwrap();
            environment.insert(
                "CCID_TOOL_ROOT".into(),
                dir.path().join("no-tool-root").into(),
            );
            let served = dir.path().join("served").join(OLD);
            fs::create_dir_all(&served).unwrap();
            if tamper {
                ccidl::testkit::write_program(
                    &served.join(format!("ccid-{system}")),
                    "#!/bin/sh\nexit 0\n",
                );
            }
            environment.insert(
                "CCID_TOOL_URL".into(),
                format!("file://{}", dir.path().join("served").display()).into(),
            );
            let result =
                accepting_previous(&environment, OWN, dir.path(), Path::new(".ci/ccid.toml"));
            let text = result.unwrap_err().to_string();
            assert!(
                text.starts_with(&format!(
                    "the previous channel release {OLD} could not be fetched, so it is not known whether the adapters match it: "
                )),
                "{text}"
            );
            assert!(!text.starts_with(DRIFT), "{text}");
        }
        // A fetched release that refuses is drift (Ok(None)), not unknown.
        let (dir, mut environment) = world("#!/bin/sh\nexit 2\n", false);
        environment.insert("CCID_RETRY_PAUSE".into(), "0".into());
        let system = own_system();
        let held = dir.path().join("ccid").join(OLD).join(&system).join("ccid");
        let served = dir.path().join("served").join(OLD);
        fs::create_dir_all(&served).unwrap();
        fs::rename(&held, served.join(format!("ccid-{system}"))).unwrap();
        environment.insert("XDG_CACHE_HOME".into(), dir.path().join("cache").into());
        environment.insert("PATH".into(), std::env::var_os("PATH").unwrap());
        environment.insert(
            "CCID_TOOL_URL".into(),
            format!("file://{}", dir.path().join("served").display()).into(),
        );
        assert!(
            accepting_previous(&environment, OWN, dir.path(), Path::new(".ci/ccid.toml"))
                .unwrap()
                .is_none(),
            "a fetched release that refuses leaves check() with the drift error"
        );
    }

    #[test]
    fn the_list_is_read_newest_first_capped_at_three_and_a_single_object_is_a_list_of_one() {
        let (dir, environment) = world("#!/bin/sh\nexit 0\n", false);
        let file = dir.path().join("channel.json");
        let mut channel: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let single = channel["previous"].clone();
        assert_eq!(
            previous_binaries(&environment, OWN).len(),
            1,
            "the single-object form"
        );
        // five copies of the same (valid) entry: only MAX_PREVIOUS are considered
        channel["previous"] = Value::Array(vec![
            single.clone(),
            single.clone(),
            single.clone(),
            single.clone(),
            single,
        ]);
        fs::write(&file, channel.to_string()).unwrap();
        assert_eq!(previous_binaries(&environment, OWN).len(), MAX_PREVIOUS);
    }
}
