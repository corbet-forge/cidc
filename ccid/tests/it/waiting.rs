//! Waiting is told apart from work (`docs/execution.md`, "Waiting"): a check that waits for the heavy-eval lock does
//! not spend its own time limit on it, and says what it waited.
#![cfg(target_os = "linux")]

use super::Command;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

#[test]
fn a_wait_for_the_heavy_eval_lock_is_told_and_does_not_count_against_the_time_limit() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.flake]\nkind = 'nix'\n",
    )
    .unwrap();
    // A stand-in for nix: the flake check itself works for four seconds.
    let nix = outside.path().join("nix");
    fs::write(
        &nix,
        "#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep 4 ;;\nesac\n",
    )
    .unwrap();
    fs::set_permissions(&nix, fs::Permissions::from_mode(0o755)).unwrap();
    let lock = outside.path().join("heavy-eval.lock");
    // Held by a sibling: a lock of an ancestor, this process, would let the check pass.
    let taken = outside.path().join("taken");
    let mut holder = std::process::Command::new("flock")
        .arg(&lock)
        .args(["sh", "-c", r#": >"$0"; sleep 4"#])
        .arg(&taken)
        .spawn()
        .unwrap();
    while !taken.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let receipt = outside.path().join("receipt.jsonl");

    // Six seconds for the check: the wait and the work are each below that, together they are not.
    let started = Instant::now();
    let child = Command::new(env!("CARGO_BIN_EXE_ccid"))
        .args(["check", "--repo", ".", "--check", "flake"])
        .current_dir(repo.path())
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", outside.path().display()),
        )
        .env("HEAVY_LOCK", &lock)
        .env("CI_TIMEOUT", "6")
        .env("CCID_RECEIPT", &receipt)
        .env_remove("HEAVY_LOCK_HELD")
        .env_remove("CIDA_ADMIT_SHARED_DIR")
        .env_remove("CIDA_ADMIT_HELD")
        .env_remove("CCID_TIMES")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    holder.wait().unwrap();
    let output = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(started.elapsed() >= Duration::from_secs(7));
    for line in [
        "ccid: waiting for the heavy-eval lock",
        "s for the heavy-eval lock",
        "(largest cause heavy-eval; heavy-eval ",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    let time = fs::read_to_string(receipt)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| event["event"] == "check-time")
        .unwrap();
    assert!(
        time["waiting"]["heavy-eval"].as_f64().unwrap() >= 2.0,
        "{time}"
    );
    assert!(time["total_seconds"].as_f64().unwrap() >= 6.0, "{time}");
    assert!(time["cpu_seconds"].as_f64().is_some(), "{time}");
}

/// Holds `lock` from a process of its own for `seconds`; returns once it is held.
fn hold(lock: &std::path::Path, seconds: u32, outside: &std::path::Path) -> std::process::Child {
    let taken = outside.join("taken");
    let _ = fs::remove_file(&taken);
    let holder = std::process::Command::new("flock")
        .arg(lock)
        .args(["sh", "-c", &format!(r#": >"$0"; sleep {seconds}"#)])
        .arg(&taken)
        .spawn()
        .unwrap();
    while !taken.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    holder
}

fn script(path: &std::path::Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Runs one check of `repo` with a time limit of six seconds; returns what it said and its `check-time` event.
fn check_with_six_seconds(
    repo: &std::path::Path,
    outside: &std::path::Path,
    name: &str,
    environment: &[(&str, &std::path::Path)],
) -> (String, serde_json::Value) {
    let receipt = outside.join("receipt.jsonl");
    let _ = fs::remove_file(&receipt);
    let mut command = Command::new(env!("CARGO_BIN_EXE_ccid"));
    command
        .args(["check", "--repo", ".", "--check", name])
        .current_dir(repo)
        .env("PATH", format!("{}:/usr/bin:/bin", outside.display()))
        .env("CI_TIMEOUT", "6")
        .env("CCID_RECEIPT", &receipt)
        .env_remove("CCID_TIMES");
    for (key, value) in environment {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    let time = fs::read_to_string(receipt)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| event["event"] == "check-time")
        .unwrap();
    (said, time)
}

#[test]
fn a_wait_for_the_admission_ledger_is_waiting_and_not_the_checks_time() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.work]\nkind = 'commands'\ncommands = [['sleep', '4']]\n",
    )
    .unwrap();
    let ledger = outside.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    let mut holder = hold(&ledger.join(".gate"), 4, outside.path());
    let (said, time) = check_with_six_seconds(
        repo.path(),
        outside.path(),
        "work",
        &[
            ("CI_MIN_AVAILABLE_MB", std::path::Path::new("1")),
            ("CI_ADMISSION_DIR", &ledger),
        ],
    );
    holder.wait().unwrap();
    assert!(said.contains("waiting for the admission ledger"), "{said}");
    assert!(
        time["waiting"]["admission"].as_f64().unwrap() >= 2.0,
        "{time}"
    );
}

/// The TypeScript cache lock is taken by the wrapper, a process below the check: the check hears of the wait.
#[test]
fn a_wait_for_the_typescript_cache_is_waiting_and_not_the_checks_time() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let cache = outside.path().join("tsc-cache");
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.types]\nkind = 'javascript'\ninstall = false\n",
    )
    .unwrap();
    // Stand-ins: npm starts the launcher, node is the compiler and works for as long as `work` says.
    script(
        &outside.path().join("npm"),
        "#!/bin/sh\nexec node_modules/.bin/tsc --noEmit\n",
    );
    let work = outside.path().join("work");
    script(
        &outside.path().join("node"),
        &format!("#!/bin/sh\nsleep \"$(cat '{}')\"\n", work.display()),
    );
    script(
        &repo.path().join("node_modules/typescript/bin/tsc"),
        "compiler\n",
    );
    script(&repo.path().join("node_modules/.bin/tsc"), "launcher\n");
    let environment: [(&str, &std::path::Path); 1] = [("TSC_CACHE_DIR", &cache)];
    // A first run names the lock.
    fs::write(&work, "0").unwrap();
    check_with_six_seconds(repo.path(), outside.path(), "types", &environment);
    let lock = fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "lock"))
        .unwrap();
    fs::write(&work, "4").unwrap();
    let mut holder = hold(&lock, 4, outside.path());
    let (said, time) = check_with_six_seconds(repo.path(), outside.path(), "types", &environment);
    holder.wait().unwrap();
    assert!(
        said.contains("waiting for the TypeScript cache lock"),
        "{said}"
    );
    assert!(
        time["waiting"]["typescript-lock"].as_f64().unwrap() >= 2.0,
        "{time}"
    );
}
