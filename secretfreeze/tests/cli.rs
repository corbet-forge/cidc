//! Every case of `check-secret-freeze.test.sh`, on throwaway repositories, plus `--help`,
//! unknown flag (exit 2), `--list`, `--generated-prefix` and a missing list file.
//!
//! Each synthetic repository is built exactly as the shell test builds it (same tracked files,
//! staged with `git add`), then the binary is run and the exit code and stdout/stderr lines
//! are asserted exactly.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LIST: &str = "secret-freeze-grandfathered.txt";

struct Repo {
    dir: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let dir =
            std::env::temp_dir().join(format!("secretfreeze-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Repo { dir }
    }
    fn write(&self, rel: &str, content: &str) {
        let p = self.dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
    fn git(&self, args: &[&str]) {
        let st = Command::new("git")
            .current_dir(&self.dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    }
    fn init(&self) {
        self.git(&["init", "-q"]);
        self.git(&["add", "-A"]);
    }
    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }
    fn run_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_secretfreeze"));
        cmd.env_remove("SECRET_FREEZE_LIST")
            .env_remove("SECRET_FREEZE_GENERATED_PREFIX")
            .env_remove("SECRET_FREEZE_BASE")
            .env_remove("CCID_PUSH_BEFORE")
            .env_remove("CCID_INFRA_LOCAL_BASE");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.args(args).arg(&self.dir);
        cmd.output().unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
fn code(o: &Output) -> Option<i32> {
    o.status.code()
}

fn sealed_yaml() -> String {
    "apiVersion: bitnami.com/v1alpha1\nkind: SealedSecret\nmetadata: {name: x}\n".to_string()
}

/// `repo <name> <list lines> [<path> <content>]...` as in the shell test.
fn repo(name: &str, list_lines: &str, files: &[(&str, &str)]) -> Repo {
    let r = Repo::new(name);
    r.write(LIST, &format!("# header\n{list_lines}"));
    for (p, c) in files {
        r.write(p, &format!("{c}\n"));
    }
    r.init();
    r
}

#[test]
fn listed_files_pass_and_rules_file_is_not_a_store() {
    let r = repo(
        "listed",
        "a/x.sops.yaml\nb/s.yaml\n",
        &[
            ("a/x.sops.yaml", "sops: {}"),
            ("b/s.yaml", &sealed_yaml()),
            (".sops.yaml", "creation_rules: []"),
        ],
    );
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(0), "stdout={} stderr={}", out(&o), err(&o));
    assert_eq!(
        out(&o),
        "check-secret-freeze: ok (2 grandfathered secret store files, none new)\n"
    );
    assert!(err(&o).is_empty());
}

#[test]
fn new_sops_yaml_fails() {
    let r = repo("new-sops", "", &[("a/x.sops.yaml", "sops: {}")]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert_eq!(
        err(&o),
        "check-secret-freeze: a/x.sops.yaml: a new secret store file (the stores are frozen: the value goes into the secrets repository, Kubernetes reads it through OpenBao)\n"
    );
}

#[test]
fn new_sops_yml_fails() {
    let r = repo("new-sops-yml", "", &[("a/x.sops.yml", "sops: {}")]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("a/x.sops.yml: a new secret store file"));
}

#[test]
fn new_enc_fails() {
    let r = repo("new-enc", "", &[("secrets/k.enc", "blob")]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("secrets/k.enc: a new secret store file"));
}

#[test]
fn new_enc_yaml_fails() {
    let r = repo("new-enc-yaml", "", &[("secrets/k.enc.yaml", "blob")]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("secrets/k.enc.yaml: a new secret store file"));
}

#[test]
fn new_sealed_secret_fails() {
    let r = repo("new-sealed", "", &[("b/s.yaml", &sealed_yaml())]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("b/s.yaml: a new secret store file"));
}

#[test]
fn new_sealed_secret_list_item_fails() {
    let r = repo(
        "new-sealed-list-item",
        "",
        &[("b/l.yaml", "items:\n  - kind: SealedSecret\n")],
    );
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("b/l.yaml: a new secret store file"));
}

#[test]
fn new_sealed_secret_json_fails() {
    let r = repo(
        "new-sealed-json",
        "",
        &[("b/s.json", "{\"kind\": \"SealedSecret\"}")],
    );
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("b/s.json: a new secret store file"));
}

#[test]
fn rules_files_only_pass() {
    let r = repo(
        "rules-file-only",
        "",
        &[
            (".sops.yaml", "creation_rules: []"),
            ("a/.sops.yaml", "creation_rules: []"),
        ],
    );
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert_eq!(
        out(&o),
        "check-secret-freeze: ok (0 grandfathered secret store files, none new)\n"
    );
}

#[test]
fn plain_secret_passes() {
    let r = repo("plain-secret", "", &[("b/p.yaml", "kind: Secret")]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
}

#[test]
fn stale_entry_fails() {
    let r = repo("stale", "a/gone.sops.yaml\n", &[]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert_eq!(
        err(&o),
        "check-secret-freeze: a/gone.sops.yaml is in secret-freeze-grandfathered.txt but no longer a secret store file: remove its line\n"
    );
}

#[test]
fn stale_generated_entry_only_warns() {
    let r = repo("stale-generated", "generated/x/s.yaml\n", &[]);
    let o = r.run(&["--generated-prefix", "^generated/"]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert_eq!(
        out(&o),
        "check-secret-freeze: warning: generated/x/s.yaml is in secret-freeze-grandfathered.txt but no longer a secret store file (generated tree): remove its line\ncheck-secret-freeze: ok (0 grandfathered secret store files, none new)\n"
    );
    assert!(err(&o).is_empty());
}

#[test]
fn stale_generated_without_prefix_fails() {
    let r = repo("stale-generated-plain", "generated/x/s.yaml\n", &[]);
    let o = r.run(&[]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("generated/x/s.yaml is in secret-freeze-grandfathered.txt"));
}

#[test]
fn generated_prefix_via_environment() {
    let r = repo("stale-generated-env", "generated/x/s.yaml\n", &[]);
    let o = r.run_env(&[], &[("SECRET_FREEZE_GENERATED_PREFIX", "^generated/")]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert!(out(&o).contains("warning: generated/x/s.yaml"));
}

#[test]
fn custom_list_path_passes_and_fails() {
    let r = Repo::new("custom-list");
    r.write(
        "configs/iam/secret-freeze-grandfathered.txt",
        "# header\na/x.sops.yaml\n",
    );
    r.write("a/x.sops.yaml", "sops: {}\n");
    r.init();
    let o = r.run(&["--list", "configs/iam/secret-freeze-grandfathered.txt"]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert_eq!(
        out(&o),
        "check-secret-freeze: ok (1 grandfathered secret store files, none new)\n"
    );
    let o = r.run_env(
        &["--list", "configs/iam/secret-freeze-grandfathered.txt"],
        &[("SECRET_FREEZE_LIST", "ignored.txt")],
    );
    assert_eq!(code(&o), Some(0));
}

#[test]
fn custom_list_env_var() {
    let r = Repo::new("custom-list-env");
    r.write("my/list.txt", "# header\na/x.sops.yaml\n");
    r.write("a/x.sops.yaml", "sops: {}\n");
    r.init();
    let o = r.run_env(&[], &[("SECRET_FREEZE_LIST", "my/list.txt")]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
}

#[test]
fn missing_list_file_exits_1() {
    let r = Repo::new("missing-list");
    r.write("a/x.sops.yaml", "sops: {}\n");
    r.init();
    let o = r.run(&["--list", "configs/iam/secret-freeze-grandfathered.txt"]);
    assert_eq!(code(&o), Some(1));
    assert_eq!(
        err(&o),
        "check-secret-freeze: the list configs/iam/secret-freeze-grandfathered.txt is missing\n"
    );
    assert!(out(&o).is_empty());
}

fn ratchet_repo(name: &str) -> (Repo, String) {
    let r = repo(name, "a/x.sops.yaml\n", &[("a/x.sops.yaml", "sops: {}")]);
    r.git(&["commit", "-qm", "base"]);
    let base = {
        let o = Command::new("git")
            .current_dir(&r.dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    (r, base)
}

#[test]
fn ratchet_growth_fails_with_base_env_and_flag() {
    let (r, base) = ratchet_repo("ratchet-grow");
    r.write(LIST, "# header\na/x.sops.yaml\nb/y.sops.yaml\n");
    r.write("b/y.sops.yaml", "sops: {}\n");
    r.git(&["add", "-A"]);

    let o = r.run(&[]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));

    let o = r.run_env(&[], &[("SECRET_FREEZE_BASE", &base)]);
    assert_eq!(code(&o), Some(1));
    assert_eq!(
        err(&o),
        format!(
            "check-secret-freeze: b/y.sops.yaml: added to {LIST} since {base} (the list only shrinks)\n"
        )
    );

    let o = r.run(&["--base", &base]);
    assert_eq!(code(&o), Some(1));
    assert!(err(&o).contains("added to secret-freeze-grandfathered.txt since"));
}

#[test]
fn ratchet_shrink_passes() {
    let (r, base) = ratchet_repo("ratchet-shrink");
    r.git(&["rm", "-qf", "a/x.sops.yaml"]);
    r.write(LIST, "# header\n");
    r.git(&["add", "-A"]);
    let o = r.run_env(&[], &[("SECRET_FREEZE_BASE", &base)]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
}

#[test]
fn ratchet_missing_base_is_a_note() {
    let (r, _base) = ratchet_repo("ratchet-missing-base");
    r.git(&["rm", "-qf", "a/x.sops.yaml"]);
    r.write(LIST, "# header\n");
    r.git(&["add", "-A"]);
    let missing = "1234567890abcdef1234567890abcdef12345678";
    let o = r.run_env(&[], &[("SECRET_FREEZE_BASE", missing)]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert!(out(&o).contains(&format!(
        "check-secret-freeze: note: the base {missing} is not in this clone: the list is not compared with it\n"
    )));
}

#[test]
fn ratchet_zero_base_is_ignored() {
    let (r, _base) = ratchet_repo("ratchet-zero-base");
    r.git(&["rm", "-qf", "a/x.sops.yaml"]);
    r.write(LIST, "# header\n");
    r.git(&["add", "-A"]);
    let o = r.run_env(
        &[],
        &[(
            "SECRET_FREEZE_BASE",
            "0000000000000000000000000000000000000000",
        )],
    );
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert!(!out(&o).contains("note:"));
}

#[test]
fn ratchet_list_absent_at_base_is_a_note() {
    let r = Repo::new("ratchet-no-list-base");
    r.write("a/x.sops.yaml", "sops: {}\n");
    r.init();
    r.git(&["commit", "-qm", "base"]);
    let base = {
        let o = Command::new("git")
            .current_dir(&r.dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    r.write(LIST, "# header\na/x.sops.yaml\n");
    r.git(&["add", "-A"]);
    let o = r.run_env(&[], &[("SECRET_FREEZE_BASE", &base)]);
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
    assert!(out(&o).contains(&format!(
        "check-secret-freeze: note: {LIST} does not exist at {base}: the list is not compared with it\n"
    )));
}

#[test]
fn help_exits_0() {
    for flag in ["--help", "-h"] {
        let o = Command::new(env!("CARGO_BIN_EXE_secretfreeze"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(code(&o), Some(0), "{flag}");
        assert!(out(&o).contains("Usage: secretfreeze"));
        assert!(err(&o).is_empty());
    }
}

#[test]
fn unknown_flag_exits_2_and_names_it() {
    let o = Command::new(env!("CARGO_BIN_EXE_secretfreeze"))
        .arg("--frobnicate")
        .output()
        .unwrap();
    assert_eq!(code(&o), Some(2));
    assert_eq!(
        err(&o),
        "check-secret-freeze: unknown argument '--frobnicate'\n"
    );
    let o = Command::new(env!("CARGO_BIN_EXE_secretfreeze"))
        .arg("-x")
        .output()
        .unwrap();
    assert_eq!(code(&o), Some(2));
    assert_eq!(err(&o), "check-secret-freeze: unknown argument '-x'\n");
}

#[test]
fn equals_forms_are_accepted() {
    let r = repo("equals", "", &[("a/x.sops.yaml", "sops: {}")]);
    let o = r.run(&["--list=secret-freeze-grandfathered.txt"]);
    assert_eq!(code(&o), Some(1));
    let o = r.run(&["--generated-prefix=^generated/"]);
    assert_eq!(code(&o), Some(1));
}

#[test]
fn missing_flag_value_exits_2() {
    for flag in ["--list", "--generated-prefix", "--base"] {
        let o = Command::new(env!("CARGO_BIN_EXE_secretfreeze"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(code(&o), Some(2), "{flag}");
        assert_eq!(
            err(&o),
            format!("check-secret-freeze: {flag} requires a value\n")
        );
    }
}

#[test]
fn default_root_is_the_toplevel_of_the_current_repository() {
    let r = repo(
        "default-root",
        "a/x.sops.yaml\n",
        &[("a/x.sops.yaml", "sops: {}")],
    );
    let o = Command::new(env!("CARGO_BIN_EXE_secretfreeze"))
        .current_dir(&r.dir)
        .output()
        .unwrap();
    assert_eq!(code(&o), Some(0), "{} {}", out(&o), err(&o));
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn the_test_helper_paths_exist() {
    // Keeps the `path_str` helper honest (and the import used) without a schema dependency.
    assert!(!path_str(Path::new(".")).is_empty());
}
