//! `cigate`: the publication gate — nothing unchecked is ever published.
//!
//! A Rust parity of `ci-gate.sh` in the same directory: the verdict is read
//! from the forge's commit statuses (one posted per workflow, or per job by
//! Forgejo Actions) and from Actions runs, never from a CI engine's own API.
//! A publisher realizes in parallel with the `ci` workflow of the same commit
//! and waits here until CI has passed that commit.
//!
//! All HTTP goes through [`cidf::http::Http`], so the engine runs over the
//! real blocking client in the binary and over an in-process fake in tests,
//! completely offline. The environment contract, the stdout/stderr lines and
//! the exit codes match the shell library function for function:
//! `fleet_ci_gate` → [`gate`], `fleet_ci_gate_all` → [`gate_all`],
//! `fleet_ci_gate_extra` → [`gate_extra`],
//! `fleet_ci_gate_render_state` → [`render_state_value`],
//! `fleet_render_commit_skips_ci` → [`render_skips_ci`],
//! `fleet_ci_host_gate_setup` → [`host_gate_setup`] and
//! `fleet_ci_newer_green` → [`newer_green`].

use cidf::http::{Http, Method, Request};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Where a gate function writes its lines: stdout lines verbatim, stderr
/// lines verbatim. The binary uses [`StdSink`]; tests collect the lines.
pub trait Sink {
    fn out(&mut self, line: &str);
    fn err(&mut self, line: &str);
}

/// The sink of the binary: one line to stdout / stderr each.
#[derive(Debug, Default)]
pub struct StdSink;

impl Sink for StdSink {
    fn out(&mut self, line: &str) {
        println!("{line}");
    }
    fn err(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

/// The forge-facing engine: an API base, an optional bearer token (never
/// printed) and a transport. `api` is `FLEET_CI_GATE_API` unless the caller
/// overrode it with `--api`.
pub struct Engine<H: Http> {
    http: H,
    api: String,
    token: Option<String>,
}

impl<H: Http> Engine<H> {
    pub fn new(http: H, api: String, token: Option<String>) -> Self {
        Engine { http, api, token }
    }

    /// The API base in use (empty when none was configured: the gate then
    /// fails closed).
    pub fn api(&self) -> &str {
        &self.api
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let base = self.api.trim_end_matches('/');
        let url = format!("{base}/{path}");
        let mut request = Request::new(Method::Get, url);
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("token {token}"));
        }
        let response = self.http.send(&request).map_err(|e| e.to_string())?;
        if !(200..300).contains(&response.status) {
            return Err(format!("HTTP {}", response.status));
        }
        serde_json::from_slice(&response.body).map_err(|e| format!("invalid JSON: {e}"))
    }

    /// `fleet_ci_gate_state`: the newest state of `context` for `sha` —
    /// `success`, `pending`, `none`, `failure`, `error`, … — honouring the
    /// bounded pagination (50 per page, at most 20 pages), the optional
    /// `target_url` substring pin and the dispatched batch-run fallback
    /// (which never overrides `failure` or `error`).
    pub fn state(&self, sha: &str, context: &str, url: &str) -> Result<String, String> {
        let mut entries: Vec<StatusEntry> = Vec::new();
        for page in 1..=20u32 {
            let batch: Vec<StatusEntry> =
                self.get(&format!("statuses/{sha}?limit=50&page={page}"))?;
            let count = batch.len();
            entries.extend(batch);
            if count < 50 {
                break;
            }
        }
        let mut newest: Option<&StatusEntry> = None;
        for entry in &entries {
            if entry.context != context {
                continue;
            }
            if !url.is_empty() && !entry.target_url.as_deref().unwrap_or("").contains(url) {
                continue;
            }
            let better = match newest {
                None => true,
                Some(cur) => entry_key(entry) >= entry_key(cur),
            };
            if better {
                newest = Some(entry);
            }
        }
        let mut result = match newest {
            None => "none".to_string(),
            Some(entry) => raw_status(&entry.status),
        };
        if result != "success" && result != "failure" && result != "error" {
            let workflow = context.split(" / ").next().unwrap_or(context);
            if self.run_green(sha, &format!("{workflow}.yml")) {
                result = "success".to_string();
            }
        }
        Ok(result)
    }

    /// `fleet_ci_gate_run_green`: success when an Actions run of the
    /// workflow file on exactly `sha` is success.
    pub fn run_green(&self, sha: &str, workflow_file: &str) -> bool {
        if workflow_file.is_empty()
            || !workflow_file
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return false;
        }
        let runs: Runs = match self.get(&format!("actions/runs?head_sha={sha}&limit=50")) {
            Ok(r) => r,
            Err(_) => return false,
        };
        runs.workflow_runs.iter().any(|r| {
            r.workflow_id.as_deref() == Some(workflow_file)
                && r.status.as_deref() == Some("success")
        })
    }

    /// `fleet_ci_gate_skip_parent`: the first parent of `sha` when CI skips
    /// it by its message (`[CI SKIP]` / `[skip ci]`, case-insensitive).
    pub fn skip_parent(&self, sha: &str) -> Option<String> {
        let commit: GitCommit = self.get(&format!("git/commits/{sha}")).ok()?;
        let message = commit.commit?.message?;
        let lower = message.to_lowercase();
        if !lower.contains("[ci skip]") && !lower.contains("[skip ci]") {
            return None;
        }
        let parent = commit.parents?.first()?.sha.clone()?;
        if parent.len() == 40
            && parent
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        {
            Some(parent)
        } else {
            None
        }
    }
}

fn entry_key(entry: &StatusEntry) -> i64 {
    entry.id.unwrap_or(i64::MIN)
}

/// The raw text `jq -r .status` prints for a status value.
fn raw_status(status: &Option<Value>) -> String {
    match status {
        None | Some(Value::Null) => "null".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct StatusEntry {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    context: String,
    #[serde(default)]
    status: Option<Value>,
    #[serde(default)]
    target_url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Runs {
    #[serde(default)]
    workflow_runs: Vec<RunEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct RunEntry {
    #[serde(default)]
    workflow_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct GitCommit {
    #[serde(default)]
    commit: Option<CommitMessage>,
    #[serde(default)]
    parents: Option<Vec<GitParent>>,
}

#[derive(Debug, Default, Deserialize)]
struct CommitMessage {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct GitParent {
    #[serde(default)]
    sha: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CommitSha {
    #[serde(default)]
    sha: Option<String>,
}

/// The `FLEET_*` / `CI_PIPELINE_*` environment the gate reads. `None` is an
/// unset variable; `Some("")` is a set-but-empty one (the distinction
/// matters for `FLEET_CI_GATE_URL`, exactly as in the shell).
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub fleet_event: Option<String>,
    pub pipeline_event: Option<String>,
    pub gate_context: Option<String>,
    pub gate_url: Option<String>,
    pub pipeline_number: Option<String>,
    pub context_map: Option<String>,
    pub workflows: Option<String>,
    pub also: Option<String>,
    pub none_grace: Option<String>,
    pub timeout: Option<String>,
    pub interval: Option<String>,
    pub render_workflow: Option<String>,
    pub render_wait: Option<String>,
    pub host_gate: Option<String>,
    pub nixdeploy_hosts: Option<String>,
    pub checks_cached: Option<String>,
}

impl Env {
    pub fn from_env() -> Env {
        let get = |name: &str| std::env::var(name).ok();
        Env {
            fleet_event: get("FLEET_CI_GATE_EVENT"),
            pipeline_event: get("CI_PIPELINE_EVENT"),
            gate_context: get("FLEET_CI_GATE_CONTEXT"),
            gate_url: get("FLEET_CI_GATE_URL"),
            pipeline_number: get("CI_PIPELINE_NUMBER"),
            context_map: get("FLEET_CI_GATE_CONTEXT_MAP"),
            workflows: get("FLEET_CI_GATE_WORKFLOWS"),
            also: get("FLEET_CI_GATE_ALSO"),
            none_grace: get("FLEET_CI_GATE_NONE_GRACE"),
            timeout: get("FLEET_CI_GATE_TIMEOUT"),
            interval: get("FLEET_CI_GATE_INTERVAL"),
            render_workflow: get("FLEET_CI_GATE_RENDER_WORKFLOW"),
            render_wait: get("FLEET_RENDER_FRESH_WAIT"),
            host_gate: get("FLEET_CI_HOST_GATE"),
            nixdeploy_hosts: get("NIXDEPLOY_HOSTS"),
            checks_cached: get("CHECKS_CACHED"),
        }
    }

    fn nonempty(value: &Option<String>) -> Option<&str> {
        value.as_deref().filter(|s| !s.is_empty())
    }

    /// The gate event: `FLEET_CI_GATE_EVENT`, else `CI_PIPELINE_EVENT`.
    pub fn event(&self) -> String {
        Self::nonempty(&self.fleet_event)
            .or_else(|| Self::nonempty(&self.pipeline_event))
            .unwrap_or("")
            .to_string()
    }

    pub fn timeout_s(&self) -> u64 {
        Self::nonempty(&self.timeout)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(2700)
    }

    pub fn interval_s(&self) -> f64 {
        let parsed = Self::nonempty(&self.interval)
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(15.0);
        if parsed.is_finite() && parsed > 0.0 {
            parsed
        } else if parsed == 0.0 {
            0.0
        } else {
            15.0
        }
    }

    pub fn none_grace_s(&self) -> Option<u64> {
        Self::nonempty(&self.none_grace).and_then(|s| s.parse::<u64>().ok())
    }

    pub fn render_workflow_name(&self) -> String {
        Self::nonempty(&self.render_workflow)
            .unwrap_or("render-fresh")
            .to_string()
    }

    pub fn render_wait_s(&self) -> u64 {
        Self::nonempty(&self.render_wait)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(300)
    }

    /// The required workflows, or `default` when unset/empty.
    pub fn workflows_list(&self, default: &[&str]) -> Vec<String> {
        match Self::nonempty(&self.workflows) {
            Some(raw) => {
                let list: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
                if list.is_empty() {
                    default.iter().map(|s| s.to_string()).collect()
                } else {
                    list
                }
            }
            None => default.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// `fleet_ci_gate_workflow_context` for the environment's own event
    /// (cron reads the push run) and context map.
    pub fn workflow_context(&self, workflow: &str) -> String {
        workflow_context_for(workflow, &self.event(), Self::nonempty(&self.context_map))
    }

    /// The `(context, url pin)` of `fleet_ci_gate` for a validated event.
    pub fn gate_context_url(&self, event: &str) -> (String, String) {
        if event == "cron" {
            let context = Self::nonempty(&self.gate_context)
                .unwrap_or("ci/crow/push/ci")
                .to_string();
            let url = self.gate_url.clone().unwrap_or_default();
            (context, url)
        } else {
            let context = Self::nonempty(&self.gate_context)
                .unwrap_or(&format!("ci/crow/{event}/ci"))
                .to_string();
            let url = if let Some(set) = &self.gate_url {
                set.clone()
            } else if let Some(number) = Self::nonempty(&self.pipeline_number) {
                format!("/pipeline/{number}/")
            } else {
                String::new()
            };
            (context, url)
        }
    }

    /// The `(context, url pin)` of `fleet_ci_gate_render_state`.
    pub fn render_context_url(&self) -> (String, String) {
        let context = self.workflow_context(&self.render_workflow_name());
        let url = if let Some(set) = &self.gate_url {
            set.clone()
        } else if self.event() != "cron" {
            if let Some(number) = Self::nonempty(&self.pipeline_number) {
                format!("/pipeline/{number}/")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        (context, url)
    }

    fn with_context(&self, context: String, none_grace: Option<u64>) -> Env {
        let mut env = self.clone();
        env.gate_context = Some(context);
        if let Some(grace) = none_grace {
            env.none_grace = Some(grace.to_string());
        }
        env
    }
}

/// `fleet_ci_gate_workflow_context` with an explicit event and map: cron
/// reads the push run; a `FLEET_CI_GATE_CONTEXT_MAP` entry
/// (`<workflow>=<status context>;…`, first match wins) names the context,
/// a workflow without one keeps the default pipeline name.
pub fn workflow_context_for(workflow: &str, event: &str, map: Option<&str>) -> String {
    let event = if event == "cron" { "push" } else { event };
    if let Some(map) = map.filter(|m| !m.is_empty()) {
        let prefix = format!("{workflow}=");
        for entry in map.split(';') {
            if let Some(mapped) = entry.strip_prefix(&prefix) {
                if !mapped.is_empty() {
                    return mapped.to_string();
                }
                break;
            }
        }
    }
    format!("ci/crow/{event}/{workflow}")
}

fn sleep_interval(env: &Env) {
    let seconds = env.interval_s();
    if seconds > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
}

fn api_missing() -> &'static str {
    "ci gate: FLEET_CI_GATE_API is required"
}

/// `fleet_ci_gate <sha>`: waits for the gate context of `sha` (on cron: for
/// the push run, walking up to 20 `[CI SKIP]` parents). Exit 0 passed (or
/// skipped/absent), 1 failed or timed out, 2 refused.
pub fn gate<H: Http>(engine: &Engine<H>, env: &Env, sha: &str, sink: &mut dyn Sink) -> i32 {
    let event = env.event();
    match event.as_str() {
        "push" | "manual" | "cron" => {}
        _ => {
            let shown = if event.is_empty() { "none" } else { &event };
            sink.out(&format!("CI_GATE_SKIPPED event={shown}"));
            return 0;
        }
    }
    if sha.is_empty()
        || !sha
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    {
        sink.err(&format!("ci gate: not a commit id: '{sha}'"));
        return 2;
    }
    if sha.len() != 40 {
        sink.err(&format!("ci gate: not a full commit id: {sha}"));
        return 2;
    }
    if engine.api().is_empty() {
        sink.err(api_missing());
        return 2;
    }
    let (context, url) = env.gate_context_url(&event);
    let timeout = env.timeout_s();
    let grace = env.none_grace_s();
    let started = Instant::now();
    let mut last: Option<String> = None;
    let mut checked = sha.to_string();
    let mut hops = 0u32;
    loop {
        let state = engine
            .state(&checked, &context, &url)
            .unwrap_or_else(|_| "unreadable".to_string());
        if state == "none"
            && event == "cron"
            && hops < 20
            && let Some(parent) = engine.skip_parent(&checked)
        {
            sink.out(&format!(
                "ci gate: CI skips {checked}; checking its parent {parent}"
            ));
            checked = parent;
            hops += 1;
            continue;
        }
        let waited = started.elapsed().as_secs();
        match state.as_str() {
            "success" => {
                sink.out(&format!(
                    "CI_GATE_PASSED context={context} sha={sha} checked={checked} waited={waited}s"
                ));
                return 0;
            }
            "pending" | "none" | "unreadable" => {
                if state == "none"
                    && let Some(grace) = grace
                    && waited >= grace
                {
                    sink.out(&format!(
                        "CI_GATE_ABSENT context={context} sha={sha} checked={checked}: the workflow has no status for this commit; not required"
                    ));
                    return 0;
                }
            }
            other => {
                sink.err(&format!(
                    "CI_GATE_FAILED context={context} sha={sha} checked={checked} state={other}: nothing is published"
                ));
                return 1;
            }
        }
        if last.as_deref() != Some(state.as_str()) {
            let url_part = if url.is_empty() {
                String::new()
            } else {
                format!(" ({url})")
            };
            sink.out(&format!(
                "ci gate: {context}{url_part} of {checked} is {state}; waiting"
            ));
            last = Some(state.clone());
        }
        if waited >= timeout {
            sink.err(&format!(
                "CI_GATE_TIMEOUT context={context} sha={sha} checked={checked} state={state} after {waited}s: nothing is published"
            ));
            return 1;
        }
        sleep_interval(env);
    }
}

/// `fleet_ci_gate_all <sha>`: every workflow of `FLEET_CI_GATE_WORKFLOWS`
/// (default `ci`) must pass. The first is waited for in full; the render
/// workflow only until the first has passed, and an absent status counts
/// after `FLEET_CI_GATE_NONE_GRACE` (default 180 there).
pub fn gate_all<H: Http>(engine: &Engine<H>, env: &Env, sha: &str, sink: &mut dyn Sink) -> i32 {
    let workflows = env.workflows_list(&["ci"]);
    let render_workflow = env.render_workflow_name();
    let mut first = true;
    for workflow in &workflows {
        let context = env.workflow_context(workflow);
        let grace = if !first && *workflow == render_workflow {
            Some(env.none_grace_s().unwrap_or(180))
        } else {
            None
        };
        let sub = env.with_context(context, grace);
        let rc = gate(engine, &sub, sha, sink);
        if rc != 0 {
            return rc;
        }
        first = false;
    }
    0
}

/// `fleet_ci_gate_extra <sha>`: waits, in full, for each further context of
/// `FLEET_CI_GATE_ALSO` (`;`-separated). Unset/empty: nothing more required.
pub fn gate_extra<H: Http>(engine: &Engine<H>, env: &Env, sha: &str, sink: &mut dyn Sink) -> i32 {
    let raw = Env::nonempty(&env.also).unwrap_or("");
    for context in raw.split(';').filter(|c| !c.is_empty()) {
        let sub = env.with_context(context.to_string(), None);
        let rc = gate(engine, &sub, sha, sink);
        if rc != 0 {
            return rc;
        }
    }
    0
}

/// `fleet_ci_gate_render_state <sha>`: the render workflow's verdict,
/// waiting up to `FLEET_RENDER_FRESH_WAIT` (default 300) while pending or
/// absent. Returns `success`, `failure`, `absent` or the final state;
/// `Err(2)` when no API base is configured (the refusal is printed).
pub fn render_state_value<H: Http>(
    engine: &Engine<H>,
    env: &Env,
    sha: &str,
    sink: &mut dyn Sink,
) -> Result<String, i32> {
    if engine.api().is_empty() {
        sink.err(api_missing());
        return Err(2);
    }
    let (context, url) = env.render_context_url();
    let wait = env.render_wait_s();
    let started = Instant::now();
    loop {
        let state = engine
            .state(sha, &context, &url)
            .unwrap_or_else(|_| "unreadable".to_string());
        match state.as_str() {
            "success" => return Ok("success".to_string()),
            "pending" | "none" | "unreadable" => {}
            _ => return Ok("failure".to_string()),
        }
        if started.elapsed().as_secs() >= wait {
            if state == "none" {
                return Ok("absent".to_string());
            }
            return Ok(state);
        }
        sleep_interval(env);
    }
}

/// `fleet_render_commit_skips_ci <sha>`: succeeds when the render verdict
/// of `sha` is success or absent (its render commit may carry `[CI SKIP]`).
pub fn render_skips_ci<H: Http>(
    engine: &Engine<H>,
    env: &Env,
    sha: &str,
    sink: &mut dyn Sink,
) -> i32 {
    match render_state_value(engine, env, sha, sink) {
        Ok(value) if value == "success" || value == "absent" => 0,
        _ => 1,
    }
}

/// The outcome of [`host_gate_setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOutcome {
    /// Nothing changes (gate off, hosts already restricted, every host
    /// evaluates, or the question could not be answered).
    Unchanged,
    /// Only these local hosts may publish (space-joined).
    Narrowed(String),
    /// No host may publish: the bad hosts, the outside hosts, and the
    /// (unpublishable) ok hosts, each in the summary's order.
    Blocked {
        bad: Vec<String>,
        outside: Vec<String>,
    },
}

fn run_output(program: &str, args: &[String]) -> Option<std::process::Output> {
    Command::new(program).args(args).output().ok()
}

fn summary_checks(path: &Path) -> Option<Vec<(String, bool)>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let checks = value.get("checks")?.as_array()?;
    let mut out = Vec::new();
    for check in checks {
        let name = check.get("name")?.as_str()?;
        let pass = check.get("pass").is_some_and(|p| p.as_bool() == Some(true));
        let stripped = name.strip_prefix("host-eval-").unwrap_or(name);
        out.push((stripped.to_string(), pass));
    }
    Some(out)
}

/// `fleet_ci_host_gate_setup <flake ref>`: the per-host release. A host
/// that does not evaluate is left out; the `outside` hosts need the full
/// aggregate, so they are left out too; the local hosts that evaluate may
/// publish. The narrowing is reported through the sink and returned as
/// [`HostOutcome::Narrowed`]; [`HostOutcome::Blocked`] is exit 1.
pub fn host_gate_setup(env: &Env, flake_ref: &str, sink: &mut dyn Sink) -> HostOutcome {
    let gate = Env::nonempty(&env.host_gate).unwrap_or("1");
    if gate != "1" {
        return HostOutcome::Unchanged;
    }
    if Env::nonempty(&env.nixdeploy_hosts).is_some() {
        return HostOutcome::Unchanged;
    }
    let eval_ref = format!("{flake_ref}#lib.hostChecks");
    let nix = run_output("nix", &["eval".to_string(), "--json".to_string(), eval_ref]);
    let nix = match nix {
        Some(output) if output.status.success() => output,
        _ => return HostOutcome::Unchanged,
    };
    let info: Value = match serde_json::from_slice(&nix.stdout) {
        Ok(v) => v,
        Err(_) => return HostOutcome::Unchanged,
    };

    let summary_path = std::env::temp_dir().join(format!(
        "cigate-hostgate-{}-{:?}.json",
        std::process::id(),
        Instant::now()
    ));
    let _ = std::fs::remove_file(&summary_path);
    let runner = Env::nonempty(&env.checks_cached).unwrap_or("bash tools/checks-cached.sh");
    let mut parts = runner.split_whitespace();
    if let Some(program) = parts.next() {
        let mut args: Vec<String> = parts.map(str::to_string).collect();
        args.push("--set".to_string());
        args.push("host-evals".to_string());
        args.push("--summary".to_string());
        args.push(summary_path.to_string_lossy().into_owned());
        let _ = run_output(program, &args);
    }
    let checks = summary_checks(&summary_path);
    let _ = std::fs::remove_file(&summary_path);
    let checks = match checks {
        Some(c) => c,
        None => return HostOutcome::Unchanged,
    };
    let bad: Vec<String> = checks
        .iter()
        .filter(|(_, pass)| !pass)
        .map(|(name, _)| name.clone())
        .collect();
    if bad.is_empty() {
        return HostOutcome::Unchanged;
    }
    let ok: Vec<String> = checks
        .iter()
        .filter(|(_, pass)| *pass)
        .map(|(name, _)| name.clone())
        .collect();
    let outside: Vec<String> = info
        .get("outside")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let publishable: Vec<String> = ok
        .iter()
        .filter(|host| !outside.iter().any(|o| o == *host))
        .cloned()
        .collect();
    if publishable.is_empty() {
        sink.err(&format!(
            "per-host release: [{}] do not evaluate and the outside hosts need every host to evaluate: nothing may publish",
            bad.join(" ")
        ));
        return HostOutcome::Blocked { bad, outside };
    }
    sink.out(&format!(
        "per-host release: [{}] do not evaluate; the outside hosts ({}) wait for the full aggregate; publishing only [{}]",
        bad.join(" "),
        outside.join(" "),
        publishable.join(" ")
    ));
    HostOutcome::Narrowed(publishable.join(" "))
}

/// `fleet_ci_newer_green <sha>`: prints (through the sink) the newest
/// GREEN commit of main — every workflow of `FLEET_CI_GATE_WORKFLOWS`,
/// default `ci render-fresh`, succeeded, by status or by a dispatched
/// run — when it is newer than `sha`; 1 when `sha` is itself the newest
/// green one or the question cannot be answered, 2 without an API base.
pub fn newer_green<H: Http>(engine: &Engine<H>, env: &Env, sha: &str, sink: &mut dyn Sink) -> i32 {
    if engine.api().is_empty() {
        sink.err(api_missing());
        return 2;
    }
    let workflows = env.workflows_list(&["ci", "render-fresh"]);
    let map = match Env::nonempty(&env.context_map) {
        Some(m) => Some(m.to_string()),
        None => Some(
            "ci=ci / ci-verdict (push);render-fresh=render-fresh / render-fresh (push)".to_string(),
        ),
    };
    let list: Vec<CommitSha> =
        match engine.get("commits?sha=main&limit=60&stat=false&verification=false&files=false") {
            Ok(l) => l,
            Err(_) => return 1,
        };
    for entry in &list {
        let Some(candidate) = entry.sha.as_deref() else {
            continue;
        };
        if candidate == sha {
            return 1;
        }
        let statuses: Vec<StatusEntry> = match engine.get(&format!("statuses/{candidate}?limit=50"))
        {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut all = true;
        for workflow in &workflows {
            let context = workflow_context_for(workflow, "push", map.as_deref());
            let state = newest_status(&statuses, &context);
            if state == "success" || engine.run_green(candidate, &format!("{workflow}.yml")) {
                continue;
            }
            all = false;
            break;
        }
        if all {
            sink.out(candidate);
            return 0;
        }
    }
    1
}

fn newest_status(statuses: &[StatusEntry], context: &str) -> String {
    let mut newest: Option<&StatusEntry> = None;
    for entry in statuses {
        if entry.context != context {
            continue;
        }
        let better = match newest {
            None => true,
            Some(cur) => entry_key(entry) >= entry_key(cur),
        };
        if better {
            newest = Some(entry);
        }
    }
    match newest {
        None => "none".to_string(),
        Some(entry) => match &entry.status {
            None | Some(Value::Null) => "none".to_string(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        },
    }
}

/// Read the forge token exactly like the shell: from `FORGEJO_TOKEN_FILE`,
/// else `${CI_CREDENTIALS_DIR:-$PWD/.ci-credentials}/forgejo-token`, with
/// trailing newlines stripped. A missing/unreadable file means no token.
pub fn read_token(explicit: Option<&Path>, cwd: &Path) -> Option<String> {
    let path: PathBuf = if let Some(p) = explicit {
        p.to_path_buf()
    } else if let Ok(file) = std::env::var("FORGEJO_TOKEN_FILE") {
        PathBuf::from(file)
    } else {
        let dir = std::env::var("CI_CREDENTIALS_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.join(".ci-credentials"));
        dir.join("forgejo-token")
    };
    let text = std::fs::read_to_string(&path).ok()?;
    Some(text.trim_end_matches('\n').to_string())
}

/// A lookup by sha used by tests and the proof harness to key canned
/// answers; keeps the engine honest about bounded queries.
pub type ShaMap = BTreeMap<String, String>;
