//! `secretfreeze [--list PATH] [--generated-prefix REGEX] [--base REV] [REPO]`: see the library.
//!
//! Exit 0: no new secret store file, no stale entry, no list growth since the base. Exit 1:
//! the check failed (a new secret store file, a stale entry, a grown list, a missing list).
//! Exit 2: unknown argument. Every stdout/stderr line and exit code matches
//! `check-secret-freeze.sh` byte-for-byte, including the `check-secret-freeze: ` prefix.

use secretfreeze::{
    diff_b_minus_a, diff_minus, ere_search, git_exists, git_show, git_toplevel,
    is_secret_store_name, parse_list_bytes, sealed_secret_files, tracked_files,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str =
    "Usage: secretfreeze [--list PATH] [--generated-prefix REGEX] [--base REV] [repository-root]

Fail if a new secret store file (*.enc, *.enc.<ext>, *.sops.yaml / *.sops.yml other than the rules
file itself, or a file holding a SealedSecret) is tracked, if a grandfathered entry is stale, or
if the grandfather list gained a line since the base commit. The list only shrinks.

Options:
  --list PATH                Grandfather list, one path per line (default:
                             SECRET_FREEZE_LIST, else secret-freeze-grandfathered.txt
                             relative to the repository root).
  --generated-prefix REGEX   Extended regex for generated-tree paths whose stale entries only
                             warn (default: SECRET_FREEZE_GENERATED_PREFIX, else empty, so
                             stale entries always fail).
  --base REV                 Commit to compare the grandfather list against (default:
                             SECRET_FREEZE_BASE, then CCID_PUSH_BEFORE, then
                             CCID_INFRA_LOCAL_BASE; an all-zero revision is ignored).
  --help, -h                 Print this usage and exit 0.

Exit codes: 0 = ok, 1 = check failed, 2 = unknown argument.
";

struct Exit(u8);

fn die<T>(code: u8, msg: &str) -> Result<T, Exit> {
    eprint!("{msg}");
    Err(Exit(code))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(Exit(code)) => ExitCode::from(code),
    }
}

fn env_or_empty(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn run() -> Result<u8, Exit> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0usize;
    let mut list_arg: Option<String> = None;
    let mut generated_arg: Option<String> = None;
    let mut cli_base: Option<String> = None;
    while i < argv.len() {
        let a = &argv[i];
        match a.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(0);
            }
            "--list" => {
                if i + 1 >= argv.len() {
                    return die(2, "check-secret-freeze: --list requires a value\n");
                }
                list_arg = Some(argv[i + 1].clone());
                i += 2;
            }
            "--generated-prefix" => {
                if i + 1 >= argv.len() {
                    return die(
                        2,
                        "check-secret-freeze: --generated-prefix requires a value\n",
                    );
                }
                generated_arg = Some(argv[i + 1].clone());
                i += 2;
            }
            "--base" => {
                if i + 1 >= argv.len() {
                    return die(2, "check-secret-freeze: --base requires a value\n");
                }
                cli_base = Some(argv[i + 1].clone());
                i += 2;
            }
            _ if a.starts_with("--list=") => {
                list_arg = Some(a["--list=".len()..].to_string());
                i += 1;
            }
            _ if a.starts_with("--generated-prefix=") => {
                generated_arg = Some(a["--generated-prefix=".len()..].to_string());
                i += 1;
            }
            _ if a.starts_with("--base=") => {
                cli_base = Some(a["--base=".len()..].to_string());
                i += 1;
            }
            _ if a.starts_with('-') => {
                return die(2, &format!("check-secret-freeze: unknown argument '{a}'\n"));
            }
            _ => break,
        }
    }
    let root_arg: Option<String> = argv.get(i).cloned();

    // Repository root: the argument, else `git rev-parse --show-toplevel` in the current
    // directory. A failure there is the git exit (the shell dies with it under `set -e`).
    let root: PathBuf = match root_arg {
        Some(r) => PathBuf::from(r),
        None => match git_toplevel(Path::new(".")) {
            Ok(p) => p,
            Err(code) => return Err(Exit(code as u8)),
        },
    };
    let root = root.as_path();

    let list = match &list_arg {
        Some(v) if !v.is_empty() => v.clone(),
        _ => {
            let v = env_or_empty("SECRET_FREEZE_LIST");
            if v.is_empty() {
                "secret-freeze-grandfathered.txt".to_string()
            } else {
                v
            }
        }
    };
    let generated = match &generated_arg {
        Some(v) if !v.is_empty() => v.clone(),
        _ => env_or_empty("SECRET_FREEZE_GENERATED_PREFIX"),
    };

    // The list must exist (relative to the repository root). The shell tests `[ -f "$list" ]`
    // before any git call, so a missing list exits 1 even in a non-repository.
    let list_path = root.join(&list);
    if !list_path.is_file() {
        return die(
            1,
            &format!("check-secret-freeze: the list {list} is missing\n"),
        );
    }
    let list_bytes = match std::fs::read(&list_path) {
        Ok(b) => b,
        Err(_) => {
            // Raced removal / unreadable: the shell's `sed` on the missing file fails the
            // pipeline under `set -e` after the note above has passed; exit 1 is the nearest
            // matching outcome (the missing-list line itself was printed above only in the
            // `[ -f ]` check).
            return die(
                1,
                &format!("check-secret-freeze: the list {list} is missing\n"),
            );
        }
    };
    let listed: BTreeSet<String> = parse_list_bytes(&list_bytes);

    // The current secret store files: `git ls-files -z` names, then the `git grep` sealed set.
    let tracked = match tracked_files(root) {
        Ok(t) => t,
        Err(code) => return Err(Exit(code as u8)),
    };
    let mut now: BTreeSet<String> = BTreeSet::new();
    for f in &tracked {
        if is_secret_store_name(f) {
            now.insert(f.clone());
        }
    }
    let sealed = match sealed_secret_files(root) {
        Ok(s) => s,
        Err(code) => return Err(Exit(code as u8)),
    };
    now.extend(sealed);

    let mut bad = false;

    for f in diff_minus(&now, &listed) {
        eprintln!(
            "check-secret-freeze: {f}: a new secret store file (the stores are frozen: the value goes into the secrets repository, Kubernetes reads it through OpenBao)"
        );
        bad = true;
    }

    for f in diff_b_minus_a(&now, &listed) {
        if !generated.is_empty() && ere_search(&generated, &f) {
            println!(
                "check-secret-freeze: warning: {f} is in {list} but no longer a secret store file (generated tree): remove its line"
            );
        } else {
            eprintln!(
                "check-secret-freeze: {f} is in {list} but no longer a secret store file: remove its line"
            );
            bad = true;
        }
    }

    // Base revision: command line, else SECRET_FREEZE_BASE, else CCID_PUSH_BEFORE, else
    // CCID_INFRA_LOCAL_BASE. An all-zero revision is ignored (a new branch names none).
    let mut base: String = match &cli_base {
        Some(v) if !v.is_empty() => v.clone(),
        _ => {
            let v = env_or_empty("SECRET_FREEZE_BASE");
            if !v.is_empty() {
                v
            } else {
                let v = env_or_empty("CCID_PUSH_BEFORE");
                if !v.is_empty() {
                    v
                } else {
                    env_or_empty("CCID_INFRA_LOCAL_BASE")
                }
            }
        }
    };
    if !base.is_empty() && base.chars().all(|c| c == '0') {
        base.clear();
    }
    if !base.is_empty() {
        if !git_exists(root, &format!("{base}^{{commit}}")) {
            println!(
                "check-secret-freeze: note: the base {base} is not in this clone: the list is not compared with it"
            );
        } else if git_exists(root, &format!("{base}:{list}")) {
            match git_show(root, &format!("{base}:{list}")) {
                Some(bytes) => {
                    let at_base = parse_list_bytes(&bytes);
                    for f in diff_minus(&listed, &at_base) {
                        eprintln!(
                            "check-secret-freeze: {f}: added to {list} since {base} (the list only shrinks)"
                        );
                        bad = true;
                    }
                }
                None => {
                    println!(
                        "check-secret-freeze: note: {list} does not exist at {base}: the list is not compared with it"
                    );
                }
            }
        } else {
            println!(
                "check-secret-freeze: note: {list} does not exist at {base}: the list is not compared with it"
            );
        }
    }

    if bad {
        return Ok(1);
    }
    println!(
        "check-secret-freeze: ok ({} grandfathered secret store files, none new)",
        now.len()
    );
    Ok(0)
}
