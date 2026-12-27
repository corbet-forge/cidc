//! Result caching around selected checks through moon (the cmnp adapter), with the shared
//! verdict store in front of it.
//!
//! Each selected check becomes one moon task whose command is the ordinary
//! `ccid check` for that check. ccid owns the manifest and check definitions;
//! cmnp owns how moon runs them (workspace/task generation, tool identity,
//! remote cache, receipts).
//!
//! Before moon runs, the content-keyed verdict store (`docs/verdicts.md`) is
//! asked whether this exact check already passed on this exact content. A hit
//! skips the task entirely, which is what lets CI reuse a land's work. A miss
//! runs the ordinary cached transaction and, on success, records a verdict for
//! the next producer. `--plan` prints the verdict and the bypass reason without
//! running anything.
use crate::{
    cached_verdict::{
        self,
        read_sets::{Marker, SetProof, SetRecord, Slot, State},
    },
    checks, event, failure, load_manifest, select_checks, set, value, Environment, Result, Runner,
    SOURCE_REVISION,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_owned()).collect()
}

/// Run the selected checks through moon so unchanged inputs reuse earlier results.
pub fn run_cached(
    repo: &Path,
    manifest: &Path,
    selectors: &[String],
    plan: bool,
    force: bool,
    require_hit: bool,
) -> Result<()> {
    run_cached_with_environment(
        repo,
        manifest,
        selectors,
        plan,
        force,
        require_hit,
        std::env::vars_os().collect(),
    )
}

pub(crate) use ccidl::executor_check;

/// `ccid cached --plan`: one line per selected check with the verdict and the reason it would
/// run uncached. Executes nothing.
fn plan(
    root: &Path,
    manifest_checks: &BTreeMap<String, crate::Check>,
    executor_checks: &BTreeMap<String, cmnp::executor::Check>,
    selected: &[String],
    environment: &Environment,
    resolved: Option<&BTreeMap<String, String>>,
) -> Result<bool> {
    let mut all_hit = true;
    let keyable: Vec<String> = selected
        .iter()
        .filter(|name| {
            cached_verdict::plan_bypass(&manifest_checks[*name], &executor_checks[*name], root)
                .is_none()
        })
        .cloned()
        .collect();
    // The key names the resolved dependency commits, so the caller floated exactly like a run
    // (Cargo only, in a copy, no check) before a plan can answer hit or miss.
    let prepared = cached_verdict::commit(root, None, environment)
        .inspect_err(|error| {
            event(json!({"event": "verdict-disabled", "reason": error.to_string()}));
        })
        .map(|commit| {
            cached_verdict::prepare_selection(
                root,
                manifest_checks,
                &keyable,
                environment,
                &commit,
                resolved,
            )
        })
        .unwrap_or_default();
    for name in selected {
        if let Some(bypass) =
            cached_verdict::plan_bypass(&manifest_checks[name], &executor_checks[name], root)
        {
            event(json!({
                "event": "cache-plan",
                "check": name,
                "cacheable": false,
                "bypass": bypass,
                "verdict": "uncached",
            }));
            all_hit = false;
            continue;
        }
        let entry = prepared.iter().find(|entry| &entry.check == name);
        let (status, reason) = match entry {
            Some(entry) => {
                let (lookup, _) = cached_verdict::lookup_chain(entry, environment, true);
                (lookup.status.as_str().to_owned(), lookup.reason)
            }
            None => (
                "unavailable".to_owned(),
                Some("the verdict key cannot be computed here".to_owned()),
            ),
        };
        all_hit &= status == "hit";
        event(json!({
            "event": "cache-plan",
            "check": name,
            "cacheable": true,
            "bypass": null,
            "verdict": status,
            "reason": reason,
        }));
        if let Some(entry) = entry {
            cached_verdict::plan_event(entry, environment);
        }
    }
    Ok(all_hit)
}

/// The receipt line for a verdict hit. `run-cached.sh` asserts that the declared receipt exists
/// after `ccid cached`; a hit must leave the same evidence as a computed run.
fn write_hit_receipt(state: &Path, name: &str, key: &str) -> Result<()> {
    let directory = state.join("results");
    std::fs::create_dir_all(&directory)?;
    let receipt = json!({
        "event": "verdict-hit",
        "check": name,
        "key": key,
        "result": "success",
    });
    std::fs::write(
        directory.join(format!("{name}.jsonl")),
        format!("{receipt}\n"),
    )?;
    Ok(())
}

/// The kept pass with skips of a check's key, or of its whole-tree key when the key is narrowed.
fn kept_with_skips(
    entry: &crate::cached_verdict::Prepared,
    environment: &Environment,
) -> Option<(String, Vec<String>)> {
    let found = |entry: &crate::cached_verdict::Prepared| {
        crate::cached_verdict::lookup_with_skips(entry, environment)
            .map(|skipped| (entry.key.clone(), skipped))
    };
    found(entry).or_else(|| {
        entry
            .is_narrowed()
            .then(|| entry.whole_tree().ok())
            .flatten()
            .and_then(|whole| found(&whole))
    })
}

/// The receipt of a check answered by a pass with skips: it names them, so a caller that keeps its own record of passes
/// hears of them as after the run itself.
fn write_skips_receipt(state: &Path, name: &str, key: &str, skipped: &[String]) -> Result<()> {
    let directory = state.join("results");
    std::fs::create_dir_all(&directory)?;
    let receipt = json!({
        "event": "check-success",
        "check": name,
        "key": key,
        "skips": {"known": true, "skipped": skipped},
    });
    std::fs::write(
        directory.join(format!("{name}.jsonl")),
        format!("{receipt}\n"),
    )?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Remove stale metrics and selected-check receipts before a new run writes fresh ones.
fn clear_stale_state(state: &Path, selected: &[String]) -> Result<()> {
    remove_if_exists(&state.join("cache-metrics.json"))?;
    for name in selected {
        remove_if_exists(&state.join("results").join(format!("{name}.jsonl")))?;
    }
    Ok(())
}

/// Read `cache-metrics.json` from `state`, reporting a clear mismatch error instead of bare ENOENT
/// when `CCID_STATE_DIR` is set while an older pinned `cmnp` wrote to `<root>/.ccid`.
pub(crate) fn read_metrics_file(
    root: &Path,
    state: &Path,
    environment: &Environment,
) -> std::result::Result<Vec<u8>, std::io::Error> {
    let path = state.join("cache-metrics.json");
    match std::fs::read(&path) {
        Ok(bytes) => Ok(bytes),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && value(environment, ccidl::STATE_DIR_ENV).is_some()
                && root.join(".ccid/cache-metrics.json").is_file() =>
        {
            Err(std::io::Error::other(format!(
                "{} is set, but cmnp wrote cache-metrics.json into {} instead of {}: update the cmnp dependency to a revision that supports {}",
                ccidl::STATE_DIR_ENV,
                root.join(".ccid").display(),
                state.display(),
                ccidl::STATE_DIR_ENV,
            )))
        }
        Err(error) => Err(error),
    }
}

/// A check the executor answered from its cache ran nothing. Where the receipt it restored says that a test was
/// skipped, or does not say, that answer is the pass nobody may reuse, and the check runs now. Only the restored receipt
/// can tell: a fresh checkout holds none before the run.
fn run_doubtful_replays(request: &cmnp::executor::Request) -> cmnp::Result<()> {
    let state = ccidl::state_dir(&request.repo, &request.environment);
    let path = state.join("cache-metrics.json");
    let measured = || -> cmnp::Result<serde_json::Value> {
        Ok(serde_json::from_slice(&read_metrics_file(
            &request.repo,
            &state,
            &request.environment,
        )?)?)
    };
    let mut first = measured()?;
    let doubtful: Vec<String> = request
        .selected
        .iter()
        .filter(|name| {
            first["checks"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|one| one["check"] == name.as_str() && one["computed"] == 0)
                && crate::skips::refusal_in(&state, name).is_some()
        })
        .cloned()
        .collect();
    if doubtful.is_empty() {
        return Ok(());
    }
    event(json!({
        "event": "replay-refused",
        "checks": doubtful,
        "reason": "the stored run says that a test was skipped, or does not say",
    }));
    // The run made again is an ordinary run of the executor under an identity nothing was stored for: the same
    // conditions as any computed check, so a clean one is kept, and a later checkout is not left to run it for ever. A
    // forced run would see the whole environment of this process and could not be kept.
    let mut again = request.clone();
    again.selected.clone_from(&doubtful);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    again.tool_revision = format!("{} again {nanos}", request.tool_revision);
    cmnp::executor::execute(&again)?;
    // One account of the whole selection: what stood, and what ran again.
    let second = measured()?;
    let replaced =
        |one: &serde_json::Value| doubtful.iter().any(|name| one["check"] == name.as_str());
    let mut checks: Vec<serde_json::Value> = first["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|one| !replaced(one))
        .cloned()
        .collect();
    checks.extend(with_earlier_waits(&first, &second));
    let mut bypassed: Vec<serde_json::Value> =
        first["bypassed"].as_array().cloned().unwrap_or_default();
    bypassed.extend(second["bypassed"].as_array().into_iter().flatten().cloned());
    let hits = checks.iter().filter(|one| one["computed"] == 0).count();
    let requests = checks.len();
    first["result"] = json!({
        "hits": hits,
        "requests": requests,
        "hit_rate": if requests == 0 { None } else { Some(hits as f64 / requests as f64) },
    });
    first["checks"] = json!(checks);
    first["bypassed"] = json!(bypassed);
    std::fs::write(&path, serde_json::to_vec_pretty(&first)?)?;
    Ok(())
}

/// The lines of the second run, each with what its check waited in the first one too: a run that waited for an identical
/// one and then refused what it got has waited all the same, and without this the time counted as work.
fn with_earlier_waits(
    first: &serde_json::Value,
    second: &serde_json::Value,
) -> Vec<serde_json::Value> {
    let lines = |metrics: &serde_json::Value| metrics["checks"].as_array().cloned();
    let earlier = lines(first).unwrap_or_default();
    let mut again = lines(second).unwrap_or_default();
    for line in &mut again {
        let waited: f64 = earlier
            .iter()
            .filter(|one| one["check"] == line["check"])
            .filter_map(|one| one["wait_seconds"].as_f64())
            .sum();
        if waited > 0.0 {
            line["wait_seconds"] = json!(waited + line["wait_seconds"].as_f64().unwrap_or(0.0));
        }
    }
    again
}

/// Merge the verdict hits in front of the ordinary cache measurements, so both `ccid cached`
/// and a nested `ccid check` see one complete selection.
/// `merge_executor` is true only when `cmnp::executor::execute` ran and succeeded in this
/// invocation; otherwise any existing `cache-metrics.json` is stale and must not be merged.
fn write_metrics(
    state: &Path,
    hits: &[serde_json::Value],
    bypassed: &BTreeSet<String>,
    merge_executor: bool,
) -> Result<()> {
    let path = state.join("cache-metrics.json");
    let mut checks: Vec<serde_json::Value> = hits.to_vec();
    let mut all_bypassed: BTreeSet<String> = bypassed.clone();
    if merge_executor {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(metrics) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                checks.extend(metrics["checks"].as_array().into_iter().flatten().cloned());
                for item in metrics["bypassed"].as_array().into_iter().flatten() {
                    if let Some(name) = item["check"].as_str() {
                        all_bypassed.insert(name.to_owned());
                    }
                }
            }
        }
    }
    let requests = checks.len();
    let hit_count = checks.iter().filter(|entry| entry["computed"] == 0).count();
    let bypassed: Vec<serde_json::Value> = all_bypassed
        .into_iter()
        .map(|check| json!({"check": check}))
        .collect();
    let summary = json!({
        "event": "cache-run",
        "checks": checks,
        "bypassed": bypassed,
        "result": {
            "hits": hit_count,
            "requests": requests,
            "hit_rate": if requests == 0 { None } else { Some(hit_count as f64 / requests as f64) },
        },
        "compile": null,
        "nix_eval": null,
        "fetch": null,
    });
    std::fs::create_dir_all(state)?;
    std::fs::write(&path, serde_json::to_vec_pretty(&summary)?)?;
    event(summary);
    Ok(())
}

pub(crate) fn run_cached_with_environment(
    repo: &Path,
    manifest: &Path,
    selectors: &[String],
    plan_only: bool,
    force: bool,
    require_hit: bool,
    environment: Environment,
) -> Result<()> {
    let _report = (!plan_only).then(ccidl::wait::report);
    // A caller's file for skipped tests ([`crate::skips::VARIABLE`]) hears of every check, however it was answered.
    let caller = environment
        .get(std::ffi::OsStr::new(crate::skips::VARIABLE))
        .cloned();
    // Capture the scoped state dir before moving `environment` so scheduler scope vars are kept.
    let state_after = (caller.is_some() && !plan_only)
        .then(|| {
            repo.canonicalize()
                .ok()
                .map(|root| ccidl::state_dir(&root, &environment))
        })
        .flatten();
    run_selection(
        repo,
        manifest,
        selectors,
        plan_only,
        force,
        require_hit,
        environment,
    )?;
    let Some(file) = caller.filter(|_| !plan_only) else {
        return Ok(());
    };
    let root = repo.canonicalize()?;
    let state = state_after.unwrap_or_else(|| ccidl::state_dir(&root, &Environment::new()));
    let (parsed, _) = load_manifest(&root, manifest)?;
    for name in select_checks(&parsed, selectors)? {
        // The other checks ran directly and told the caller themselves.
        if checks::cache_eligible(&parsed.checks[&name]) {
            let skipped = crate::skips::answered_in(&state, &name);
            crate::skips::tell(Path::new(&file), &name, skipped.as_deref())?;
        }
    }
    Ok(())
}

fn run_selection(
    repo: &Path,
    manifest: &Path,
    selectors: &[String],
    plan_only: bool,
    mut force: bool,
    require_hit: bool,
    mut environment: Environment,
) -> Result<()> {
    let caller = environment.remove(std::ffi::OsStr::new(crate::skips::VARIABLE));
    // Adapters legitimately invoke the verified runtime by absolute path.
    // Re-enter that same executable for cache misses even if PATH has no ccid
    // (or an older one). Keep the task command logical; tool bytes are hashed.
    let current = std::env::current_exe()?;
    if current
        .file_name()
        .is_some_and(|name| name == "ccid" || name == "ccid.exe")
    {
        let mut paths = vec![current
            .parent()
            .ok_or_else(|| failure("Missing runtime directory"))?
            .to_owned()];
        if let Some(path) = environment.get(std::ffi::OsStr::new("PATH")) {
            paths.extend(std::env::split_paths(path));
        }
        environment.insert("PATH".into(), std::env::join_paths(paths)?);
    }
    crate::safe_relative(manifest)?;
    let root = repo.canonicalize()?;
    let (mut parsed, bytes) = load_manifest(&root, manifest)?;
    let selected = select_checks(&parsed, selectors)?;
    crate::provide_release_fleet(&mut environment);
    // Before any verdict key or moon task is computed: the digest of the fleet data a
    // `fleet = true` check will read (declared in its cache_env by the manifest load).
    crate::fleet::bind_selection(&parsed.checks, &selected, &mut environment, false)?;
    // One float for the whole selection, in a copy (the checkout is never written), or the one
    // an enclosing `ccid check` handed over. Its digest becomes declared environment of every
    // selected check, so the verdict store and the moon tasks key the locks the checks build;
    // the moon tasks receive the locks and build exactly them.
    let float = crate::float::establish(&root, &mut environment, false)?;
    if float.is_some() {
        crate::float::bind(&mut parsed.checks, &selected);
    }
    let resolved = float.as_ref().map(|handover| &handover.resolution.commits);
    let mut executor_checks = BTreeMap::new();
    for name in &selected {
        executor_checks.insert(name.clone(), executor_check(&parsed.checks[name]));
    }
    let project = cmnp::executor::project_id(&parsed.project);
    let remote = cmnp::executor::remote_cache(&environment)?;
    let manifest_arg = manifest
        .to_str()
        .ok_or_else(|| failure("Manifest path must be valid UTF-8"))?;
    event(
        json!({"event":"cached-plan","project":project,"checks":selected,
        "remote_cache":remote.is_some(),"force":force,
        "source_commit":value(&environment,"CI_COMMIT_SHA"),
        "manifest_sha256":hex::encode(Sha256::digest(&bytes)),"tool_revision":SOURCE_REVISION}),
    );
    if plan_only {
        let all_hit = plan(
            &root,
            &parsed.checks,
            &executor_checks,
            &selected,
            &environment,
            resolved,
        )?;
        if require_hit && !all_hit {
            return Err(failure(
                "--require-hit: not every selected check has a verdict for this tree",
            ));
        }
        return Ok(());
    }
    // A check that declares an opt-out, or that the purity scan finds reading run metadata or
    // live state (unless it declares cache_pure = true), has no content key by construction: it
    // always runs uncached.
    let verdict_names: Vec<String> = selected
        .iter()
        .filter(|name| {
            cached_verdict::plan_bypass(&parsed.checks[*name], &executor_checks[*name], &root)
                .is_none()
        })
        .cloned()
        .collect();
    let use_verdicts =
        value(&environment, "CCID_RESULT_CACHE").is_some() && !verdict_names.is_empty();
    if !use_verdicts && !verdict_names.is_empty() {
        // Without a store no key is computed, so a key that cannot be built (a tool that cannot
        // be identified) shows only where the store exists. Say so: a run here is not evidence
        // that the same run on CI keys cleanly.
        event(json!({
            "event": "verdict-disabled",
            "reason": "CCID_RESULT_CACHE is not provisioned: no verdict key is computed in this run",
            "checks": verdict_names,
        }));
    }
    if use_verdicts {
        if let Some(folder) = value(&environment, "CCID_RESULT_CACHE") {
            if !Path::new(&folder).is_dir() {
                eprintln!("WARNING: CCID_RESULT_CACHE names a folder that does not exist: {folder}. Passes may not be stored.");
                event(json!({"event": "verdict-store-missing", "path": folder}));
            }
        }
    }
    let _own_files = crate::own_files::Ignored::of(&root);
    let state = ccidl::state_dir(&root, &environment);
    clear_stale_state(&state, &selected)?;
    let producer = if use_verdicts {
        Some(cached_verdict::producer(None, &environment)?)
    } else {
        None
    };
    let mut steps = crate::steps::Steps::start();
    let mut prepared = Vec::new();
    let mut hits = BTreeSet::new();
    let mut hit_metrics = Vec::new();
    if use_verdicts {
        // The float above already resolved: the key names the commits the check will build.
        // Anything that prevents an exact key disables the verdict layer for this run, never
        // guesses.
        match cached_verdict::commit(&root, None, &environment).map(|commit| {
            cached_verdict::prepare_selection(
                &root,
                &parsed.checks,
                &verdict_names,
                &environment,
                &commit,
                resolved,
            )
        }) {
            Ok(entries) => {
                prepared = entries;
                if !force {
                    for slot in prepared.iter_mut() {
                        // A narrowed key is asked first and the whole-tree key second: a run that
                        // could not prove the read-set stored its pass under the latter.
                        let (lookup, answered) =
                            cached_verdict::lookup_chain(slot, &environment, false);
                        let entry = answered.as_ref().unwrap_or(&*slot);
                        if lookup.status == cached_verdict::Status::Hit {
                            // The verdict answers for the check; its declared outputs are the
                            // evidence later steps archive. Restore them byte-for-byte first, or
                            // treat the lookup as a miss so a real run produces them.
                            match cached_verdict::restore_outputs(entry, &environment) {
                                Ok(()) => {
                                    event(json!({
                                        "event": "cache-check",
                                        "check": entry.check,
                                        "key": entry.key,
                                        "status": "cached",
                                        "computed": 0,
                                        "verdict": "hit",
                                    }));
                                    write_hit_receipt(&state, &entry.check, &entry.key)?;
                                    hit_metrics.push(json!({
                                        "event": "cache-check",
                                        "check": entry.check,
                                        "key": entry.key,
                                        "status": "cached",
                                        "computed": 0,
                                    }));
                                    hits.insert(entry.check.clone());
                                }
                                Err(error) => event(json!({
                                    "event": "verdict-inspect",
                                    "check": entry.check,
                                    "key": entry.key,
                                    "status": "miss",
                                    "reason": format!(
                                        "the verdict's stored outputs are unavailable: {error}"
                                    ),
                                })),
                            }
                        } else if let Some((key, skipped)) = kept_with_skips(entry, &environment) {
                            event(json!({
                                "event": "verdict-hit-with-skips",
                                "check": entry.check,
                                "key": key,
                                "reason": "this tree passed on this class of runner with these tests skipped",
                                "skipped": skipped,
                            }));
                            write_skips_receipt(&state, &entry.check, &key, &skipped)?;
                            hit_metrics.push(json!({
                                "event": "cache-check",
                                "check": entry.check,
                                "key": key,
                                "status": "cached",
                                "computed": 0,
                            }));
                            hits.insert(entry.check.clone());
                        } else if lookup.status == cached_verdict::Status::Miss {
                            event(cached_verdict::last_pass::miss(slot));
                        } else {
                            event(json!({
                                "event": "verdict-inspect",
                                "check": entry.check,
                                "key": entry.key,
                                "status": lookup.status.as_str(),
                                "reason": lookup.reason,
                            }));
                        }
                    }
                }
            }
            Err(error) => {
                // The commit named is not the tree that is here: no store of passes is asked or told
                // anything, the executor's result cache included. Without a commit named (a folder
                // that is no repository) that cache still keys the files themselves.
                let named = value(&environment, "CI_COMMIT_SHA").is_some();
                force |= named;
                event(json!({
                    "event": "verdict-disabled",
                    "reason": if named {
                        format!("{error}: the checks run, and no stored pass is read or written")
                    } else {
                        error.to_string()
                    },
                }));
            }
        }
    }
    let misses: Vec<String> = selected
        .iter()
        .filter(|name| !hits.contains(*name))
        .cloned()
        .collect();
    if misses.is_empty() {
        // Every selected check answered from the shared store: no moon, no build.
        write_metrics(&state, &hit_metrics, &BTreeSet::new(), false)?;
        return Ok(());
    }
    // Ineligible checks are not sent to the cached executor; run them as ordinary checks so a
    // broader selection still behaves like `ccid check`. `run_checks` degrades them itself.
    let (runnable, direct): (Vec<String>, Vec<String>) = misses
        .into_iter()
        .partition(|name| checks::cache_eligible(&parsed.checks[name]));
    // They build this run's float too (the hand-over is in `environment`), never a second one.
    for name in &direct {
        let mut own = environment.clone();
        if let Some(file) = &caller {
            own.insert(crate::skips::VARIABLE.into(), file.clone());
        }
        crate::run_checks_in(&root, manifest, std::slice::from_ref(name), &own)?;
    }
    if runnable.is_empty() {
        if use_verdicts {
            write_metrics(&state, &hit_metrics, &BTreeSet::new(), false)?;
        }
        return Ok(());
    }
    let runner = Runner::new(root.clone(), environment.clone(), Duration::from_secs(120))?;
    let path_ccid = runner.run(&argv(&["ccid", "source-revision"]), true)?;
    if path_ccid != SOURCE_REVISION {
        return Err(failure(format!(
            "The ccid on PATH ({path_ccid}) must be this verified revision ({SOURCE_REVISION})"
        )));
    }
    // The ordinary result cache still owns the check execution and its attempt ledger; the
    // verdict store only answers before and records after it.
    let started_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // A narrowed key is a claim made from an earlier measurement. The run that stores a verdict
    // under it proves the claim on that run: the check executes in a copy that holds its
    // read-set and nothing else (`docs/verdicts.md#narrowed-keys`). A check that cannot be
    // proven runs on the whole tree below, and its pass is stored under the whole-tree key.
    // A read-set the store already knows to be stale is not proven again: it is measured again
    // by one traced whole-tree run (`docs/verdicts.md#re-measuring-a-stale-read-set`).
    let proofs = prove_runnable(
        &root,
        &mut prepared,
        &runnable,
        &parsed.checks,
        &executor_checks,
        &project,
        manifest_arg,
        &environment,
    );
    let executed = proofs.executed;
    let mut remaining = proofs.remaining;
    let mut follow_up = proofs.follow_up;
    hit_metrics.extend(proofs.metrics);
    for (name, marker) in proofs.measure {
        let Some(entry) = prepared.iter().find(|entry| entry.check == name) else {
            remaining.push(name);
            continue;
        };
        match measure_whole_tree(
            &root,
            entry,
            &parsed.checks[&name],
            &marker,
            manifest_arg,
            &environment,
            producer.as_ref(),
        ) {
            Measure::Unavailable(reason) => {
                event(json!({
                    "event": "read-set-measure",
                    "check": name,
                    "status": "unavailable",
                    "reason": reason,
                }));
                remaining.push(name);
            }
            Measure::Failed(reason) => {
                event(json!({
                    "event": "read-set-measure",
                    "check": name,
                    "status": "failed",
                    "reason": reason,
                }));
                // Green without the tracer: the check cannot be traced. Red: it is a red check.
                if let Some(slot) = entry.slot() {
                    follow_up.push(FollowUp::Refuse {
                        slot,
                        marker,
                        candidate: None,
                    });
                }
                remaining.push(name);
            }
            Measure::Passed(measured) => {
                if let (Some(slot), Some(record)) = (entry.slot(), measured) {
                    follow_up.push(FollowUp::Measured {
                        slot,
                        marker,
                        record,
                    });
                }
                hit_metrics.push(json!({
                    "event": "cache-check",
                    "check": entry.check,
                    "key": entry.key,
                    "status": "computed",
                    "computed": 1,
                }));
            }
        }
    }
    let executor_ran = !remaining.is_empty();
    let remaining_names = remaining.join(", ");
    let (mut late, mut ran_out) = (None, None);
    let outcome = if remaining.is_empty() {
        Ok(())
    } else {
        // The executor keys the files it finds and leaves some out by name. What git tracks is bound here.
        let mut tool_revision = executor_semantics(&environment);
        if let Some(tracked) = crate::cache::tracked_digest(&root)? {
            tool_revision = format!("{tool_revision} tracked {tracked}");
        }
        let mut bounded = environment.clone();
        let work = waiting_room(&mut bounded);
        offer_measurement(&mut bounded, &prepared, &remaining, &parsed.checks, force);
        let names = remaining.clone();
        let asked = unix_now();
        let request = cmnp::executor::Request {
            repo: root.clone(),
            project,
            manifest_arg: manifest_arg.to_owned(),
            checks: executor_checks,
            selected: remaining,
            plan: false,
            force,
            tool: "ccid".into(),
            tool_revision,
            environment: bounded.into_iter().collect::<cmnp::Environment>(),
        };
        steps.done("result keys");
        let (started, before) = (Instant::now(), ccidl::wait::ledger());
        // A check that loops burns processor time and is never ended: say when it runs far past what it usually takes.
        let usual: Option<u64> = names
            .iter()
            .map(|name| {
                let slot = prepared.iter().find(|entry| entry.check == *name)?;
                cached_verdict::last_pass::usual(slot)
            })
            .sum();
        let notice = usual.map(|usual| overdue_notice(names.join(", "), usual));
        let outcome =
            cmnp::executor::execute(&request).and_then(|()| run_doubtful_replays(&request));
        drop(notice);
        enter_run_waits(&state, &names, asked);
        late = overrun(work, started, &before);
        ran_out = executor_ran_out(work, started.elapsed());
        outcome
    };
    // Only the executor's run decides what ran uncached: without one, the metrics file in the
    // checkout is a previous invocation's.
    let bypassed = if executor_ran {
        cached_verdict::bypassed_in(&state)
    } else {
        BTreeSet::new()
    };
    let outcome = match outcome {
        // The executor's own end of a task says only "interrupted": name the limit that ran out.
        Err(error) => Err(failure(
            [
                Some(format!("moon failed for checks {remaining_names}: {error}")),
                ran_out.or(late),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; "),
        )),
        Ok(()) => late.map_or(Ok(()), |late| Err(failure(late))),
    };
    if outcome.is_ok() {
        if let Some(producer) = &producer {
            let recorded = cached_verdict::record_success(
                &prepared,
                &bypassed,
                &executed,
                producer,
                started_at,
                &environment,
            )?;
            // The whole-tree runs passed: what the failed proofs found is now known to be
            // staleness, and not a red check.
            apply_follow_ups(&follow_up, &recorded, producer, &environment);
        }
    }
    if use_verdicts {
        write_metrics(
            &state,
            &hit_metrics,
            &bypassed,
            executor_ran && outcome.is_ok(),
        )?;
    }
    outcome
}

/// Name the store of coverage measurements to the run of the one check among `running` that measures, with what a
/// measurement must have been made from. Under `--force` what is stored is not read and the new one replaces it. Not
/// where two checks of the selection measure: the run has one store to name.
fn offer_measurement(
    environment: &mut Environment,
    prepared: &[cached_verdict::Prepared],
    running: &[String],
    checks: &BTreeMap<String, crate::Check>,
    force: bool,
) {
    use ccidc::coverage::measurement::{ANEW, SOURCES, STORE};
    for name in [STORE, SOURCES] {
        environment.remove(std::ffi::OsStr::new(name));
    }
    let mut measuring = running
        .iter()
        .filter(|name| checks.get(*name).is_some_and(crate::runs_coverage));
    let (Some(name), None) = (measuring.next(), measuring.next()) else {
        return;
    };
    let Some(entry) = prepared.iter().find(|entry| entry.check == *name) else {
        return;
    };
    let Some(cache) = value(environment, "CCID_RESULT_CACHE") else {
        return;
    };
    match entry.measured_sources() {
        Ok(mut sources) => {
            if force {
                sources.push_str(ANEW);
            }
            let slot = entry.measured_slot();
            set(environment, STORE, format!("{cache}/measurements/{slot}"));
            set(environment, SOURCES, sources);
        }
        Err(error) => eprintln!("ccid: no stored coverage measurement is used: {error}"),
    }
}

/// How long a selection may work before it is told of: three times what it usually takes, and ten minutes more than it.
fn overdue_after(usual: u64) -> Duration {
    Duration::from_secs(usual.saturating_mul(3).max(usual.saturating_add(600)))
}

/// Say once, when `checks` run far past their `usual` seconds while the returned guard lives. Nothing is ended.
fn overdue_notice(checks: String, usual: u64) -> std::sync::mpsc::Sender<()> {
    let (guard, over) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let started = Instant::now();
        if over.recv_timeout(overdue_after(usual))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            let running = started.elapsed().as_secs();
            eprintln!("ccid: {checks} has run {running} s, waits included; it usually works {usual} s. Nothing ends it: see whether it loops.");
            event(json!({
                "event": "check-overdue",
                "checks": checks,
                "running_seconds": running,
                "usual_seconds": usual,
            }));
        }
    });
    guard
}

/// The executor has one clock for a task, and it runs while the task waits: it gets twice the time limit. The
/// work keeps the limit itself, which the task's ccid reads from this variable, and [`overrun`] holds the whole
/// selection to it. The variable is no check input: no `CCID_` name is keyed.
const WORK_TIMEOUT: &str = "CCID_WORK_TIMEOUT";

/// Give the executor room for waiting, and return the time limit of the work.
fn waiting_room(environment: &mut Environment) -> u64 {
    let work: u64 = value(environment, "CI_TIMEOUT")
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or(ccidz::NO_LIMIT);
    set(environment, WORK_TIMEOUT, work.to_string());
    set(
        environment,
        "CI_TIMEOUT",
        work.saturating_mul(2).to_string(),
    );
    work
}

/// In a run below the executor: hold `CI_TIMEOUT` to the work's limit. moon's task, and the run that stands in for
/// it, get only the variables the key names and the runner's plumbing, so the limit does not reach them: half of
/// what the executor hands on is never more than it.
pub(crate) fn bound_work(environment: &mut Environment, cache_child: bool) {
    let work = value(environment, WORK_TIMEOUT).and_then(|seconds| seconds.parse::<u64>().ok());
    environment.remove(std::ffi::OsStr::new(WORK_TIMEOUT));
    let Some(given) =
        value(environment, "CI_TIMEOUT").and_then(|seconds| seconds.parse::<u64>().ok())
    else {
        return;
    };
    let bound = match work {
        Some(work) => given.min(work),
        None if cache_child => (given / 2).max(1),
        None => return,
    };
    set(environment, "CI_TIMEOUT", bound.to_string());
}

/// What a failed run of the executor has to add when it lasted as long as a task may: twice the limit, the waiting
/// included ([`waiting_room`]). On a loaded machine that comes before the work has had its own limit.
fn executor_ran_out(work: u64, lasted: Duration) -> Option<String> {
    (lasted >= Duration::from_secs(work.saturating_mul(2))).then(|| {
        format!(
            "time limit: it did not end within CI_TIMEOUT ({work} s of work, and as long again for waiting), which is no failed assertion"
        )
    })
}

/// Why a run of the executor that passed is red all the same: it worked longer than `work` seconds, the waits it
/// entered since `before` left out. Its tasks each have at most that; together they have no more.
fn overrun(work: u64, started: Instant, before: &ccidl::wait::Ledger) -> Option<String> {
    let worked = started
        .elapsed()
        .saturating_sub(ccidl::wait::total(&ccidl::wait::since(before)));
    (worked > Duration::from_secs(work)).then(|| {
        format!(
            "Check deadline exceeded: the selection worked {} s, CI_TIMEOUT is {work}",
            worked.as_secs()
        )
    })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Enter what the run of `check` in `state` waited, as its receipt tells: a run begun before `since` is a result
/// replayed from the cache, which waited for nothing now.
fn enter_waits(state: &Path, check: &str, since: u64) {
    if let Some(time) = cached_verdict::receipt_time_in(state, check, since) {
        ccidl::wait::add_seconds(&time.waiting);
    }
}

/// What the executor's run of `names` waited: what each check's run told, and the waits for identical runs.
fn enter_run_waits(state: &Path, names: &[String], since: u64) {
    // A replayed result brings the receipt of the run that computed it: those waits were that run's.
    let replayed: BTreeSet<String> = fs::read(state.join("cache-metrics.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|metrics| metrics["checks"].as_array().cloned())
        .into_iter()
        .flatten()
        .filter(|check| check["computed"] == 0)
        .filter_map(|check| check["check"].as_str().map(str::to_owned))
        .collect();
    for name in names {
        if !replayed.contains(name) {
            enter_waits(state, name, since);
        }
    }
    enter_identical_run_waits(state);
}

/// The executor's own wait for another run of the same key, which it reports in its metrics.
fn enter_identical_run_waits(state: &Path) {
    let Some(metrics) = fs::read(state.join("cache-metrics.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    else {
        return;
    };
    for check in metrics["checks"].as_array().into_iter().flatten() {
        match check["wait_seconds"].as_f64() {
            Some(waited) if waited >= 1.0 => {
                eprintln!("ccid: waited {waited:.1} s for an identical run");
                ccidl::wait::add_seconds(&BTreeMap::from([("identical-run".to_owned(), waited)]));
            }
            _ => {}
        }
    }
}

/// What the proving runs of one invocation decided.
pub(crate) struct Proofs {
    /// Every narrowed check that was asked to run: `true` when its pass proved the read-set.
    pub executed: BTreeMap<String, bool>,
    /// The checks still to run on the whole tree: every check that has no narrowed key, and
    /// every narrowed one that could not be proven.
    pub remaining: Vec<String>,
    /// The checks whose read-set is known to be stale and not yet measured again: each runs once
    /// on the whole tree under the tracer instead of in the executor, with the marker that says so.
    pub measure: Vec<(String, Box<Marker>)>,
    /// The metrics lines of the checks the proving runs computed.
    pub metrics: Vec<serde_json::Value>,
    /// What to put in the store once the whole-tree runs have passed.
    pub follow_up: Vec<FollowUp>,
}

/// A change of the store's read-set state that waits for the whole-tree run of the same check:
/// only a pass there shows that the failed proof meant a stale read-set and not a red check.
pub(crate) enum FollowUp {
    /// The read-set with `inputs` failed its proof and the whole-tree run passed.
    Stale {
        slot: Slot,
        inputs: String,
        base: String,
        since: String,
    },
    /// A traced run passed and measured `record`: a candidate, or the whole tree when it is empty.
    Measured {
        slot: Slot,
        marker: Box<Marker>,
        record: Box<SetRecord>,
    },
    /// A run passed in the copy that holds only the candidate's files.
    Proven {
        slot: Slot,
        candidate: Box<SetRecord>,
        proof: SetProof,
    },
    /// The traced read-set failed its proof as well.
    Refuse {
        slot: Slot,
        marker: Box<Marker>,
        /// `None`: the check failed under the tracer and passed without it.
        candidate: Option<Box<SetRecord>>,
    },
}

/// How one proving run ended.
enum Proof {
    /// The check passed in the proving copy.
    Proven,
    /// The check failed there: the read-set is stale, or the check is red (the whole-tree run
    /// tells which).
    Failed,
    /// It passed, and a file outside the read-set was opened in the checkout only: by the check, or by another
    /// program that works there. The read-set is measured again; one that was just measured is kept.
    Outside,
    /// No proof could be made (no copy, no watch, outputs that could not be moved): says nothing about the
    /// read-set.
    Unavailable,
}

/// Run each narrowed check of `runnable` that is not known to be stale in its proving copy, in
/// order (see [`prove_narrowed`]). A key whose read-set is stale is not proven again: it waits for
/// its traced measurement; the measurement that arrived is proven instead of the key's own.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prove_runnable(
    root: &Path,
    prepared: &mut [cached_verdict::Prepared],
    runnable: &[String],
    declared: &BTreeMap<String, crate::Check>,
    executor_checks: &BTreeMap<String, cmnp::executor::Check>,
    project: &str,
    manifest_arg: &str,
    environment: &Environment,
) -> Proofs {
    let mut proofs = Proofs {
        executed: BTreeMap::new(),
        remaining: Vec::new(),
        measure: Vec::new(),
        metrics: Vec::new(),
        follow_up: Vec::new(),
    };
    for name in runnable {
        let Some(index) = prepared
            .iter()
            .position(|entry| &entry.check == name && entry.is_narrowed())
        else {
            proofs.remaining.push(name.clone());
            continue;
        };
        let entry = prepared[index].clone();
        let prove = |keyed: &cached_verdict::Prepared| {
            prove_narrowed(
                root,
                keyed,
                executor_checks,
                project,
                manifest_arg,
                environment,
            )
        };
        let computed = |keyed: &cached_verdict::Prepared| {
            json!({
                "event": "cache-check",
                "check": keyed.check,
                "key": keyed.key,
                "status": "computed",
                "computed": 1,
            })
        };
        let state = match (entry.slot(), entry.read_set_inputs()) {
            (Some(slot), Some(inputs)) => slot.state(inputs, environment),
            _ => State::Open,
        };
        // Every narrowed check that runs is recorded: under the narrowed key when its read-set
        // was proven, under the whole-tree key otherwise.
        proofs.executed.insert(name.clone(), false);
        if let Some(reason) = no_proving_run(root, &declared[name], environment) {
            event(json!({
                "event": "verdict-narrowing",
                "check": name,
                "scope": "tree",
                "remeasure": false,
                "reason": reason,
            }));
            proofs.remaining.push(name.clone());
            continue;
        }
        match state {
            State::Open => match prove(&entry) {
                Proof::Proven => {
                    proofs.executed.insert(name.clone(), true);
                    proofs.metrics.push(computed(&entry));
                }
                Proof::Failed | Proof::Outside => {
                    proofs.remaining.push(name.clone());
                    if let (Some(slot), Some(inputs), Some(base)) =
                        (entry.slot(), entry.read_set_inputs(), entry.lineage())
                    {
                        proofs.follow_up.push(FollowUp::Stale {
                            slot,
                            inputs: inputs.to_owned(),
                            base: base.to_owned(),
                            since: entry.commit.clone(),
                        });
                    }
                }
                Proof::Unavailable => proofs.remaining.push(name.clone()),
            },
            State::Refused => {
                event(json!({
                    "event": "read-set-skip",
                    "check": name,
                    "state": "refused",
                    "reason": "the read-set is stale and its automatic measurement did not prove; measure the check by hand",
                }));
                proofs.remaining.push(name.clone());
            }
            State::Stale {
                marker,
                candidate: None,
            } => {
                event(json!({
                    "event": "read-set-skip",
                    "check": name,
                    "state": "stale",
                    "since": marker.since,
                    "reason": "the read-set is stale: no proving attempt, one traced whole-tree run measures it again",
                }));
                proofs.measure.push((name.clone(), marker));
            }
            State::Stale {
                marker,
                candidate: Some(candidate),
            } => {
                let Some(slot) = entry.slot() else {
                    proofs.remaining.push(name.clone());
                    continue;
                };
                let mut measured = declared[name].clone();
                measured.cache_inputs = Some(candidate.cache_inputs.clone());
                measured.cache_inputs_measured = Some(candidate.measured.clone());
                match entry.rekeyed(&measured) {
                    Err(reason) => {
                        // The measurement no longer describes this tree (its layout moved on):
                        // it cannot be proven, so it is measured again.
                        event(json!({
                            "event": "read-set-skip",
                            "check": name,
                            "state": "stale",
                            "reason": format!("the measured candidate does not narrow this tree: {reason}"),
                        }));
                        if let Err(error) = slot.drop_candidate(&candidate) {
                            event(json!({
                                "event": "verdict-store-error",
                                "check": name,
                                "reason": error.to_string(),
                            }));
                        }
                        proofs.measure.push((name.clone(), marker));
                    }
                    Ok(proving) => match prove(&proving) {
                        Proof::Proven => {
                            let (files, of) = proving.size().unwrap_or((0, 0));
                            let proof = SetProof {
                                method: crate::narrowing::PROOF.to_owned(),
                                files,
                                of,
                                commit: proving.commit.clone(),
                            };
                            proofs.follow_up.push(FollowUp::Proven {
                                slot,
                                candidate,
                                proof,
                            });
                            proofs.executed.insert(name.clone(), true);
                            proofs.metrics.push(computed(&proving));
                            prepared[index] = proving;
                        }
                        Proof::Failed => {
                            proofs.remaining.push(name.clone());
                            proofs.follow_up.push(FollowUp::Refuse {
                                slot,
                                marker,
                                candidate: Some(candidate),
                            });
                        }
                        Proof::Outside | Proof::Unavailable => proofs.remaining.push(name.clone()),
                    },
                }
            }
        }
    }
    proofs
}

/// Why `check` is neither measured nor proven. Both runs go without a compile cache, and a compiler wrapper that
/// the check declares cannot be taken away: it can be a lint, and its value is in the key. The rest is in Cargo's
/// configuration.
#[cfg(unix)]
fn no_proving_run(
    root: &Path,
    check: &crate::Check,
    environment: &Environment,
) -> Option<&'static str> {
    let set = |name: &str| environment.contains_key(std::ffi::OsStr::new(name));
    let declared = |name: &str| check.cache_env.iter().any(|kept| kept == name);
    if crate::read_set::COMPILE_CACHES
        .iter()
        .any(|name| set(name) && declared(name))
    {
        return Some("the check declares a compiler wrapper");
    }
    crate::cargo_config::obstacle(root, environment)
}

#[cfg(not(unix))]
fn no_proving_run(_: &Path, _: &crate::Check, _: &Environment) -> Option<&'static str> {
    None
}

/// Record what the proofs and the traced runs meant, now that the whole-tree runs passed. `recorded`
/// are the checks whose pass the store kept. What a run measured or proved counts only for those: a
/// run with a skipped test, or one that moved its inputs, says nothing about what the check reads.
fn apply_follow_ups(
    follow_up: &[FollowUp],
    recorded: &BTreeSet<String>,
    producer: &cached_verdict::Producer,
    environment: &Environment,
) {
    for change in follow_up {
        let (check, outcome) = match change {
            FollowUp::Measured { slot, .. } | FollowUp::Proven { slot, .. }
                if !recorded.contains(slot.check()) =>
            {
                event(json!({
                    "event": "read-set-measure",
                    "check": slot.check(),
                    "status": "dropped",
                    "reason": "the run's pass was not kept, so what it read is no measurement",
                }));
                continue;
            }
            FollowUp::Measured {
                slot,
                marker,
                record,
            } => (
                slot.check(),
                if record.cache_inputs.is_empty() {
                    slot.store_whole_tree(record, marker, environment)
                } else {
                    slot.store_candidate(record, marker, environment)
                },
            ),
            FollowUp::Proven {
                slot,
                candidate,
                proof,
            } => (slot.check(), slot.promote(candidate, proof.clone())),
            FollowUp::Stale {
                slot,
                inputs,
                base,
                since,
            } => (
                slot.check(),
                slot.mark_stale(inputs, base, since, producer, environment),
            ),
            FollowUp::Refuse {
                slot,
                marker,
                candidate,
            } => (
                slot.check(),
                slot.refuse(marker, candidate.as_deref(), producer),
            ),
        };
        if let Err(error) = outcome {
            event(json!({
                "event": "verdict-store-error",
                "check": check,
                "reason": error.to_string(),
            }));
        }
    }
}

/// Run one narrowed check in a copy of the tree that holds its read-set and nothing else
/// (`Prepared::proving_copy`). `Proven`: it passed there, so the read-set suffices for this
/// tree; its declared outputs and receipt are now in the checkout, where the store archives them
/// from. `Failed`: it could not be proven, and the caller runs the check on the whole tree. A
/// failure in the copy is not a failure of the check (the measurement may be stale): the reason
/// is reported with `remeasure`, and the whole-tree run decides.
///
/// The run is forced past the moon result cache on purpose: a replayed result executes nothing,
/// so it would prove nothing on this run.
fn prove_narrowed(
    root: &Path,
    entry: &cached_verdict::Prepared,
    executor_checks: &BTreeMap<String, cmnp::executor::Check>,
    project: &str,
    manifest_arg: &str,
    environment: &Environment,
) -> Proof {
    let unproven = |reason: String, outcome: Proof| {
        event(json!({
            "event": "verdict-narrowing",
            "check": entry.check,
            "scope": "tree",
            "remeasure": matches!(outcome, Proof::Failed | Proof::Outside),
            "reason": reason,
        }));
        outcome
    };
    if !cfg!(target_os = "linux") {
        return unproven(
            "no proof was tried: this system has no inotify".to_owned(),
            Proof::Unavailable,
        );
    }
    let copy = match entry.proving_copy() {
        Ok(copy) => copy,
        Err(error) => {
            return unproven(format!("no proving copy: {error}"), Proof::Unavailable);
        }
    };
    event(json!({
        "event": "verdict-proof",
        "check": entry.check,
        "method": crate::narrowing::PROOF,
        "files": copy.files,
        "placeholders": copy.left_out.len(),
    }));
    // What a cached run gets: no variable makes this pass that the key does not name.
    let declared = cmnp::inputs::execution_environment(&executor_checks[&entry.check], environment);
    let mut proving = crate::proof_watch::relocated(&declared, root, copy.path());
    // Nor a compile cache, as in the traced run: one may hash every file of the repository for its own key.
    #[cfg(unix)]
    for name in crate::read_set::COMPILE_CACHES {
        proving.remove(std::ffi::OsStr::new(name));
    }
    // The ephemeral proving copy keeps its own state dir; `copy_back` moves the receipt to the parent's state dir.
    proving.remove(std::ffi::OsStr::new(ccidl::STATE_DIR_ENV));
    let watched = crate::proof_watch::Watched {
        files: &copy.left_out,
        copy: copy.path(),
        checkout: root,
        objects: &copy.objects,
    };
    let tool_revision = executor_semantics(&proving);
    let work = waiting_room(&mut proving);
    let asked = unix_now();
    let (started, before) = (Instant::now(), ccidl::wait::ledger());
    let (outcome, answer) = crate::proof_watch::watch(&watched, |folder| {
        proving.insert(
            crate::proof_watch::VARIABLE.into(),
            folder.as_os_str().to_owned(),
        );
        cmnp::executor::execute(&cmnp::executor::Request {
            repo: copy.path().to_path_buf(),
            project: project.to_owned(),
            manifest_arg: manifest_arg.to_owned(),
            checks: executor_checks.clone(),
            selected: vec![entry.check.clone()],
            plan: false,
            force: true,
            tool: "ccid".into(),
            tool_revision,
            environment: proving.into_iter().collect::<cmnp::Environment>(),
        })
    });
    let copy_state = copy.path().join(".ccid");
    let parent_state = ccidl::state_dir(root, environment);
    enter_waits(&copy_state, &entry.check, asked);
    let late = overrun(work, started, &before);
    let outcome = outcome
        .map_err(|error| error.to_string())
        .and_then(|()| late.map_or(Ok(()), Err));
    let answer = match (&outcome, answer) {
        (_, crate::proof_watch::Answer::EmptyFolder) => {
            return unproven("the build folder is empty".to_owned(), Proof::Unavailable);
        }
        (_, crate::proof_watch::Answer::Refused(reason)) => {
            return unproven(
                format!("no proof was tried, because the check cannot be watched: {reason}"),
                Proof::Unavailable,
            );
        }
        (
            _,
            crate::proof_watch::Answer::Opened {
                first,
                others,
                outside,
            },
        ) => {
            let others = match others {
                0 => String::new(),
                others => format!(" and {others} more"),
            };
            Some((
                format!("the check opened {first}{others}, outside its measured inputs"),
                if outside && outcome.is_ok() {
                    Proof::Outside
                } else {
                    Proof::Failed
                },
            ))
        }
        (Ok(()), crate::proof_watch::Answer::Unknown(reason)) => Some((
            format!("what the check opened cannot be told: {reason}"),
            Proof::Failed,
        )),
        (Ok(()), crate::proof_watch::Answer::Unstarted) => Some((
            "the proving run announced no command".to_owned(),
            Proof::Failed,
        )),
        _ => None,
    };
    if let Some((reason, proof)) = answer {
        return unproven(reason, proof);
    }
    if let Err(error) = outcome {
        return unproven(
            format!(
                "the check failed in a copy holding only its measured inputs and with only its declared variables, so the measurement may be stale or a variable missing in `cache_env`: {error}"
            ),
            Proof::Failed,
        );
    }
    match copy_back(
        copy.path(),
        &copy_state,
        root,
        &parent_state,
        &entry.check,
        entry.outputs(),
    ) {
        Ok(()) => Proof::Proven,
        Err(error) => unproven(
            format!("the proving run's outputs could not be moved into the checkout: {error}"),
            Proof::Unavailable,
        ),
    }
}

/// How the traced whole-tree run of a check with a stale read-set ended.
#[cfg_attr(not(unix), allow(dead_code))]
enum Measure {
    /// The tracer cannot run here; the check runs as usual and the next executing run tries again.
    Unavailable(String),
    /// The check passed, traced; what it read, if that could be measured.
    Passed(Option<Box<SetRecord>>),
    /// The check failed under the tracer. A tracer can be the reason (a leak checker refuses to run
    /// under one, a slow run meets a time limit), so a run without it decides.
    Failed(String),
}

/// The one traced whole-tree run per staleness event: `check` runs once on the whole tree under
/// the measure-inputs tracer (the seccomp-bpf variant, which stops only at the traced system
/// calls) with every compile cache off, and the read-set it touched goes into the verdict store
/// as the check's candidate set. It is the check's run: its pass is recorded under the whole-tree
/// key by the caller. The next miss proves the candidate; nothing is written to the repository.
#[cfg(unix)]
fn measure_whole_tree(
    root: &Path,
    entry: &cached_verdict::Prepared,
    declared: &crate::Check,
    marker: &Marker,
    manifest_arg: &str,
    environment: &Environment,
    producer: Option<&cached_verdict::Producer>,
) -> Measure {
    use crate::read_set::{trace_check, tracer_works, Trace, Traced, CACHES, COMPILE_CACHES};
    let (Some(slot), Some(producer)) = (entry.slot(), producer) else {
        return Measure::Unavailable("the verdict store is not provisioned".into());
    };
    if !crate::narrowing::can_measure() {
        return Measure::Unavailable(
            "this ccid is a local build; a measurement names a released revision".into(),
        );
    }
    if environment.contains_key(std::ffi::OsStr::new("CCID_TARGET_LOCK_HELD")) {
        return Measure::Unavailable("it runs inside a ccid check, which cannot be traced".into());
    }
    let Some(strace) = crate::compile_cache::executable(environment, "strace") else {
        return Measure::Unavailable("strace is not on PATH".into());
    };
    let scratch = match tempfile::Builder::new().prefix("ccid-measure-").tempdir() {
        Ok(scratch) => scratch,
        Err(error) => return Measure::Unavailable(format!("no scratch directory: {error}")),
    };
    if let Err(reason) = tracer_works(&strace, true, scratch.path()) {
        return Measure::Unavailable(reason);
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return Measure::Unavailable(format!("cannot locate ccid: {error}")),
    };
    // The traced run is the check as the executor would run it, minus the caches (a cache hit
    // would hide the compiler's reads), with the variables and the receipt the executor would give it.
    let mut traced = cmnp::inputs::execution_environment(&executor_check(declared), environment);
    for name in CACHES.iter().chain(&COMPILE_CACHES) {
        traced.remove(std::ffi::OsStr::new(name));
    }
    // Not below the executor: the limit is the whole one.
    let limit = value(&traced, "CI_TIMEOUT").unwrap_or_else(|| ccidz::NO_LIMIT.to_string());
    set(&mut traced, WORK_TIMEOUT, limit);
    let state = ccidl::state_dir(root, environment);
    let receipt = state.join("results").join(format!("{}.jsonl", entry.check));
    let prepared_receipt = receipt
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::File::create(&receipt).map(drop));
    if let Err(error) = prepared_receipt {
        return Measure::Unavailable(format!("no receipt directory: {error}"));
    }
    traced.insert("CCID_RECEIPT".into(), receipt.into_os_string());
    let _trace = match slot.begin_trace(marker, producer) {
        Ok(Ok(lock)) => lock,
        Ok(Err(reason)) => return Measure::Unavailable(reason),
        Err(error) => return Measure::Unavailable(error.to_string()),
    };
    event(json!({
        "event": "read-set-measure",
        "check": entry.check,
        "status": "tracing",
        "since": marker.since,
    }));
    let asked = unix_now();
    let outcome = trace_check(&Trace {
        exe: &exe,
        root,
        manifest: Path::new(manifest_arg),
        check: &entry.check,
        environment: &traced,
        strace: &strace,
        seccomp_bpf: true,
        depth: 1,
        outputs: &declared.cache_outputs,
        scratch: scratch.path(),
    });
    enter_waits(&state, &entry.check, asked);
    match outcome {
        Err(error) => Measure::Unavailable(error.to_string()),
        Ok(Traced::Failed(status)) => {
            if let Err(error) = slot.trace_ended(marker) {
                event(json!({
                    "event": "verdict-store-error",
                    "check": entry.check,
                    "reason": error.to_string(),
                }));
            }
            Measure::Failed(format!(
                "the check failed under the read-set tracer, with only its declared variables ({status}); a run without it decides"
            ))
        }
        Ok(Traced::Unmeasured(reason)) => {
            event(json!({
                "event": "read-set-measure",
                "check": entry.check,
                "status": "unmeasured",
                "reason": reason,
            }));
            Measure::Passed(None)
        }
        Ok(Traced::Measured {
            observations,
            globs,
            root_listed,
            whole_tree: _,
        }) => {
            match slot.record(
                globs,
                (entry.layout(root_listed), root_listed),
                &marker.base,
                &entry.commit,
                observations,
                producer,
            ) {
                Ok(record) => Measure::Passed(Some(Box::new(record))),
                Err(error) => {
                    event(json!({
                        "event": "verdict-store-error",
                        "check": entry.check,
                        "reason": error.to_string(),
                    }));
                    Measure::Passed(None)
                }
            }
        }
    }
}

#[cfg(not(unix))]
fn measure_whole_tree(
    _root: &Path,
    _entry: &cached_verdict::Prepared,
    _declared: &crate::Check,
    _marker: &Marker,
    _manifest_arg: &str,
    _environment: &Environment,
    _producer: Option<&cached_verdict::Producer>,
) -> Measure {
    Measure::Unavailable("a read-set is measured on unix hosts only".into())
}

/// Move what a proving run left to the checkout: the declared outputs and the check's receipt.
/// An output the run did not produce stays missing, and the store then refuses the record.
fn copy_back(
    from: &Path,
    from_state: &Path,
    to: &Path,
    to_state: &Path,
    check: &str,
    outputs: &[String],
) -> Result<()> {
    for relative in outputs {
        let source = from.join(relative);
        if std::fs::symlink_metadata(&source).is_err() {
            continue;
        }
        copy_tree(&source, &to.join(relative))?;
    }
    let receipt_name = format!("results/{check}.jsonl");
    let source = from_state.join(&receipt_name);
    if std::fs::symlink_metadata(&source).is_ok() {
        copy_tree(&source, &to_state.join(&receipt_name))?;
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.is_dir() {
        std::fs::create_dir_all(destination)?;
        for child in std::fs::read_dir(source)? {
            let child = child?;
            copy_tree(&child.path(), &destination.join(child.file_name()))?;
        }
    } else if meta.is_file() {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        ccidl::copy::copy_file(source, destination)?;
    } else {
        return Err(failure(
            "A proving run left a link or special file as output",
        ));
    }
    Ok(())
}

/// The version of what a cached verdict MEANS. Cached results are keyed by this number, not by the binary revision: a new
/// ccid build that checks the same things the same way reuses every existing verdict, so a release does not invalidate the
/// whole result cache. Raise it ONLY when the semantics of a check change (what a check runs, or what counts as passing),
/// so older verdicts can no longer answer for the new meaning.
///
/// 4: the names of all files belong to what a pass means, and a pass under the whole-tree key may be one that the
/// executor replayed from a tree in which only the files of an old list were the same.
pub const VERDICT_EPOCH: u32 = 4;

/// What the result cache binds into every verdict key (cmnp's `tool_revision`, the caller's version of the semantics).
pub(crate) fn verdict_epoch_label() -> String {
    format!("verdict-epoch-{VERDICT_EPOCH}")
}

/// What the executor's own result cache binds into its keys (cmnp's `tool_revision`): the epoch, and whether the run is on
/// a runner, and whether on the machine's own tools (`[runtime]` without nix). The executor passes no marker of either
/// on to a cargo check and keys none for it, so without this a runner would replay a result made elsewhere and store
/// it as its own.
fn executor_semantics(environment: &Environment) -> String {
    let mut label = verdict_epoch_label();
    if cached_verdict::on_runner(environment) {
        label.push_str(" runner");
    }
    if let Some(tools) = crate::value(environment, crate::runtime::TOOLS_ENV) {
        label.push_str(" machine-tools ");
        label.push_str(&tools);
    }
    label
}

#[cfg(test)]
mod epoch_tests {
    use super::*;

    #[test]
    fn a_result_made_with_the_machines_tools_has_a_key_of_its_own() {
        let mut environment = Environment::new();
        let ours = executor_semantics(&environment);
        for tools in ["jail-1a2b", "jail-3c4d"] {
            environment.insert(crate::runtime::TOOLS_ENV.into(), tools.into());
            assert_eq!(
                executor_semantics(&environment),
                format!("{ours} machine-tools {tools}")
            );
        }
    }

    /// The executor waits for another run of the same key inside itself and reports it: that is waiting, and the time
    /// for it is in the room the executor gets (the test below).
    #[test]
    fn a_wait_for_an_identical_run_is_waiting() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join(".ccid")).unwrap();
        fs::write(
            folder.path().join(".ccid/cache-metrics.json"),
            r#"{"checks":[{"check":"a","wait_seconds":5.0},{"check":"b","wait_seconds":0.2}]}"#,
        )
        .unwrap();
        let before = ccidl::wait::ledger();
        enter_identical_run_waits(&folder.path().join(".ccid"));
        assert_eq!(
            ccidl::wait::since(&before),
            ccidl::wait::Ledger::from([("identical-run".to_owned(), Duration::from_secs(5))])
        );
    }

    #[test]
    fn a_wait_before_a_refused_replay_stays_waiting() {
        let first = json!({"checks": [{"check": "test", "computed": 0, "wait_seconds": 242.0}]});
        let second = json!({"checks": [{"check": "test", "computed": 1, "wait_seconds": 1.5}]});
        assert_eq!(
            with_earlier_waits(&first, &second),
            vec![json!({"check": "test", "computed": 1, "wait_seconds": 243.5})]
        );
    }

    /// A replayed result brings the receipt of the run that computed it. Where that run began after this one asked
    /// (two jobs of one commit), its waits are not this run's: counted, they hide this run's own work from `overrun`.
    #[test]
    fn a_replayed_receipt_adds_no_waiting() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join(".ccid/results")).unwrap();
        fs::write(
            folder.path().join(".ccid/cache-metrics.json"),
            r#"{"checks":[{"check":"a","computed":0,"wait_seconds":5.0}]}"#,
        )
        .unwrap();
        fs::write(
            folder.path().join(".ccid/results/a.jsonl"),
            r#"{"event":"check-time","check":"a","at":100,"total_seconds":61.0,"waiting_seconds":60.0,"waiting":{"admission":60.0}}"#,
        )
        .unwrap();
        let before = ccidl::wait::ledger();
        enter_run_waits(&folder.path().join(".ccid"), &["a".to_owned()], 99);
        assert_eq!(
            ccidl::wait::since(&before),
            ccidl::wait::Ledger::from([("identical-run".to_owned(), Duration::from_secs(5))])
        );
    }

    #[test]
    fn state_dir_routes_receipts_and_metrics_outside_checkout() {
        let repo = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let env = Environment::from([(ccidl::STATE_DIR_ENV.into(), external.path().into())]);
        let state = ccidl::state_dir(repo.path(), &env);
        assert!(state.starts_with(external.path()) && state != external.path());
        assert_eq!(
            ccidl::state_dir(repo.path(), &Environment::new()),
            repo.path().join(".ccid")
        );

        write_hit_receipt(&state, "verify", &"0".repeat(64)).unwrap();
        write_metrics(&state, &[], &BTreeSet::from(["byp".to_owned()]), false).unwrap();
        assert!(!repo.path().join(".ccid").exists());
        assert_eq!(crate::skips::answered_in(&state, "verify"), Some(vec![]));
        assert_eq!(
            cached_verdict::bypassed_in(&state),
            BTreeSet::from(["byp".to_owned()])
        );
        let moved = state.join("results/moved.jsonl");
        fs::write(&moved, "{\"event\":\"float-locks-moved\"}\n").unwrap();
        assert!(crate::float::receipt_reports_moved_locks_in(
            &state, "moved"
        ));
        assert!(!crate::float::receipt_reports_moved_locks(
            repo.path(),
            "moved"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn two_checkouts_with_same_state_dir_never_share_receipts_or_metrics() {
        let repo_a = tempfile::tempdir().unwrap();
        let repo_b = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let env = Environment::from([(ccidl::STATE_DIR_ENV.into(), shared.path().into())]);
        let state_a = ccidl::state_dir(repo_a.path(), &env);
        let state_b = ccidl::state_dir(repo_b.path(), &env);
        assert_ne!(state_a, state_b);
        assert!(state_a.starts_with(shared.path()));
        assert!(state_b.starts_with(shared.path()));

        write_skips_receipt(&state_a, "verify", &"a".repeat(64), &["test_one".into()]).unwrap();
        write_metrics(&state_a, &[], &BTreeSet::from(["byp_a".to_owned()]), false).unwrap();

        write_hit_receipt(&state_b, "verify", &"b".repeat(64)).unwrap();
        write_metrics(&state_b, &[], &BTreeSet::from(["byp_b".to_owned()]), false).unwrap();

        assert_eq!(
            crate::skips::refusal_in(&state_a, "verify").map(|(_, s)| s),
            Some(vec!["test_one".to_owned()])
        );
        assert_eq!(crate::skips::answered_in(&state_b, "verify"), Some(vec![]));
        assert_eq!(
            cached_verdict::bypassed_in(&state_a),
            BTreeSet::from(["byp_a".to_owned()])
        );
        assert_eq!(
            cached_verdict::bypassed_in(&state_b),
            BTreeSet::from(["byp_b".to_owned()])
        );

        let mut env_job_1 = env.clone();
        env_job_1.insert("CI_JOB_ID".into(), "job-1".into());
        let mut env_job_2 = env.clone();
        env_job_2.insert("CI_JOB_ID".into(), "job-2".into());
        assert_ne!(
            ccidl::state_dir(repo_a.path(), &env_job_1),
            ccidl::state_dir(repo_a.path(), &env_job_2)
        );
        let alias_dir = tempfile::tempdir().unwrap();
        let alias = alias_dir.path().join("repo-a");
        std::os::unix::fs::symlink(repo_a.path(), &alias).unwrap();
        assert_eq!(
            ccidl::state_dir(&alias, &env_job_1),
            ccidl::state_dir(&repo_a.path().canonicalize().unwrap(), &env_job_1)
        );
    }

    #[test]
    fn stale_receipt_and_old_metrics_do_not_reach_new_run() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir_all(state.join("results")).unwrap();
        fs::write(
            state.join("results/verify.jsonl"),
            "{\"event\":\"verdict-hit\",\"check\":\"verify\",\"result\":\"success\"}\n",
        )
        .unwrap();
        fs::write(
            state.join("results/other.jsonl"),
            "{\"event\":\"verdict-hit\",\"check\":\"other\",\"result\":\"success\"}\n",
        )
        .unwrap();
        fs::write(
            state.join("cache-metrics.json"),
            r#"{"checks":[{"check":"stale-check","computed":1}],"bypassed":[{"check":"old-bypass"}]}"#,
        )
        .unwrap();

        write_metrics(
            &state,
            &[json!({"check": "verify", "computed": 0})],
            &BTreeSet::new(),
            false,
        )
        .unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(state.join("cache-metrics.json")).unwrap()).unwrap();
        let checks = written["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0]["check"], "verify");
        assert!(written["bypassed"].as_array().unwrap().is_empty());

        clear_stale_state(&state, &["verify".to_owned()]).unwrap();
        assert!(!state.join("results/verify.jsonl").exists());
        assert!(!state.join("cache-metrics.json").exists());
        assert!(state.join("results/other.jsonl").exists());
    }

    #[test]
    fn older_cmnp_with_state_dir_fails_with_clear_message_not_enoent() {
        let repo = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join(".ccid")).unwrap();
        fs::write(repo.path().join(".ccid/cache-metrics.json"), "{}").unwrap();
        let request = cmnp::executor::Request {
            repo: repo.path().to_path_buf(),
            project: "p".into(),
            manifest_arg: "ccid.toml".into(),
            checks: BTreeMap::new(),
            selected: vec!["verify".into()],
            plan: false,
            force: false,
            tool: "ccid".into(),
            tool_revision: "r".into(),
            environment: cmnp::Environment::from([(
                ccidl::STATE_DIR_ENV.into(),
                external.path().into(),
            )]),
        };
        let error = run_doubtful_replays(&request).unwrap_err().to_string();
        assert!(error.contains("CCID_STATE_DIR"), "{error}");
        assert!(error.contains("cmnp"), "{error}");
        assert!(!error.contains("No such file or directory"), "{error}");
    }

    /// The executor gets twice the time limit, the task's ccid the limit itself again.
    #[test]
    fn the_executor_has_room_for_waiting_and_the_work_keeps_its_limit() {
        let limit = |environment: &Environment| value(environment, "CI_TIMEOUT");
        let mut environment = Environment::from([("CI_TIMEOUT".into(), "600".into())]);
        assert_eq!(waiting_room(&mut environment), 600);
        assert_eq!(limit(&environment).as_deref(), Some("1200"));
        // What the executor hands on, less what it has used of it.
        set(&mut environment, "CI_TIMEOUT", "1190");
        let mut handed = environment.clone();
        bound_work(&mut handed, false);
        assert_eq!(limit(&handed).as_deref(), Some("600"));
        assert_eq!(value(&handed, WORK_TIMEOUT), None);
        // moon's task gets no such variable: half of what it is handed.
        environment.remove(std::ffi::OsStr::new(WORK_TIMEOUT));
        bound_work(&mut environment, true);
        assert_eq!(limit(&environment).as_deref(), Some("595"));
        // Nothing below the executor: the limit stands as it is.
        bound_work(&mut environment, false);
        assert_eq!(limit(&environment).as_deref(), Some("595"));
    }

    #[test]
    fn waiting_is_left_out_of_the_work_the_limit_judges() {
        let before = ccidl::wait::ledger();
        // Started 100 s ago, 90 of them waited: 10 s of work.
        let started = Instant::now()
            .checked_sub(Duration::from_secs(100))
            .unwrap();
        ccidl::wait::add("admission", Duration::from_secs(90));
        assert_eq!(overrun(60, started, &before), None);
        let red = overrun(5, started, &before).unwrap();
        assert!(red.contains("Check deadline exceeded"), "{red}");
        assert!(overrun(60, started, &ccidl::wait::ledger()).is_some());
    }

    #[test]
    fn a_run_as_long_as_a_task_may_be_names_the_limit() {
        assert_eq!(executor_ran_out(6, Duration::from_secs(11)), None);
        let said = executor_ran_out(6, Duration::from_secs(12)).unwrap();
        assert!(said.contains("within CI_TIMEOUT (6 s"), "{said}");
    }

    #[test]
    fn the_verdict_key_binds_the_epoch_and_never_the_build_revision() {
        let label = verdict_epoch_label();
        assert!(label.ends_with(&VERDICT_EPOCH.to_string()), "{label}");
        assert!(!label.contains(SOURCE_REVISION), "{label}");
    }
}

#[cfg(test)]
mod overdue_tests {
    use super::*;

    #[test]
    fn a_selection_is_told_of_at_three_times_its_usual_work_and_ten_minutes_over() {
        assert_eq!(overdue_after(10), Duration::from_secs(610));
        assert_eq!(overdue_after(300), Duration::from_secs(900));
        assert_eq!(overdue_after(1000), Duration::from_secs(3000));
    }
}
