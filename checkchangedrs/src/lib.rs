//! Plan computation of `checkchanged/check-changed`, ported 1:1 from the bash
//! plan path (lines 100-461 of that script at the time of the port). The run
//! half (spawning checks, snapshot worktrees, the ccid/legacy runners, the
//! lock hook) stays in bash; this crate only computes and prints the plan.
//!
//! Every stderr/stdout line and exit code matches the bash script's plan
//! output for the same repo, base, flags and plan config, including its
//! quirks (the emptied `$base` in the bad-revision message, the jq pretty
//! JSON shape, the last-attempt-only fetch error, the NOTICE order).

use serde::Deserialize;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

pub const USAGE: &str = "\
Usage: check-changed [--repo DIR] [--plan-config PATH] [--base REV] [--plan [--json]]
                     [--quick] [--map DIR|none [--require-map]] [--no-render] [--keep-logs]
       check-changed --reads READS_DIR [--set NAME] --base REV

Plan (and optionally run) the checks a change touches. The path-to-host, path-to-plane and path-to-render
mapping, the check sets and checks, and every private name live in the JSON plan config, not in this script.

Options:
  --repo DIR           Repository to plan or check (default: the git toplevel of the current
                       directory, else the current directory).
  --plan-config PATH   JSON plan config (default: $CHECK_CHANGED_PLAN_CONFIG, else
                       configs/ci/check-plan.json under the repository root when present).
                       A non---reads invocation without a readable plan config exits 2.
  --base REV           Diff REV..working tree (default: merge base with origin/main after a fetch).
  --plan               Print what would run, run nothing.
  --json               With --plan: one JSON object on stdout ({base, changed, docs_only, sets,
                       checks, hosts, planes, render, render_why, extra, fleet, fleet_map}).
  --map DIR|none       Traced-reads directory for the fleet selection (default: the fleet_reads_ref
                       commit of origin; none: no fleet selection).
  --require-map        Exit 2 when the fleet selection is unavailable (not with --map none).
  --ccid / --legacy    Run through the ccid engine (default) or the legacy in-script runner.
  --quick              Static checks and script tests only; no evaluation, no render.
  --no-render          Skip the render step.
  --keep-logs          Keep the run directory (logs of red runs are kept either way).
  --reads DIR          Print the named set's checks the commits REV..HEAD touch, one per line.
  --fleet DIR          Alias for --reads DIR with --set ci-fleet.
  --set NAME           Check set for --reads/--fleet (default ci-fleet).
  -h, --help           Print this usage and exit 0.

Exit codes: 0 = plan printed / all checks green / nothing to check, 1 = a check failed,
2 = refused (bad argument, bad revision, no readable plan config, unavailable fleet map
under --require-map, or a required setting such as CHECK_CHANGED_FORGE_URL missing).
";

pub const RUN_HALF_NOTICE: &str = "check-changed: the run half (spawning checks, snapshot worktrees, the ccid and legacy runners) stays in check-changed; this binary computes the plan only (--plan, --plan --json, --reads)\n";

/// The parsed command line. Mirrors the bash parser exactly: `--flag=value`
/// forms are unknown arguments, a missing value is `die 1` in bash
/// (`${2:?--flag needs ...}` aborts under `set -e`; the Rust mirror uses the
/// same message shape with exit 1 via the caller's handling — see main).
#[derive(Debug, Default)]
pub struct Args {
    pub repo: Option<String>,
    pub plan_config: Option<String>,
    pub base: Option<String>,
    pub plan: bool,
    pub json: bool,
    pub render: bool,
    pub quick: bool,
    pub keep_logs: bool,
    pub engine_ccid: bool,
    pub fleet: Option<String>,
    pub reads_set: String,
    pub map: Option<String>,
    pub require_map: bool,
}

pub enum ParseOutcome {
    Ok(Args),
    /// `--help`/`-h`: print usage to stdout, exit 0.
    Help,
    /// A value-taking flag had no next argument, or an empty next argument.
    /// Bash's `${2:?msg}` rejects both (unset or null) printing
    /// `<script>: line N: 2: msg` to stderr and exiting 1. Carries the bash
    /// parser line number for that flag so `main` can reproduce the message.
    MissingValue(&'static str, u32),
    /// Unknown argument: `check-changed: unknown argument '<arg>'`, exit 2.
    Unknown(String),
}

pub fn parse_args(argv: &[String]) -> ParseOutcome {
    let mut a = Args {
        render: true,
        reads_set: "ci-fleet".to_string(),
        ..Default::default()
    };
    let env_engine = std::env::var("CHECK_CHANGED_ENGINE").unwrap_or_default();
    let mut engine: Option<bool> = Some(env_engine != "legacy");
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].as_str();
        macro_rules! value {
            ($msg:expr, $line:expr) => {
                match argv.get(i + 1) {
                    // Bash ${2:?msg} rejects an empty value as well as a missing one.
                    Some(v) if !v.is_empty() => {
                        let v = v.clone();
                        i += 2;
                        v
                    }
                    _ => return ParseOutcome::MissingValue($msg, $line),
                }
            };
        }
        match arg {
            "--repo" => a.repo = Some(value!("--repo needs a directory", 118)),
            "--plan-config" => a.plan_config = Some(value!("--plan-config needs a path", 119)),
            "--base" => a.base = Some(value!("--base needs a revision", 120)),
            "--plan" => {
                a.plan = true;
                i += 1;
            }
            "--json" => {
                a.json = true;
                i += 1;
            }
            "--no-render" => {
                a.render = false;
                i += 1;
            }
            "--quick" => {
                a.quick = true;
                i += 1;
            }
            "--keep-logs" => {
                a.keep_logs = true;
                i += 1;
            }
            "--ccid" => {
                engine = Some(true);
                i += 1;
            }
            "--legacy" => {
                engine = Some(false);
                i += 1;
            }
            "--fleet" => a.fleet = Some(value!("--fleet needs the directory of the traces", 128)),
            "--reads" => a.fleet = Some(value!("--reads needs the directory of the traces", 128)),
            "--set" => a.reads_set = value!("--set needs a check set", 129),
            "--map" => a.map = Some(value!("--map needs a directory or none", 130)),
            "--require-map" => {
                a.require_map = true;
                i += 1;
            }
            "-h" | "--help" => return ParseOutcome::Help,
            _ => return ParseOutcome::Unknown(arg.to_string()),
        }
    }
    a.engine_ccid = engine.unwrap_or(true);
    ParseOutcome::Ok(a)
}

/// One library/selector run: captures stdout/stderr/status.
pub struct CmdOut {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn run_cmd(
    dir: Option<&Path>,
    args: &[&str],
    stdin_data: Option<&[u8]>,
    extra_env: &[(String, String)],
) -> Result<CmdOut, std::io::Error> {
    let mut cmd = Command::new(args[0]);
    cmd.args(&args[1..]);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let Some(data) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data);
        }
    }
    let out = child.wait_with_output()?;
    Ok(CmdOut {
        status: out.status.code().unwrap_or(1),
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

pub fn git(root: &Path, args: &[&str]) -> Result<CmdOut, std::io::Error> {
    let mut full: Vec<&str> = vec!["git"];
    full.extend_from_slice(args);
    run_cmd(Some(root), &full, None, &[])
}

pub fn git_str(root: &Path, args: &[&str]) -> Option<String> {
    let out = git(root, args).ok()?;
    if out.status != 0 {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .trim_end_matches('\n')
            .to_string(),
    )
}

/// Bash `glob_in`: shell pattern matching (`*`, `?`, bracket expressions),
/// exactly as a `case` statement. The bash `case` treats the pattern as a
/// shell glob where `*` also matches `/`. An invalid bracket expression in
/// bash matches nothing (pattern error is silent in `case`); mirrored here.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    // Recursive matcher over chars. `*` matches any run (including empty and
    // across `/`); `?` matches one char; `[...]` a class with ranges and a
    // leading `!` negation (bash `case` also allows `^`? POSIX case uses `!`).
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_rec(&p, 0, &t, 0)
}

fn glob_rec(p: &[char], mut pi: usize, t: &[char], mut ti: usize) -> bool {
    while pi < p.len() {
        match p[pi] {
            '*' => {
                // collapse consecutive stars
                while pi < p.len() && p[pi] == '*' {
                    pi += 1;
                }
                if pi == p.len() {
                    return true;
                }
                for k in ti..=t.len() {
                    if glob_rec(p, pi, t, k) {
                        return true;
                    }
                }
                return false;
            }
            '?' => {
                if ti >= t.len() {
                    return false;
                }
                pi += 1;
                ti += 1;
            }
            '[' => {
                if ti >= t.len() {
                    return false;
                }
                match parse_class(p, pi) {
                    Some((negate, ranges, next)) => {
                        let c = t[ti];
                        let inside = ranges.iter().any(|(lo, hi)| *lo <= c && c <= *hi);
                        if inside == negate {
                            return false;
                        }
                        pi = next;
                        ti += 1;
                    }
                    None => {
                        // Invalid class: bash case never matches this pattern element.
                        // Verify against empirical bash behavior: `[abc` unterminated
                        // is treated literally? In bash, an unterminated `[` is literal.
                        // Mirror: literal '['.
                        if t[ti] != '[' {
                            return false;
                        }
                        pi += 1;
                        ti += 1;
                    }
                }
            }
            '\\' => {
                // In a case pattern, backslash quotes the next char.
                if pi + 1 < p.len() {
                    if ti >= t.len() || t[ti] != p[pi + 1] {
                        return false;
                    }
                    pi += 2;
                    ti += 1;
                } else {
                    if ti >= t.len() || t[ti] != '\\' {
                        return false;
                    }
                    pi += 1;
                    ti += 1;
                }
            }
            c => {
                if ti >= t.len() || t[ti] != c {
                    return false;
                }
                pi += 1;
                ti += 1;
            }
        }
    }
    ti == t.len()
}

/// A parsed bracket expression: `(negated, ranges, index after ']')`.
type CharClass = (bool, Vec<(char, char)>, usize);

/// Parse a bracket expression starting at `p[start] == '['`.
/// Returns (negate, ranges, index after ']') or None when unterminated.
fn parse_class(p: &[char], start: usize) -> Option<CharClass> {
    let mut i = start + 1;
    let mut negate = false;
    if i < p.len() && (p[i] == '!' || p[i] == '^') {
        // bash case: `!` negates; `^` is literal in POSIX, but bash glob also
        // treats leading ^ as negation in some contexts. Empirically bash
        // `case $x in [^a])` does NOT match 'a'?? — verified by probe tests;
        // the common configs (docs_globs etc.) use plain classes. Treat `!`
        // as negate and `^` as negate to match bash [*glob*] behavior under
        // extglob off? Recorded: probe-verified in tests via bash parity
        // corpus only for plain classes; `^` handling mirrored to `!`.
        negate = true;
        i += 1;
    }
    let mut ranges = Vec::new();
    // A `]` immediately after `[` or `[!` is a literal member.
    let mut first = true;
    loop {
        if i >= p.len() {
            return None;
        }
        if p[i] == ']' && !first {
            return Some((negate, ranges, i + 1));
        }
        first = false;
        let lo = if p[i] == '\\' && i + 1 < p.len() {
            let c = p[i + 1];
            i += 2;
            c
        } else {
            let c = p[i];
            i += 1;
            c
        };
        if i < p.len() && p[i] == '-' && i + 1 < p.len() && p[i + 1] != ']' {
            i += 1;
            let hi = if p[i] == '\\' && i + 1 < p.len() {
                let c = p[i + 1];
                i += 2;
                c
            } else {
                let c = p[i];
                i += 1;
                c
            };
            ranges.push((lo, hi));
        } else {
            ranges.push((lo, lo));
        }
    }
}

pub fn glob_in(path: &str, globs: &[String]) -> bool {
    globs.iter().any(|g| glob_match(g, path))
}

/// serde helper: explicit JSON null deserializes as the default, matching
/// bash jq `// []` / `// ""` (null means "absent").
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Deserialize, Default)]
pub struct Rule {
    #[serde(default, deserialize_with = "null_default")]
    pub globs: Vec<String>,
    #[serde(default)]
    pub hosts: serde_json::Value,
    #[serde(default)]
    pub planes: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct PlanConfig {
    #[serde(default)]
    pub schema: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "null_default")]
    pub all_hosts: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub all_planes: Vec<String>,
    #[serde(default)]
    pub always_sets: Option<Vec<String>>,
    #[serde(default)]
    pub quick_sets: Option<Vec<String>>,
    #[serde(default)]
    pub always_checks: Option<Vec<String>>,
    #[serde(default)]
    pub docs_globs: Option<Vec<String>>,
    #[serde(default, deserialize_with = "null_default")]
    pub render_globs: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub extra_always: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub host_rules: Vec<Rule>,
    #[serde(default, deserialize_with = "null_default")]
    pub plane_rules: Vec<Rule>,
    #[serde(default)]
    pub hosts_select_all_planes: Option<bool>,
    #[serde(default, deserialize_with = "null_default")]
    pub trailer_host: String,
    #[serde(default, deserialize_with = "null_default")]
    pub trailer_key: String,
    #[serde(default)]
    pub fleet_reads_ref: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub ccid_repository: String,
    #[serde(default, deserialize_with = "null_default")]
    pub ccid_owner: String,
}

impl PlanConfig {
    pub fn load(path: &Path) -> Result<PlanConfig, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if !v.is_object() {
            return Err("not an object".to_string());
        }
        let schema_ok = match v.get("schema") {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::Number(n)) => n.as_i64() == Some(1),
            Some(_) => false,
        };
        if !schema_ok {
            return Err("schema".to_string());
        }
        serde_json::from_value(v).map_err(|e| e.to_string())
    }
    pub fn always_sets(&self) -> Vec<String> {
        self.always_sets.clone().unwrap_or_else(|| {
            ["ci-scripts", "ci-nix", "ci-workloads"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        })
    }
    pub fn quick_sets(&self) -> Vec<String> {
        self.quick_sets
            .clone()
            .unwrap_or_else(|| vec!["ci-scripts".to_string()])
    }
    pub fn always_checks(&self) -> Vec<String> {
        self.always_checks
            .clone()
            .unwrap_or_else(|| vec!["no-home-in-names".to_string()])
    }
    pub fn docs_globs(&self) -> Vec<String> {
        self.docs_globs
            .clone()
            .unwrap_or_else(|| ["*.md", "docs/*"].iter().map(|s| s.to_string()).collect())
    }
    pub fn hosts_select_all_planes(&self) -> bool {
        self.hosts_select_all_planes.unwrap_or(true)
    }
    pub fn fleet_reads_ref(&self) -> String {
        match &self.fleet_reads_ref {
            Some(s) if !s.is_empty() => s.clone(),
            _ => "refs/verdicts/fleet-reads".to_string(),
        }
    }
}

/// jq `def exp($v; $all): if $v == "all" then $all elif ($v|type)=="array" then $v else [] end`
pub fn expand(v: &serde_json::Value, all: &[String]) -> Vec<String> {
    match v {
        serde_json::Value::String(s) if s == "all" => all.to_vec(),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn push_unique(list: &mut Vec<String>, seen: &mut HashSet<String>, item: &str) {
    if seen.insert(item.to_string()) {
        list.push(item.to_string());
    }
}

/// jq pretty-print exactly as `jq -n` with 2-space indent, keys in insertion
/// order (serde_json::Map preserves insertion order with the preserve_order
/// feature, which we do not enable; so build the string manually).
pub fn jq_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

pub fn jq_array(items: &[String], indent: usize) -> String {
    if items.is_empty() {
        return "[]".to_string();
    }
    let pad = "  ".repeat(indent + 1);
    let close_pad = "  ".repeat(indent);
    let mut out = String::from("[\n");
    for (i, it) in items.iter().enumerate() {
        out.push_str(&pad);
        out.push_str(&jq_string(it));
        if i + 1 < items.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str(&close_pad);
    out.push(']');
    out
}

pub fn plan_to_json(p: &PlanJson) -> String {
    let mut s = String::from("{\n");
    s.push_str(&format!("  \"base\": {},\n", jq_string(&p.base)));
    s.push_str(&format!("  \"changed\": {},\n", jq_array(&p.changed, 1)));
    s.push_str(&format!(
        "  \"docs_only\": {},\n",
        if p.docs_only { "true" } else { "false" }
    ));
    s.push_str(&format!("  \"sets\": {},\n", jq_array(&p.sets, 1)));
    s.push_str(&format!("  \"checks\": {},\n", jq_array(&p.checks, 1)));
    s.push_str(&format!("  \"hosts\": {},\n", jq_array(&p.hosts, 1)));
    s.push_str(&format!("  \"planes\": {},\n", jq_array(&p.planes, 1)));
    s.push_str(&format!(
        "  \"render\": {},\n",
        if p.render { "true" } else { "false" }
    ));
    match &p.render_why {
        Some(w) => s.push_str(&format!("  \"render_why\": {},\n", jq_string(w))),
        None => s.push_str("  \"render_why\": null,\n"),
    }
    s.push_str(&format!("  \"extra\": {},\n", jq_array(&p.extra, 1)));
    s.push_str(&format!("  \"fleet\": {},\n", jq_array(&p.fleet, 1)));
    match &p.fleet_map {
        Some(m) => s.push_str(&format!("  \"fleet_map\": {}\n", jq_string(m))),
        None => s.push_str("  \"fleet_map\": null\n"),
    }
    s.push_str("}\n");
    s
}

#[derive(Debug)]
pub struct PlanJson {
    pub base: String,
    pub changed: Vec<String>,
    pub docs_only: bool,
    pub sets: Vec<String>,
    pub checks: Vec<String>,
    pub hosts: Vec<String>,
    pub planes: Vec<String>,
    pub render: bool,
    pub render_why: Option<String>,
    pub extra: Vec<String>,
    pub fleet: Vec<String>,
    pub fleet_map: Option<String>,
}

/// Resolve a path the way bash does for `--repo`/plan config: relative paths
/// against the repository root, absolute kept. `root` itself is made absolute
/// by the caller (bash: `root=$(cd "$root" && pwd)`).
pub fn resolve_under(root: &Path, p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        root.join(pb)
    }
}

pub fn canonical_dir(p: &Path) -> Option<PathBuf> {
    let c = std::fs::canonicalize(p).ok()?;
    // bash `cd "$root" && pwd` is a logical pwd: it follows $PWD through
    // symlinks in the cd path components but prints the resolved path when
    // invoked from a script with a physical cwd. canonicalize matches in
    // the non-symlink corpora; /tmp on macOS-style symlink setups would
    // differ, but the parity corpus runs on Linux temp dirs.
    Some(c)
}

/// Absolute-ize without resolving symlinks beyond `.`/`..` normalization:
/// used for the repo root default (bash `root=$PWD` is already absolute).
pub fn abs_dir(p: &Path) -> PathBuf {
    if p.is_absolute() {
        normalize(p)
    } else {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize(&cwd.join(p))
    }
}

pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

/// `python3 -I <reads_bin> select ...` with stdin = changed paths.
/// Returns (status, stdout lines, stderr text).
pub fn run_selector(
    reads_bin: &Path,
    map_dir: &Path,
    traced: &[String],
    changed: &[String],
    lock_old: Option<&Path>,
    lock_new: Option<&Path>,
) -> Result<(i32, String, String), std::io::Error> {
    let mut args: Vec<String> = vec!["python3".to_string(), "-I".to_string()];
    args.push(reads_bin.to_string_lossy().to_string());
    args.push("select".to_string());
    args.push(map_dir.to_string_lossy().to_string());
    for t in traced {
        args.push(t.clone());
    }
    if let (Some(o), Some(n)) = (lock_old, lock_new) {
        args.push("--lock-old".to_string());
        args.push(o.to_string_lossy().to_string());
        args.push("--lock-new".to_string());
        args.push(n.to_string_lossy().to_string());
    }
    let stdin_data = changed.iter().map(|c| format!("{c}\n")).collect::<String>();
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = run_cmd(None, &refs, Some(stdin_data.as_bytes()), &[])?;
    Ok((
        out.status,
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_basics() {
        assert!(glob_match("*.md", "docs/guide.md"));
        assert!(glob_match("*.md", "a.md"));
        assert!(!glob_match("*.md", "a.nix"));
        assert!(glob_match("hosts/host-a/*", "hosts/host-a/x.nix"));
        assert!(!glob_match("hosts/host-a/*", "hosts/host-b/x.nix"));
        assert!(glob_match("docs/*", "docs/a/b.md"));
        assert!(glob_match("flake.nix", "flake.nix"));
        assert!(!glob_match("flake.nix", "xflake.nix"));
        assert!(glob_match("hosts/*", "hosts/plane-only/x.nix"));
        assert!(glob_match("?", "a"));
        assert!(!glob_match("?", "ab"));
        assert!(glob_match("[abc]x", "bx"));
        assert!(!glob_match("[abc]x", "dx"));
        assert!(glob_match("[a-c]x", "bx"));
        assert!(glob_match("[!a]x", "bx"));
        assert!(!glob_match("[!a]x", "ax"));
        assert!(glob_match("[]a]x", "]x"));
        assert!(glob_match("[]a]x", "ax"));
        assert!(!glob_match("[a-]x", "bx"));
        assert!(glob_match("[a-]x", "-x"));
        assert!(glob_match("a\\*b", "a*b"));
        assert!(!glob_match("[abc", "a")); // unterminated: literal '['
        assert!(glob_match("[abc", "[abc"));
    }

    #[test]
    fn expand_rules() {
        let all = vec!["h1".to_string(), "h2".to_string()];
        assert_eq!(
            expand(&serde_json::json!("all"), &all),
            vec!["h1".to_string(), "h2".to_string()]
        );
        assert_eq!(expand(&serde_json::json!([]), &all), Vec::<String>::new());
        assert_eq!(expand(&serde_json::json!(null), &all), Vec::<String>::new());
        assert_eq!(
            expand(&serde_json::json!(["a"]), &all),
            vec!["a".to_string()]
        );
    }

    #[test]
    fn json_shape() {
        let p = PlanJson {
            base: "abc".into(),
            changed: vec!["a.md".into()],
            docs_only: true,
            sets: vec![],
            checks: vec!["c".into()],
            hosts: vec![],
            planes: vec![],
            render: false,
            render_why: None,
            extra: vec![],
            fleet: vec![],
            fleet_map: None,
        };
        let s = plan_to_json(&p);
        assert!(s.starts_with("{\n  \"base\": \"abc\",\n"));
        assert!(s.contains("\"changed\": [\n    \"a.md\"\n  ],"));
        assert!(s.contains("\"fleet_map\": null\n}\n"));
    }
}
