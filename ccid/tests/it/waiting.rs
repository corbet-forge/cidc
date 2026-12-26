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
