//! A job evaluates a flake's inventory once: a later step of the same work takes the names from the record, and only while the tree, the lock file, Nix, the system
//! and the arguments are the ones they were listed with.
use crate::Cleared;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

struct World {
    _temp: TempDir,
    base: std::path::PathBuf,
    root: std::path::PathBuf,
    path: String,
}

impl World {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (root, bin) = (base.join("repo"), base.join("bin"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&bin).unwrap();
        crate::write_program(
            &bin.join("nix"),
            format!(
                "#!/bin/sh\nB='{}'\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*attrNames*|*drvPath*) echo eval >>\"$B/log\"; [ -f \"$B/broken\" ] && {{ echo 'error: undefined variable' >&2; exit 1; }}; case \"$*\" in *drvPath*) cat \"$B/drvs\" ;; *) cat \"$B/names\" ;; esac ;;\n'flake check'*) echo check >>\"$B/log\" ;;\n*) cat \"$B/version\" ;;\nesac\n",
                base.display()
            ),
        );
        fs::create_dir_all(base.join("gate")).unwrap();
        fs::write(base.join("names"), "[\"a\",\"b\"]\n").unwrap();
        fs::write(base.join("version"), "nix 2.0\n").unwrap();
        fs::write(
            base.join("drvs"),
            "{\"a\":\"/nix/store/x-a.drv\",\"b\":\"/nix/store/x-b.drv\"}\n",
        )
        .unwrap();
        fs::write(
            root.join("ccid.toml"),
            "schema=1\nproject='once'\n[checks.native]\nkind='nix'\nmode='native'\n[checks.list]\nkind='nix'\nmode='list'\n",
        )
        .unwrap();
        fs::write(root.join("flake.nix"), "{ outputs = _: {}; }\n").unwrap();
        fs::write(root.join("flake.lock"), "{}\n").unwrap();
        fs::write(root.join(".gitignore"), ".ccid/\n").unwrap();
        git(&root, &["init", "-q"]);
        commit(&root);
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        Self {
            _temp: temp,
            base,
            root,
            path,
        }
    }

    /// One step of a job: its own `ccid` process.
    fn step(&self, check: &str) -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_ccid"))
            .args([
                "check",
                "--repo",
                ".",
                "--manifest",
                "ccid.toml",
                "--check",
                check,
            ])
            .current_dir(&self.root)
            .cleared()
            .env("CIDA_ADMIT_SHARED_DIR", self.base.join("gate"))
            .env("CIDA_ADMIT_STATE", self.base.join("gate"))
            .env("PATH", &self.path)
            .env("HOME", &self.base)
            .env("CI", "true")
            .env("CCID_HEAVY_LOCK", self.base.join("heavy-eval.lock"))
            .env("CI_REPOSITORY_URL", "https://example.invalid/checks/once")
            .env("CI_CACHE_ROOT", self.base.join("targets"))
            .env("CARGO_TARGET_DIR", self.base.join("targets"))
            .env_remove("CI_TIMEOUT")
            .env("CI_JOBS", "1")
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), said)
    }

    /// What was evaluated and checked since the last call.
    fn log(&self) -> Vec<String> {
        let log = self.base.join("log");
        let lines = fs::read_to_string(&log).unwrap_or_default();
        let _ = fs::remove_file(log);
        lines.lines().map(str::to_owned).collect()
    }
}

fn git(root: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false"
        ])
        .args(args)
        .current_dir(root)
        .status()
        .unwrap()
        .success());
}

fn commit(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "change", "--allow-empty"]);
}

/// The names the last `nix-inventory` event of a step carries.
fn listed(said: &str) -> String {
    let line = said
        .lines()
        .rfind(|line| line.contains("\"event\":\"nix-inventory\""))
        .unwrap_or_else(|| panic!("no inventory in {said}"));
    let event: serde_json::Value = serde_json::from_str(line).unwrap();
    event["checks"].to_string()
}

const AGAIN: &str = "\"event\":\"nix-inventory-evaluated-again\"";

#[test]
fn a_later_step_of_the_same_tree_lists_the_same_names_without_evaluating() {
    let world = World::new();
    let (passed, native) = world.step("native");
    assert!(passed, "{native}");
    assert_eq!(world.log(), ["eval", "check"]);
    let (passed, list) = world.step("list");
    assert!(passed, "{list}");
    assert_eq!(world.log(), [] as [&str; 0], "{list}");
    assert_eq!(listed(&list), listed(&native));
    assert!(!list.contains(AGAIN), "{list}");
    // the other way round: `native` takes the names as listed and still evaluates, for the derivations it builds are of no record
    commit(&world.root);
    fs::write(world.root.join("flake.nix"), "{ outputs = _: { }; }\n").unwrap();
    commit(&world.root);
    assert!(world.step("list").0);
    assert_eq!(world.log(), ["eval"]);
    assert!(world.step("native").0);
    assert_eq!(world.log(), ["eval", "check"]);
}

#[test]
fn a_listed_step_takes_no_heavy_lock() {
    let world = World::new();
    assert!(world.step("native").0);
    world.log();
    // held by a process of its own: one that is not above `ccid`, which would count as holding it for `ccid`
    let lock = world.base.join("heavy-eval.lock");
    let mut holder = Command::new("flock")
        .arg(&lock)
        .args(["sleep", "40"])
        .spawn()
        .unwrap();
    let file = fs::File::create(&lock).unwrap();
    while file.try_lock().is_ok() {
        file.unlock().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let started = std::time::Instant::now();
    let (passed, said) = world.step("list");
    let waited = started.elapsed();
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(passed, "{said}");
    assert!(
        waited < std::time::Duration::from_secs(20),
        "{waited:?}: {said}"
    );
}

#[test]
fn anything_else_than_what_was_listed_is_evaluated_again_and_says_why() {
    let world = World::new();
    let record = world.root.join(".git/ccid-nix-inventory-x86_64-linux.json");
    let changes: [(&str, &dyn Fn()); 5] = [
        ("tree", &|| {
            fs::write(world.root.join("other"), "x").unwrap();
            commit(&world.root);
        }),
        ("uncommitted", &|| {
            fs::write(
                world.root.join("flake.nix"),
                "{ outputs = _: { a = 1; }; }\n",
            )
            .unwrap();
        }),
        ("lock file", &|| {
            fs::write(world.root.join("flake.lock"), "{\"v\":1}\n").unwrap();
            git(&world.root, &["add", "flake.lock"]);
        }),
        ("Nix", &|| {
            fs::write(world.base.join("version"), "nix 3.0\n").unwrap();
        }),
        ("unreadable", &|| fs::write(&record, "{\"key\":").unwrap()),
    ];
    for (what, change) in changes {
        assert!(world.step("native").0);
        world.log();
        change();
        let (passed, said) = world.step("list");
        assert!(passed, "{what}: {said}");
        assert_eq!(world.log(), ["eval"], "{what}: {said}");
        assert_eq!(said.matches(AGAIN).count(), 1, "{what}: {said}");
        git(&world.root, &["checkout", "-q", "--", "."]);
        commit(&world.root);
    }
    // an empty list of names is no inventory
    assert!(world.step("native").0);
    let text = fs::read_to_string(&record)
        .unwrap()
        .replace("[\"a\",\"b\"]", "[]");
    fs::write(&record, text).unwrap();
    world.log();
    let (passed, said) = world.step("list");
    assert!(passed && said.contains(AGAIN), "{said}");
    assert_eq!(world.log(), ["eval"]);
}

#[test]
fn a_flake_that_does_not_evaluate_is_red_every_time_with_the_same_words() {
    let world = World::new();
    fs::write(world.base.join("broken"), "").unwrap();
    for check in ["native", "list", "native"] {
        let (passed, said) = world.step(check);
        assert!(
            !passed && said.contains("error: undefined variable"),
            "{said}"
        );
        // `native` runs the flake check even so: it is what says, check by check, which one does not evaluate
        let ran: &[&str] = if check == "native" {
            &["eval", "check"]
        } else {
            &["eval"]
        };
        assert_eq!(world.log(), ran, "{said}");
    }
}
