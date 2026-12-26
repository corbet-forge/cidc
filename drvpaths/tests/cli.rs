//! The cases of the old `tools/drvpaths.test.sh` on a synthetic repository and a stub `nix` that counts its evaluations: the record of
//! a commit is computed once and kept; a kept record is believed only for its own sha and nix version; `--cached` never evaluates; two
//! callers of one sha evaluate once; an incomplete evaluation keeps nothing; and the failures of the old script stay failures.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TARGETS: &str = r#"nixos = ["host-a", "host-b", "host-c"]
managed = ["laptop-x"]
homes = ["user@host-a"]
home_apply = '''c: {
  files = c.home.file;
}'''
"#;

struct Fixture {
    dir: PathBuf,
    shas: Vec<String>,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@invalid")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Fixture {
    fn new(name: &str, commits: usize) -> Fixture {
        let dir = std::env::temp_dir().join(format!("drvpaths-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo")).unwrap();
        git(&dir.join("repo"), &["init", "-q"]);
        let mut shas = Vec::new();
        for i in 0..commits {
            git(
                &dir.join("repo"),
                &["commit", "-q", "--allow-empty", "-m", &format!("c{i}")],
            );
            shas.push(git(&dir.join("repo"), &["rev-parse", "HEAD"]));
        }
        fs::write(dir.join("targets.toml"), TARGETS).unwrap();
        // a nix that counts its evaluations (not its --version calls)
        script(
            &dir.join("nix"),
            r#"#!/usr/bin/env bash
if [ "$1" = --version ]; then [ -n "${STUB_NOVERSION:-}" ] || echo "nix (stub) ${STUB_VERSION:-1}"; exit 0; fi
echo x >> "$STUB_CALLS"; echo "evaluation warning: stub" >&2
# the caller's SHELL must not reach the evaluation (printenv: bash sets a SHELL of its own, which is not exported)
! printenv SHELL > /dev/null || exit 1
[ -z "${STUB_SLOW:-}" ] || sleep "$STUB_SLOW"
[ -z "${STUB_BROKEN:-}" ] || exit 1
rev=$(grep -o 'rev=[0-9a-f]*' <<< "$*" | head -n 1); rev=${rev#rev=}
case $* in
  *homeConfigurations*) echo '{"files":{},"activation":["a"],"startup":null}' ;;
  *) echo "\"/nix/store/${rev:0:8}-$(grep -oE 'host-[abc]|laptop-x' <<< "$*" | head -n 1).drv\"" ;;
esac
"#,
        );
        // a heavy-lock that only runs its command and notes that it did
        script(
            &dir.join("heavy-lock"),
            "#!/bin/sh\necho \"$*\" >> \"$HL_CALLS\"\nexec \"$@\"\n",
        );
        Fixture { dir, shas }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_drvpaths"));
        c.arg("--repo")
            .arg(self.dir.join("repo"))
            .arg("--targets")
            .arg(self.dir.join("targets.toml"))
            .args(args);
        c.env("DRVPATHS_NIX", self.dir.join("nix"))
            .env("DRVPATHS_CACHE", self.dir.join("cache"))
            .env("DRVPATHS_HEAVY_LOCK", self.dir.join("heavy-lock"))
            .env("STUB_CALLS", self.dir.join("calls"))
            .env("HL_CALLS", self.dir.join("hl-calls"))
            .env("SHELL", "/bin/a-callers-shell")
            .env_remove("HEAVY_LOCK_HELD")
            .env_remove("STUB_VERSION")
            .env_remove("STUB_BROKEN")
            .env_remove("STUB_SLOW");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.dir.join("calls")).map_or(0, |t| t.lines().count())
    }

    fn cache(&self, name: &str) -> PathBuf {
        self.dir.join("cache").join(name)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Per record: 3 NixOS + 1 managed + 1 home evaluations.
const PER_RECORD: usize = 5;

#[test]
fn the_record_is_computed_once_and_kept() {
    let f = Fixture::new("once", 1);
    let a = &f.shas[0];
    let o = f.run(&["--cached", a]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&o.stderr),
        format!("drvpaths: not there: {a}\n")
    );
    assert_eq!(f.calls(), 0);

    let o = f.run(&[a]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let out = text(&o);
    assert_eq!(out.lines().count(), 4);
    assert!(
        out.lines()
            .any(|l| l == format!("host-a /nix/store/{}-host-a.drv", &a[..8])),
        "{out}"
    );
    assert_eq!(f.calls(), PER_RECORD);

    assert_eq!(text(&f.run(&[a])), out, "the second call prints the same");
    assert_eq!(f.calls(), PER_RECORD, "the second call evaluated again");

    let json: serde_json::Value = serde_json::from_str(&text(&f.run(&["--cached", a]))).unwrap();
    assert_eq!(json["sha"], a.as_str());
    assert_eq!(json["systems"].as_object().unwrap().len(), 4);
    assert_eq!(json["homes"].as_object().unwrap().len(), 1);
    assert_eq!(f.calls(), PER_RECORD);
    // the order of the targets file is the order of the record
    let keys: Vec<&String> = json["systems"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["host-a", "host-b", "host-c", "laptop-x"]);
}

#[test]
fn the_record_is_what_the_shell_printed() {
    let f = Fixture::new("bytes", 1);
    let a = &f.shas[0];
    f.run(&[a]);
    let bytes = fs::read_to_string(f.cache(&format!("{a}.json"))).unwrap();
    // key order, no spaces, the newline of each nix value, a trailing newline
    let v = |n: &str| format!("\"/nix/store/{}-{n}.drv\"\n", &a[..8]);
    let expected = format!(
        "{{\"sha\":\"{a}\",\"nix\":\"nix (stub) 1\",\"systems\":{{\"host-a\":{}\
         ,\"host-b\":{},\"host-c\":{},\"laptop-x\":{}\
         }},\"homes\":{{\"user@host-a\":{{\"files\":{{}},\"activation\":[\"a\"],\"startup\":null}}\n\
         }}}}\n",
        v("host-a"),
        v("host-b"),
        v("host-c"),
        v("laptop-x")
    );
    assert_eq!(bytes, expected);
    assert_eq!(
        fs::metadata(f.cache(&format!("{a}.json")))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let log = fs::read_to_string(f.cache(&format!("{a}.json.log"))).unwrap();
    assert_eq!(
        log.lines().count(),
        PER_RECORD,
        "the messages of every evaluation"
    );
}

#[test]
fn a_kept_record_is_believed_only_for_its_sha_and_nix_version() {
    let f = Fixture::new("believed", 2);
    let (a, b) = (&f.shas[0], &f.shas[1]);
    f.run(&[a]);
    let n = f.calls();
    // a record copied to another sha's name is not believed
    fs::copy(f.cache(&format!("{a}.json")), f.cache(&format!("{b}.json"))).unwrap();
    let out = text(&f.run(&[b]));
    assert!(out.contains(&format!("{}-host-a", &b[..8])), "{out}");
    assert_eq!(f.calls(), n + PER_RECORD);
    // another nix version is evaluated afresh
    f.cmd(&[a]).env("STUB_VERSION", "2").output().unwrap();
    assert_eq!(f.calls(), n + 2 * PER_RECORD);
    let o = f.run(&["--cached", a]);
    assert_eq!(
        o.status.code(),
        Some(3),
        "the record of version 2 is not the one of version 1"
    );
}

#[test]
fn two_callers_of_one_sha_evaluate_once() {
    let f = Fixture::new("single-flight", 1);
    let a = &f.shas[0];
    let mut first = f
        .cmd(&[a])
        .env("STUB_SLOW", "0.2")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let second = f.cmd(&[a]).env("STUB_SLOW", "0.2").output().unwrap();
    let first = {
        let mut out = Vec::new();
        use std::io::Read;
        first.stdout.take().unwrap().read_to_end(&mut out).unwrap();
        first.wait().unwrap();
        out
    };
    assert_eq!(
        f.calls(),
        PER_RECORD,
        "two callers evaluated {} times",
        f.calls()
    );
    assert_eq!(first, second.stdout);
    assert_eq!(second.status.code(), Some(0));
}

#[test]
fn a_caller_under_the_heavy_lock_does_not_wait_for_the_sha_lock() {
    let f = Fixture::new("held", 1);
    let a = &f.shas[0];
    let o = f.cmd(&[a]).env("HEAVY_LOCK_HELD", "1").output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(
        !f.cache(&format!("{a}.lock")).exists(),
        "no lock file is taken under a heavy-lock holder"
    );
    // the evaluation runs under the heavy lock: the tool names itself with --compute
    let hl = fs::read_to_string(f.dir.join("hl-calls")).unwrap();
    assert!(
        hl.contains(&format!(
            "--compute {a} {}",
            f.cache(&format!("{a}.json")).display()
        )),
        "{hl}"
    );
}

#[test]
fn a_failed_evaluation_keeps_nothing() {
    let f = Fixture::new("broken", 1);
    let a = &f.shas[0];
    let o = f.cmd(&[a]).env("STUB_BROKEN", "1").output().unwrap();
    assert_ne!(o.status.code(), Some(0));
    assert!(!f.cache(&format!("{a}.json")).exists());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains(&format!(
            "drvpaths: the evaluation of {a} gave no complete record"
        )),
        "{err}"
    );
    let leftovers: Vec<String> = fs::read_dir(f.dir.join("cache"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        leftovers
            .iter()
            .all(|n| n.ends_with(".lock") || n.ends_with(".log")),
        "{leftovers:?}"
    );
}

#[test]
fn nix_that_prints_no_version_gives_no_record() {
    let f = Fixture::new("noversion", 1);
    let o = f
        .cmd(&[&f.shas[0]])
        .env("STUB_NOVERSION", "1")
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(!f.cache(&format!("{}.json", f.shas[0])).exists());
}

#[test]
fn bad_arguments_are_refused() {
    let f = Fixture::new("usage", 1);
    let a = &f.shas[0];
    let code = |args: &[&str]| f.run(args).status.code();
    assert_eq!(code(&[&a[..12]]), Some(2), "a short sha");
    assert_eq!(
        code(&["0000000000000000000000000000000000000000"]),
        Some(2),
        "an unknown commit"
    );
    assert_eq!(code(&[]), Some(2), "no sha");
    assert_eq!(code(&["--json"]), Some(2), "a mode without a sha");
    assert_eq!(code(&["--json", "--cached", a]), Some(2), "two modes");
    assert_eq!(code(&["--bogus"]), Some(2));
    assert_eq!(code(&[&a.to_uppercase()]), Some(2), "upper case");
    assert_eq!(f.calls(), 0);
}

#[test]
fn compute_needs_its_arguments() {
    let f = Fixture::new("compute", 1);
    assert_eq!(f.run(&["--compute"]).status.code(), Some(1));
    assert_eq!(f.run(&["--compute", &f.shas[0]]).status.code(), Some(1));
    assert_eq!(f.calls(), 0);
}

#[test]
fn the_targets_file_is_checked() {
    let f = Fixture::new("targets", 1);
    let a = &f.shas[0];
    fs::write(
        f.dir.join("targets.toml"),
        "nixos = [\"host-a\"]\nbogus = 1\n",
    )
    .unwrap();
    assert_eq!(f.run(&[a]).status.code(), Some(2), "an unknown key");
    fs::write(
        f.dir.join("targets.toml"),
        "nixos = [\"host-a\"]\nhomes = [\"u@h\"]\n",
    )
    .unwrap();
    assert_eq!(
        f.run(&[a]).status.code(),
        Some(2),
        "homes without home_apply"
    );
    // the number of systems defaults to the NixOS and managed names, and can be declared
    fs::write(
        f.dir.join("targets.toml"),
        "nixos = [\"host-a\"]\nmanaged = [\"laptop-x\"]\nexpected_systems = 3\n",
    )
    .unwrap();
    assert_eq!(
        f.run(&[a]).status.code(),
        Some(1),
        "an incomplete record is refused"
    );
    fs::write(
        f.dir.join("targets.toml"),
        "nixos = [\"host-a\"]\nmanaged = [\"laptop-x\"]\n",
    )
    .unwrap();
    assert_eq!(f.run(&[a]).status.code(), Some(0));
    // a kept record is answered without the targets file
    fs::remove_file(f.dir.join("targets.toml")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_drvpaths"));
    c.arg("--repo")
        .arg(f.dir.join("repo"))
        .arg(a)
        .env("DRVPATHS_NIX", f.dir.join("nix"))
        .env("DRVPATHS_CACHE", f.dir.join("cache"));
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(text(&o).lines().count(), 2);
}

#[test]
fn a_cache_directory_comes_from_the_environment() {
    let f = Fixture::new("xdg", 1);
    let mut c = f.cmd(&[&f.shas[0]]);
    c.env_remove("DRVPATHS_CACHE")
        .env("XDG_CACHE_HOME", f.dir.join("xdg"));
    assert_eq!(c.output().unwrap().status.code(), Some(0));
    assert!(
        f.dir
            .join("xdg/drvpaths-pure")
            .join(format!("{}.json", f.shas[0]))
            .exists()
    );
}

#[test]
fn without_a_heavy_lock_command_it_says_which_variable_to_set() {
    let f = Fixture::new("nolock", 1);
    let a = &f.shas[0];
    // a PATH with git and nothing else: no `heavy-lock`, no variable
    let bin = f.dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let git = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    std::os::unix::fs::symlink(git.trim(), bin.join("git")).unwrap();
    let o = f
        .cmd(&[a])
        .env_remove("DRVPATHS_HEAVY_LOCK")
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("DRVPATHS_HEAVY_LOCK"), "{err}");
    assert_eq!(f.calls(), 0, "nothing was evaluated");
    assert!(!f.cache(&format!("{a}.json")).exists());
    // an empty variable is no command either
    let o = f
        .cmd(&[a])
        .env("DRVPATHS_HEAVY_LOCK", "")
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    // a `heavy-lock` on PATH is found
    fs::copy(f.dir.join("heavy-lock"), bin.join("heavy-lock")).unwrap();
    fs::set_permissions(bin.join("heavy-lock"), fs::Permissions::from_mode(0o755)).unwrap();
    let o = f
        .cmd(&[a])
        .env_remove("DRVPATHS_HEAVY_LOCK")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn the_production_shape_runs_the_lock_by_a_path_and_names_itself_drvpaths() {
    // the consumer sets DRVPATHS_HEAVY_LOCK="$here/../../tools/heavy-lock": a path with `..`, called from another directory;
    // heavy-lock classes the command by the program's name, which must stay `drvpaths`
    let f = Fixture::new("production", 1);
    let a = &f.shas[0];
    fs::create_dir_all(f.dir.join("tools")).unwrap();
    fs::create_dir_all(f.dir.join("scripts/p9")).unwrap();
    fs::rename(f.dir.join("heavy-lock"), f.dir.join("tools/heavy-lock")).unwrap();
    let lock = f.dir.join("scripts/p9/../../tools/heavy-lock");
    let o = f
        .cmd(&[a])
        .env("DRVPATHS_HEAVY_LOCK", &lock)
        .current_dir(f.dir.join("scripts"))
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let hl = fs::read_to_string(f.dir.join("hl-calls")).unwrap();
    let words: Vec<&str> = hl.split_whitespace().collect();
    assert!(words[0].ends_with("/drvpaths"), "{hl}");
    assert_eq!(
        &words[words.len() - 3..words.len() - 1],
        ["--compute", a.as_str()],
        "{hl}"
    );
}
