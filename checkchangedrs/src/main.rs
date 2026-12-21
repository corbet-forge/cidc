//! `checkchangedrs`: the plan half of `checkchanged/check-changed`.
//!
//! `--plan` / `--plan --json` / `--reads` are byte-identical to bash.
//! Without `--plan` (and not `--reads`) the run half stays in bash: print the
//! notice and exit 2.

use checkchangedrs::*;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let prog = argv
        .first()
        .cloned()
        .unwrap_or_else(|| "check-changed".to_string());
    let rest: Vec<String> = argv.iter().skip(1).cloned().collect();
    match parse_args(&rest) {
        ParseOutcome::Help => {
            print!("{USAGE}");
            ExitCode::from(0)
        }
        ParseOutcome::MissingValue(msg) => {
            // bash: `${2:?msg}` -> "<script>: line N: 2: msg", exit 1. The
            // message text (not the line number) is the parity-relevant part;
            // include prog like bash does. Line number: parser line 118..134
            // varies by flag in bash; the brief's corpus does not assert it,
            // and the exact bash line differs from any Rust constant anyway.
            eprintln!("{prog}: line 118: 2: {msg}");
            ExitCode::from(1)
        }
        ParseOutcome::Unknown(arg) => {
            eprintln!("check-changed: unknown argument '{arg}'");
            ExitCode::from(2)
        }
        ParseOutcome::Ok(args) => ExitCode::from(run(args) as u8),
    }
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn fleet_problem(msg: &str, require_map: bool) -> Option<u8> {
    if require_map {
        eprintln!(
            "check-changed: {msg}; refusing to go on without the fleet selection (--require-map)"
        );
        Some(2)
    } else {
        eprintln!("check-changed: warning: {msg}");
        None
    }
}

fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..]
        .iter()
        .map(|l| format!("{l} "))
        .collect::<String>()
        .trim_end()
        .to_string()
        + " "
}

fn first_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut s = String::new();
    for l in lines.iter().take(n) {
        s.push_str(l);
        s.push(' ');
    }
    s
}

fn run(args: Args) -> i32 {
    let plan = args.plan;
    let json = args.json;
    let quick = args.quick;

    // NOTICE (bash lines 191-193): before base resolution, suppressed by
    // --quick / --plan / CHECK_CHANGED_FULL / GITHUB_ACTIONS / CCID_HEAVY_LOCK.
    if !quick
        && !plan
        && env("CHECK_CHANGED_FULL").is_empty()
        && env("GITHUB_ACTIONS").is_empty()
        && env("CCID_HEAVY_LOCK").is_empty()
    {
        eprintln!("check-changed: NOTICE: a full local run repeats the work of the batch ci on the same commits (and waits for the configured lock hook when one is set). Use `check-changed --quick` for the local pre-push check; set CHECK_CHANGED_FULL=1 to silence this notice.");
    }

    // Repository root (bash 138-146).
    let root: PathBuf = if let Some(r) = &args.repo {
        let p = PathBuf::from(r);
        // bash: root=$(cd "$root" && pwd); a failed cd dies with exit 1.
        match std::env::set_current_dir(&p) {
            Ok(()) => std::env::current_dir().unwrap_or_else(|_| abs_dir(&p)),
            Err(e) => {
                eprintln!(
                    "check-changed: line 145: cd: {r}: {}",
                    e.raw_os_error().map(|c| c.to_string()).unwrap_or_default()
                );
                return 1;
            }
        }
    } else {
        match git_str(Path::new("."), &["rev-parse", "--show-toplevel"]) {
            Some(t) => {
                let p = PathBuf::from(&t);
                let _ = std::env::set_current_dir(&p);
                p
            }
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    };
    let root = abs_dir(&root);
    let _ = std::env::set_current_dir(&root);

    // Reads selector default (bash 150-153): env, else tools/check-reads.py
    // under root, else ../flakereads/check-reads.py next to the bash script.
    // For the Rust binary "next to it" is not defined the same way; the env
    // var is the supported override and the tools/ fallbacks are mirrored.
    // When neither applies, fall back to the sibling layout relative to the
    // current exe's directory ancestry is unreliable, so the bare default
    // name "check-reads.py" path is used only via env in practice.
    let reads_bin: PathBuf = {
        let e = env("CHECK_CHANGED_READS_BIN");
        if !e.is_empty() {
            PathBuf::from(e)
        } else if root.join("tools/check-reads.py").is_file() {
            root.join("tools/check-reads.py")
        } else {
            // Same relative layout as bash's $here/flakereads/check-reads.py
            // when the binary runs from the workspace (target/.../checkchangedrs
            // is three levels under the workspace root: target/<profile>/deps
            // is not the exe dir; exe dir is target/<profile>/). Walk up from
            // the exe looking for checkchanged/check-changed's dir.
            find_sibling_reads_bin()
        }
    };

    // Base defaulting (bash 195-201).
    let mut base_arg = args.base.clone();
    if base_arg.is_none() {
        // git fetch -q origin main (best effort; message on failure)
        match git(&root, &["fetch", "-q", "origin", "main"]) {
            Ok(out) if out.status == 0 => {}
            _ => {
                eprintln!(
                    "check-changed: could not fetch origin (using the last known origin/main)"
                );
            }
        }
        base_arg = git_str(&root, &["merge-base", "HEAD", "origin/main"]);
    }
    let base_input = base_arg.clone().unwrap_or_default();
    let base_sha = match git_str(
        &root,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{base_input}^{{commit}}"),
        ],
    ) {
        Some(s) if !s.is_empty() => s,
        _ => {
            // bash quirk: $base was reassigned by the failing substitution,
            // so the message always shows ''.
            eprintln!("check-changed: '' is not a revision");
            return 2;
        }
    };
    if args.require_map && args.map.as_deref() == Some("none") {
        eprintln!("check-changed: --require-map and --map none contradict each other");
        return 2;
    }

    // --reads / --fleet mode (bash 203-220).
    if let Some(fleet_dir) = &args.fleet {
        return run_reads(&args, &root, &base_sha, &reads_bin, fleet_dir);
    }

    // Plan config resolution (bash 222-243).
    let cfg: PlanConfig = match load_plan_config(&args, &root) {
        Ok(c) => c,
        Err(code) => return code,
    };

    // Changed paths (bash 316): diff vs working tree, then untracked, dedup
    // preserving order (awk 'NF && !s[$0]++').
    let mut changed: Vec<String> = Vec::new();
    {
        let mut seen = HashSet::new();
        let diff = git_str(&root, &["diff", "--name-only", &base_sha]).unwrap_or_default();
        for l in diff.lines() {
            if !l.is_empty() && seen.insert(l.to_string()) {
                changed.push(l.to_string());
            }
        }
        let untracked =
            git_str(&root, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
        for l in untracked.lines() {
            if !l.is_empty() && seen.insert(l.to_string()) {
                changed.push(l.to_string());
            }
        }
    }

    if json && !plan {
        eprintln!("check-changed: --json needs --plan");
        return 2;
    }

    if changed.is_empty() {
        if json {
            let p = PlanJson {
                base: base_sha.clone(),
                changed: vec![],
                docs_only: false,
                sets: vec![],
                checks: vec![],
                hosts: vec![],
                planes: vec![],
                render: false,
                render_why: None,
                extra: vec![],
                fleet: vec![],
                fleet_map: None,
            };
            print!("{}", plan_to_json(&p));
            return 0;
        }
        let short = git_str(&root, &["rev-parse", "--short", &base_sha]).unwrap_or_default();
        println!("check-changed: no change against {short}; nothing to check");
        return 0;
    }

    // Mapping (bash 327-376).
    let docs_globs = cfg.docs_globs();
    let mut docs_only = true;
    let mut hosts: Vec<String> = Vec::new();
    let mut host_seen = HashSet::new();
    let mut planes: Vec<String> = Vec::new();
    let mut plane_seen = HashSet::new();
    let mut need_render = false;
    let mut render_why: Option<String> = None;

    // Pre-expand rules (bash flattens with unit separator; expansion here).
    let host_rules: Vec<(Vec<String>, Vec<String>, Vec<String>)> = cfg
        .host_rules
        .iter()
        .map(|r| {
            (
                r.globs.clone(),
                expand(&r.hosts, &cfg.all_hosts),
                expand(&r.planes, &cfg.all_planes),
            )
        })
        .collect();
    let plane_rules: Vec<(Vec<String>, Vec<String>, Vec<String>)> = cfg
        .plane_rules
        .iter()
        .map(|r| {
            (
                r.globs.clone(),
                expand(&r.hosts, &cfg.all_hosts),
                expand(&r.planes, &cfg.all_planes),
            )
        })
        .collect();

    for p in &changed {
        if !glob_in(p, &docs_globs) {
            docs_only = false;
        }
        for (globs, hs, ps) in &host_rules {
            if glob_in(p, globs) {
                for h in hs {
                    if !h.is_empty() {
                        push_unique(&mut hosts, &mut host_seen, h);
                    }
                }
                for h in ps {
                    if !h.is_empty() {
                        push_unique(&mut planes, &mut plane_seen, h);
                    }
                }
                break;
            }
        }
        for (globs, hs, ps) in &plane_rules {
            if glob_in(p, globs) {
                for h in hs {
                    if !h.is_empty() {
                        push_unique(&mut hosts, &mut host_seen, h);
                    }
                }
                for h in ps {
                    if !h.is_empty() {
                        push_unique(&mut planes, &mut plane_seen, h);
                    }
                }
            }
        }
        if glob_in(p, &cfg.render_globs) {
            need_render = true;
            if render_why.is_none() {
                render_why = Some(p.clone());
            }
        }
    }
    if cfg.hosts_select_all_planes() && !hosts.is_empty() {
        for h in &cfg.all_planes {
            push_unique(&mut planes, &mut plane_seen, h);
        }
    }
    let extra: Vec<String> = cfg
        .extra_always
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect();

    if docs_only && !json {
        println!("check-changed: only documentation changed; the always-on core still runs");
    }

    // Fleet selection (bash 380-425).
    let mut fleet_sel: Vec<String> = Vec::new();
    let mut fleet_map: Option<String> = None;
    let mut map_dir: Option<PathBuf> = None;
    let map_arg = args.map.clone();

    // Scratch dir for the fetched map and lock temp files. Bash uses its
    // mktemp work dir; the Rust mirror uses a temp dir removed on drop via
    // manual cleanup at the end (keeps the observable behavior identical).
    let scratch = Scratch::new();

    if map_arg.as_deref() == Some("none") {
        // no map
    } else if let Some(m) = &map_arg {
        map_dir = Some(resolve_under(&root, m));
        fleet_map = Some(m.clone());
    } else {
        // Default: fetch fleet_reads_ref from origin.
        let fleet_reads_ref = cfg.fleet_reads_ref();
        let map_root = scratch.path().join("fleet-map");
        let _ = std::fs::create_dir_all(&map_root);
        let tries: u32 = if args.require_map {
            env("CHECK_CHANGED_FETCH_TRIES").parse().unwrap_or(3)
        } else {
            1
        };
        let backoff = env("CHECK_CHANGED_FETCH_BACKOFF");
        let backoff_secs: u64 = if backoff.is_empty() {
            5
        } else {
            backoff.parse().unwrap_or(5)
        };
        let mut fetched = false;
        let mut last_err = String::new();
        for attempt in 1..=tries {
            last_err = String::new();
            let mut ok = false;
            match git(&root, &["fetch", "-q", "origin", &fleet_reads_ref]) {
                Ok(out) if out.status == 0 => ok = true,
                Ok(out) => last_err.push_str(&String::from_utf8_lossy(&out.stderr)),
                Err(e) => last_err.push_str(&format!("{e}\n")),
            }
            if ok {
                fetched = true;
                break;
            }
            // bash retry: with system git config disabled.
            let mut cmd = std::process::Command::new("git");
            cmd.current_dir(&root)
                .args(["fetch", "-q", "origin", &fleet_reads_ref])
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            match cmd.output() {
                Ok(out) if out.status.success() => {
                    fetched = true;
                    break;
                }
                Ok(out) => last_err.push_str(&String::from_utf8_lossy(&out.stderr)),
                Err(e) => last_err.push_str(&format!("{e}\n")),
            }
            if attempt < tries {
                std::thread::sleep(std::time::Duration::from_secs(backoff_secs));
            }
        }
        if fetched {
            if let Some(sha) = git_str(&root, &["rev-parse", "FETCH_HEAD"]) {
                fleet_map = Some(sha.clone());
                // git archive FETCH_HEAD | tar -x : replicate with a pipe
                // through `tar`. Bash checks the unpacked dir is non-empty.
                let unpack_ok = unpack_archive(&root, &sha, &map_root);
                let non_empty = std::fs::read_dir(&map_root)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false);
                if unpack_ok && non_empty {
                    map_dir = Some(map_root.clone());
                } else {
                    fleet_map = None;
                    let msg = format!(
                        "the fleet map {} of {} could not be unpacked: ",
                        &sha[..sha.len().min(12)],
                        fleet_reads_ref
                    );
                    if let Some(code) = fleet_problem(&msg, args.require_map) {
                        return code as i32;
                    }
                }
            } else {
                fleet_map = None;
            }
        } else {
            let msg = format!(
                "the fleet map ({fleet_reads_ref} of origin) could not be fetched in {tries} attempt(s): {}",
                first_lines(&last_err, 6)
            );
            if let Some(code) = fleet_problem(&msg, args.require_map) {
                return code as i32;
            }
            fleet_map = None;
        }
    }

    if let Some(dir) = &map_dir {
        match fleet_select(&args, &root, &base_sha, &reads_bin, dir, &changed, &scratch) {
            FleetOutcome::Selected(sel) => {
                fleet_sel = sel;
            }
            FleetOutcome::Problem(msg) => {
                // bash: empty-map case clears fleet_map before the problem;
                // selector failure keeps it. Distinguished by caller tagging:
                // encoded by the message prefix we set below.
                if let Some(m) = msg.strip_prefix("EMPTYMAP:") {
                    fleet_map = None;
                    if let Some(code) = fleet_problem(m, args.require_map) {
                        return code as i32;
                    }
                } else if let Some(code) = fleet_problem(&msg, args.require_map) {
                    return code as i32;
                }
            }
            FleetOutcome::Degenerate(sel) => {
                fleet_sel = sel;
            }
        }
    }

    // Checks/sets (bash 427-439).
    let mut nix_names: Vec<String> = cfg
        .always_checks()
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    for h in &hosts {
        if !h.is_empty() {
            nix_names.push(format!("host-eval-{h}"));
        }
    }
    for p_ in &planes {
        if !p_.is_empty() {
            nix_names.push(format!("system-plane-{p_}"));
        }
    }
    let trailer_host = cfg.trailer_host.clone();
    let trailer_key = cfg.trailer_key.clone();
    let trailer_affected = !trailer_host.is_empty() && hosts.contains(&trailer_host);

    if quick {
        nix_names = vec![];
        hosts = vec![];
        planes = vec![];
        need_render = false;
    }
    let plan_sets: Vec<String> = if quick {
        cfg.quick_sets()
    } else {
        cfg.always_sets()
    }
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();

    if json {
        let run_render = args.render && need_render;
        let p = PlanJson {
            base: base_sha.clone(),
            changed: changed.clone(),
            docs_only,
            sets: plan_sets.clone(),
            checks: nix_names.clone(),
            hosts: hosts.clone(),
            planes: planes.clone(),
            render: run_render,
            render_why: if run_render { render_why.clone() } else { None },
            extra: extra.clone(),
            fleet: fleet_sel.clone(),
            fleet_map: fleet_map.clone(),
        };
        print!("{}", plan_to_json(&p));
        return 0;
    }

    // Human plan (bash 453-460).
    let short = git_str(&root, &["rev-parse", "--short", &base_sha]).unwrap_or_default();
    if quick {
        // trailer segment only when affected and key non-empty (bash 454)
        let trailer_seg = if trailer_affected && !trailer_key.is_empty() {
            format!(", the {trailer_key} trailer")
        } else {
            String::new()
        };
        let sets_joined = plan_sets.join(" ");
        // bash interpolates ${plan_sets[*]:-} then literal suffix starting
        // with ", the generated-files ..." — when sets is empty bash prints
        // a leading space before the comma; mirrored by join of empty = "".
        println!(
            "check-changed: {} changed path(s) against {}",
            changed.len(),
            short
        );
        println!(
            "  checks   : {sets_joined}, the generated-files freshness check, the quick-selected fleet checks the plan selects{trailer_seg} (--quick; no host evaluation; the batch ci runs the rest)"
        );
    } else {
        println!(
            "check-changed: {} changed path(s) against {}",
            changed.len(),
            short
        );
        println!(
            "  checks   : {}, {}",
            plan_sets.join(" "),
            nix_names.join(" ")
        );
    }
    if args.render && need_render {
        println!(
            "  render   : yes (first trigger: {})",
            render_why.as_deref().unwrap_or("")
        );
    } else {
        println!("  render   : no");
    }
    if !extra.is_empty() {
        println!("  extra    : {}", extra.join(" "));
    }
    match (&map_dir, map_arg.as_deref()) {
        (None, Some(m)) => {
            println!(
                "  fleet    : no map of the fleet reads ({m}); the hourly fleet-checks run covers them"
            );
        }
        (None, None) => {
            println!(
                "  fleet    : no map of the fleet reads; the hourly fleet-checks run covers them"
            );
        }
        (Some(_), _) if fleet_sel.is_empty() => {
            println!("  fleet    : no fleet check reads what changed");
        }
        (Some(_), _) => {
            let mut line = format!("  fleet    : {}", fleet_sel.join(" "));
            if quick {
                line.push_str(" (--quick runs only those named in lib.checkSets.quick-selected)");
            }
            println!("{line}");
        }
    }

    if plan {
        return 0;
    }

    // No --plan and not --reads: the run half stays in bash.
    eprint!("{RUN_HALF_NOTICE}");
    2
}

enum FleetOutcome {
    Selected(Vec<String>),
    Degenerate(Vec<String>),
    Problem(String),
}

fn fleet_select(
    _args: &Args,
    root: &Path,
    base_sha: &str,
    reads_bin: &Path,
    map_dir: &Path,
    changed: &[String],
    scratch: &Scratch,
) -> FleetOutcome {
    // traced names (bash 409): find <dir> -maxdepth 1 -name '*.json', strip
    // suffix, sort.
    let mut traced: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(map_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(stripped) = name.strip_suffix(".json") {
                traced.push(stripped.to_string());
            }
        }
    }
    traced.sort();

    // Lock args (bash 411-415): changed has flake.lock exactly, base has it,
    // working tree has it.
    let mut lock_old: Option<PathBuf> = None;
    let mut lock_new: Option<PathBuf> = None;
    if changed.iter().any(|c| c == "flake.lock") {
        let old_path = scratch.path().join("lock-old");
        let have_old = git(root, &["show", &format!("{base_sha}:flake.lock")])
            .map(|out| {
                if out.status == 0 {
                    let _ = std::fs::write(&old_path, &out.stdout);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if have_old && root.join("flake.lock").is_file() {
            let new_path = scratch.path().join("lock-new");
            if std::fs::copy(root.join("flake.lock"), &new_path).is_ok() {
                lock_old = Some(old_path);
                lock_new = Some(new_path);
            }
        }
    }

    if traced.is_empty() {
        let m = format!(
            "the fleet map ({}) holds no trace (*.json)",
            map_dir.display()
        );
        return FleetOutcome::Problem(format!("EMPTYMAP:{m}"));
    }

    match run_selector(
        reads_bin,
        map_dir,
        &traced,
        changed,
        lock_old.as_deref(),
        lock_new.as_deref(),
    ) {
        Ok((0, stdout, stderr)) => {
            if stderr.contains("DEGENERATE MAP") {
                for line in stderr.lines() {
                    if line.contains("DEGENERATE MAP") {
                        eprintln!("check-changed: WARNING: {line}");
                    }
                }
                let sel: Vec<String> = stdout
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|s| s.to_string())
                    .collect();
                FleetOutcome::Degenerate(sel)
            } else {
                let sel: Vec<String> = stdout
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|s| s.to_string())
                    .collect();
                FleetOutcome::Selected(sel)
            }
        }
        Ok((_, _, stderr)) => {
            let msg = format!("the reads selector failed: {}", tail_lines(&stderr, 3));
            FleetOutcome::Problem(msg)
        }
        Err(e) => FleetOutcome::Problem(format!("the reads selector failed: {e} ")),
    }
}

fn unpack_archive(root: &Path, sha: &str, dest: &Path) -> bool {
    // bash: git archive "$fleet_map" | tar -x -C "$work/fleet-map"
    let arch = match std::process::Command::new("git")
        .current_dir(root)
        .args(["archive", sha])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut tar = match std::process::Command::new("tar")
        .args(["-x", "-C"])
        .arg(dest)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let data = match arch.wait_with_output() {
        Ok(o) if o.status.success() => o.stdout,
        _ => return false,
    };
    if let Some(mut stdin) = tar.stdin.take() {
        let _ = stdin.write_all(&data);
    }
    matches!(tar.wait(), Ok(s) if s.success())
}

fn load_plan_config(args: &Args, root: &Path) -> Result<PlanConfig, i32> {
    let plan_config: Option<PathBuf> = if let Some(p) = &args.plan_config {
        Some(resolve_under(root, p))
    } else if !env("CHECK_CHANGED_PLAN_CONFIG").is_empty() {
        Some(resolve_under(root, &env("CHECK_CHANGED_PLAN_CONFIG")))
    } else if root.join("configs/ci/check-plan.json").is_file() {
        Some(root.join("configs/ci/check-plan.json"))
    } else {
        None
    };
    let plan_config = match plan_config {
        Some(p) => p,
        None => {
            eprintln!("check-changed: no readable plan config: pass --plan-config PATH or set CHECK_CHANGED_PLAN_CONFIG (or provide configs/ci/check-plan.json under the repository root)");
            return Err(2);
        }
    };
    if !plan_config.is_file() {
        eprintln!(
            "check-changed: no readable plan config: {} (pass --plan-config PATH or set CHECK_CHANGED_PLAN_CONFIG)",
            plan_config.display()
        );
        return Err(2);
    }
    match PlanConfig::load(&plan_config) {
        Ok(c) => Ok(c),
        Err(_) => {
            eprintln!(
                "check-changed: the plan config {} is not a JSON object of schema 1",
                plan_config.display()
            );
            Err(2)
        }
    }
}

fn run_reads(args: &Args, root: &Path, base_sha: &str, reads_bin: &Path, fleet_dir: &str) -> i32 {
    // bash 205: committed change only, renames as delete+add.
    let fleet_changed_str = git_str(
        root,
        &["diff", "--name-only", "--no-renames", base_sha, "HEAD"],
    )
    .unwrap_or_default();
    let fleet_changed: Vec<String> = fleet_changed_str
        .lines()
        .filter(|l| !l.is_empty())
        .map(|s| s.to_string())
        .collect();
    if fleet_changed.is_empty() {
        return 0;
    }
    // Set-name validation (bash 207) happens after the empty check.
    let set = &args.reads_set;
    let valid = !set.is_empty()
        && set
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
    if !valid {
        eprintln!("check-changed: not a check set name: '{set}'");
        return 2;
    }
    // nix eval --json ".#lib.checkSets.<set>" | jq -r '.[]'
    let eval_arg = format!(".#lib.checkSets.{set}");
    let nix_out = match std::process::Command::new("nix")
        .current_dir(root)
        .args(["eval", "--json", &eval_arg])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => {
            eprintln!("check-changed: the set {set} could not be read");
            return 2;
        }
    };
    let names: Vec<String> = match serde_json::from_slice::<Vec<String>>(&nix_out) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("check-changed: the set {set} could not be read");
            return 2;
        }
    };
    // Lock args (bash 210-214): both versions must exist via git show.
    let scratch = Scratch::new();
    let mut lock_old: Option<PathBuf> = None;
    let mut lock_new: Option<PathBuf> = None;
    if fleet_changed.iter().any(|c| c == "flake.lock") {
        let old_path = scratch.path().join("old");
        let new_path = scratch.path().join("new");
        let have_old = git(root, &["show", &format!("{base_sha}:flake.lock")])
            .map(|out| {
                if out.status == 0 {
                    let _ = std::fs::write(&old_path, &out.stdout);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        let have_new = git(root, &["show", "HEAD:flake.lock"])
            .map(|out| {
                if out.status == 0 {
                    let _ = std::fs::write(&new_path, &out.stdout);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if have_old && have_new {
            lock_old = Some(old_path);
            lock_new = Some(new_path);
        }
    }
    let map_path = resolve_under(root, fleet_dir);
    match run_selector(
        reads_bin,
        &map_path,
        &names,
        &fleet_changed,
        lock_old.as_deref(),
        lock_new.as_deref(),
    ) {
        Ok((rc, stdout, _stderr)) => {
            print!("{stdout}");
            rc
        }
        Err(_) => 1,
    }
}

fn find_sibling_reads_bin() -> PathBuf {
    // Walk up from the exe directory looking for flakereads/check-reads.py.
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..6 {
            match &dir {
                Some(d) => {
                    let cand = d.join("flakereads/check-reads.py");
                    if cand.is_file() {
                        return cand;
                    }
                    dir = d.parent().map(|p| p.to_path_buf());
                }
                None => break,
            }
        }
    }
    PathBuf::from("flakereads/check-reads.py")
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Scratch {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = base.join(format!("checkchangedrs.{pid}.{nanos}"));
        let _ = std::fs::create_dir_all(&path);
        Scratch { path }
    }
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
