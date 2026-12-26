//! `drvpaths [--repo DIR] --targets FILE [--json|--cached] SHA`: see the library for what it keeps.
//!
//! Without a mode the record is printed as `<system> <drvPath>` per system; `--json` prints the whole record; `--cached` prints the
//! kept record and never evaluates (exit 3 when it is not there). Exit 0 done, 1 no complete record, 2 usage, 3 not cached.

use drvpaths::{Env, Targets, compute, systems_text};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str =
    "usage: drvpaths [--repo DIR] --targets FILE [--json|--cached] <full commit sha>";

struct Exit(u8);

fn die<T>(code: u8, msg: &str) -> Result<T, Exit> {
    eprintln!("{msg}");
    Err(Exit(code))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Exit(c)) => ExitCode::from(c),
    }
}

/// Is there an executable file of this name in a directory of PATH?
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            std::fs::metadata(d.join(name))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn status_code(s: std::process::ExitStatus) -> u8 {
    use std::os::unix::process::ExitStatusExt;
    s.code()
        .map_or_else(|| 128 + s.signal().unwrap_or(0) as u8, |c| c as u8)
}

fn run() -> Result<(), Exit> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut repo_arg = ".".to_string();
    let mut targets_arg: Option<String> = None;
    // the two options may stand before the mode and the commit
    while let Some(a) = args.first() {
        match a.as_str() {
            "--repo" | "--targets" => {
                if args.len() < 2 {
                    return die(2, USAGE);
                }
                let v = args.remove(1);
                if args.remove(0) == "--repo" {
                    repo_arg = v
                } else {
                    targets_arg = Some(v)
                }
            }
            _ => break,
        }
    }

    let top = Command::new("git")
        .args(["-C", &repo_arg, "rev-parse", "--show-toplevel"])
        .stderr(Stdio::inherit())
        .output();
    let repo = match top {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .trim_end_matches('\n')
            .to_string(),
        Ok(o) => return Err(Exit(status_code(o.status))),
        Err(e) => return die(127, &format!("drvpaths: git: {e}")),
    };
    let nonempty = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let cache = match nonempty("DRVPATHS_CACHE") {
        Some(c) => PathBuf::from(c),
        None => match nonempty("XDG_CACHE_HOME") {
            Some(x) => Path::new(&x).join("drvpaths-pure"),
            None => match std::env::var("HOME") {
                Ok(h) => Path::new(&h).join(".cache/drvpaths-pure"),
                Err(_) => return die(1, "drvpaths: HOME: unbound variable"),
            },
        },
    };
    let env = Env {
        cache,
        nix: nonempty("DRVPATHS_NIX").unwrap_or_else(|| "nix".to_string()),
    };
    let load_targets = || -> Result<Targets, Exit> {
        let Some(path) = &targets_arg else {
            return die(2, &format!("drvpaths: --targets is required\n{USAGE}"));
        };
        let text = std::fs::read_to_string(path)
            .or_else(|e| die(2, &format!("drvpaths: cannot read {path}: {e}")))?;
        Targets::parse(&text).or_else(|e| die(2, &format!("drvpaths: {path}: {e}")))
    };

    // the internal step, run under the heavy-evaluation lock: `drvpaths --compute SHA OUT`
    if args.first().map(String::as_str) == Some("--compute") {
        let (Some(sha), Some(out)) = (args.get(1), args.get(2)) else {
            return die(1, "drvpaths: --compute needs SHA and OUT");
        };
        if sha.is_empty() || out.is_empty() {
            return die(1, "drvpaths: --compute needs SHA and OUT");
        }
        let targets = load_targets()?;
        return compute(&env, &targets, &repo, sha, Path::new(out)).or_else(|m| die(1, &m));
    }

    #[derive(PartialEq)]
    enum Mode {
        Text,
        Json,
        Cached,
    }
    let mut mode = Mode::Text;
    match args.first().map(String::as_str) {
        Some("--json") => {
            mode = Mode::Json;
            args.remove(0);
        }
        Some("--cached") => {
            mode = Mode::Cached;
            args.remove(0);
        }
        _ => {}
    }
    let sha = args.first().cloned().unwrap_or_default();
    if sha.len() != 40 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return die(2, USAGE);
    }
    let is_commit = Command::new("git")
        .args(["-C", &repo, "cat-file", "-e", &format!("{sha}^{{commit}}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !is_commit {
        return die(2, &format!("drvpaths: {sha} is not a commit of {repo}"));
    }
    if let Err(e) = std::fs::create_dir_all(&env.cache) {
        return die(
            1,
            &format!("drvpaths: cannot create {}: {e}", env.cache.display()),
        );
    }

    // a record kept for this commit, else: wait for a caller that computes it, else compute it under the heavy-evaluation lock
    let mut rec = env.kept(&sha);
    // the lock file stays open (and locked) until this process ends
    let mut _lock = None;
    if rec.is_none() {
        if mode == Mode::Cached {
            return die(3, &format!("drvpaths: not there: {sha}"));
        }
        if std::env::var("HEAVY_LOCK_HELD")
            .unwrap_or_default()
            .is_empty()
        {
            let path = env.cache.join(format!("{sha}.lock"));
            let f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)
                .or_else(|e| die(1, &format!("drvpaths: {}: {e}", path.display())))?;
            f.lock()
                .or_else(|e| die(1, &format!("drvpaths: flock {}: {e}", path.display())))?;
            _lock = Some(f);
            rec = env.kept(&sha);
        }
        if rec.is_none() {
            // the command that holds the memory lock: DRVPATHS_HEAVY_LOCK, else a `heavy-lock` on PATH; never a guess
            let heavy = match nonempty("DRVPATHS_HEAVY_LOCK") {
                Some(h) => h,
                None if on_path("heavy-lock") => "heavy-lock".to_string(),
                None => {
                    return die(
                        1,
                        "drvpaths: no heavy-lock command: set DRVPATHS_HEAVY_LOCK to it (none named \"heavy-lock\" is on PATH)",
                    );
                }
            };
            let me = std::env::current_exe()
                .or_else(|e| die(1, &format!("drvpaths: cannot find myself: {e}")))?;
            let mut cmd = Command::new(&heavy);
            cmd.arg(me).args(["--repo", &repo]);
            if let Some(t) = &targets_arg {
                cmd.args(["--targets", t]);
            }
            cmd.args(["--compute", &sha])
                .arg(env.cache.join(format!("{sha}.json")));
            match cmd.status() {
                Ok(s) if s.success() => {}
                Ok(s) => return Err(Exit(status_code(s))),
                Err(e) => return die(127, &format!("drvpaths: {heavy}: {e}")),
            }
            rec = env.kept(&sha);
            if rec.is_none() {
                return die(1, &format!("drvpaths: no record for {sha}"));
            }
        }
    }
    let rec = rec.unwrap_or_default();
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let written = match mode {
        Mode::Json | Mode::Cached => {
            let end = rec.iter().rposition(|&b| b != b'\n').map_or(0, |i| i + 1);
            out.write_all(&rec[..end])
                .and_then(|()| out.write_all(b"\n"))
        }
        Mode::Text => match systems_text(&rec) {
            Ok(t) => out.write_all(t.as_bytes()),
            Err(e) => return die(5, &format!("drvpaths: {e}")),
        },
    };
    written.or_else(|e| die(1, &format!("drvpaths: {e}")))
}
