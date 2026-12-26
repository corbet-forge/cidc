//! Waiting is told apart from work (`docs/execution.md`, "Waiting"): a check that waits for the heavy-eval lock does
//! not spend its own time limit on it, and says what it waited.
#![cfg(target_os = "linux")]

use super::Command;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

/// The programs these tests start, found where the caller has them (a runner holds none in /usr/bin) and linked into
/// one folder: the caller's whole PATH would bring the machine's own `cida` into tests that count their waits.
fn system_path() -> String {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("waiting-tools");
        fs::create_dir_all(&folder).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        for tool in ["bash", "cat", "flock", "git", "sh", "sleep", "true"] {
            let found = std::env::split_paths(&path)
                .map(|directory| directory.join(tool))
                .find(|program| program.is_file())
                .unwrap_or_else(|| panic!("{tool} is not on PATH"));
            let new = folder.join(format!(".{tool}-{}", std::process::id()));
            std::os::unix::fs::symlink(found, &new).unwrap();
            fs::rename(new, folder.join(tool)).unwrap();
        }
        format!("{}:/usr/bin:/bin", folder.display())
    })
    .clone()
}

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
            format!("{}:{}", outside.path().display(), system_path()),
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
        .env("PATH", format!("{}:{}", outside.display(), system_path()))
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

/// Runs checks of a fresh project through the result cache's executor with a time limit of six seconds. `store`
/// is `CCID_RESULT_CACHE`: a file there cannot hold results, so the check runs uncached; a folder, with no moon
/// on `PATH`, runs it as moon's task would.
fn through_the_executor(
    checks: &str,
    store: &std::path::Path,
    arguments: &[&str],
    environment: &[(&str, &std::path::Path)],
) -> (bool, String) {
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        format!("schema = 1\nproject = 'waiting'\n{checks}"),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ccid"));
    command
        .args(["cached", "--repo", "."])
        .args(arguments)
        .current_dir(repo.path())
        .env("PATH", system_path())
        .env("CI_TIMEOUT", "6")
        .env("CCID_RESULT_CACHE", store)
        .env_remove("CCID_TIMES");
    for (key, value) in environment {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn working(name: &str, seconds: u32, more: &str) -> String {
    format!(
        "[checks.{name}]\nkind = 'commands'\ncommands = [['sh', '-c', '{more}sleep {seconds}']]\n"
    )
}

/// The executor has twice the time limit, for the waiting. The work has the limit once, on every way the executor
/// runs a check.
#[test]
fn work_beyond_the_time_limit_is_red_however_the_executor_runs_the_check() {
    let folder = tempfile::tempdir().unwrap();
    let unusable = folder.path().join("unusable");
    fs::write(&unusable, "").unwrap();
    let store = folder.path().join("store");
    fs::create_dir_all(&store).unwrap();
    let work = working("work", 9, "");
    let ways: [(&str, &std::path::Path, &[&str]); 3] = [
        ("unusable store", &unusable, &["--check", "work"]),
        ("forced", &store, &["--check", "work", "--force"]),
        ("without moon", &store, &["--check", "work"]),
    ];
    for (way, store, arguments) in ways {
        let (passed, said) = through_the_executor(&work, store, arguments, &[]);
        assert!(!passed, "{way}: {said}");
        assert!(said.contains("within CI_TIMEOUT"), "{way}: {said}");
    }
}

/// A second run in the same checkout, as it cleaned up after itself, took the first one's limit with it.
#[test]
fn what_another_run_removes_does_not_lift_the_limit() {
    let folder = tempfile::tempdir().unwrap();
    let store = folder.path().join("store");
    fs::create_dir_all(&store).unwrap();
    let checks = format!(
        "{}{}",
        working("first", 0, "rm -f .ccid/work-timeout; "),
        working("work", 9, "")
    );
    let (passed, said) = through_the_executor(
        &checks,
        &store,
        &["--check", "first", "--check", "work"],
        &[],
    );
    assert!(!passed, "{said}");
}

/// The limit is that of the whole selection: checks that each keep it may not use it twice.
#[test]
fn the_checks_of_one_selection_share_the_limit() {
    let folder = tempfile::tempdir().unwrap();
    let unusable = folder.path().join("unusable");
    fs::write(&unusable, "").unwrap();
    let checks = format!("{}{}", working("first", 4, ""), working("second", 4, ""));
    let (passed, said) = through_the_executor(
        &checks,
        &unusable,
        &["--check", "first", "--check", "second"],
        &[],
    );
    assert!(!passed, "{said}");
    assert!(said.contains("Check deadline exceeded"), "{said}");
}

/// The limit's clock starts with ccid, the wait is counted from the moment ccid says that it waits: a loaded
/// machine that starts it late changes neither. Wait and work together are longer than the limit.
#[test]
fn a_wait_through_the_executor_is_still_not_work() {
    std::thread::scope(|scope| {
        for usable in [false, true] {
            scope.spawn(move || a_long_wait_for_the_ledger_is_not_work(usable));
        }
    });
}

fn a_long_wait_for_the_ledger_is_not_work(usable: bool) {
    use std::io::{BufRead, BufReader, Read};
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let store = outside.path().join("store");
    if usable {
        fs::create_dir_all(&store).unwrap();
    } else {
        fs::write(&store, "a file holds no results\n").unwrap();
    }
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        format!(
            "schema = 1\nproject = 'waiting'\n{}",
            working("work", 5, "")
        ),
    )
    .unwrap();
    let ledger = outside.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    // `--no-fork`: the holder is the one process that has the lock, so killing it releases it.
    let taken = outside.path().join("taken");
    let mut holder = std::process::Command::new("flock")
        .arg("--no-fork")
        .arg(ledger.join(".gate"))
        .args(["sh", "-c", r#": >"$0"; exec sleep 600"#])
        .arg(&taken)
        .spawn()
        .unwrap();
    while !taken.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_ccid"))
        .args(["cached", "--repo", ".", "--check", "work"])
        .current_dir(repo.path())
        .env("PATH", system_path())
        .env("CI_TIMEOUT", "30")
        .env("CCID_RESULT_CACHE", &store)
        .env("CI_MIN_AVAILABLE_MB", "1")
        .env("CI_ADMISSION_DIR", &ledger)
        .env_remove("CCID_TIMES")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(child.stderr.take().unwrap());
    let mut said = String::new();
    while !said.contains("waiting for the admission ledger") {
        if errors.read_line(&mut said).unwrap() == 0 {
            break;
        }
    }
    std::thread::sleep(Duration::from_secs(26));
    holder.kill().unwrap();
    holder.wait().unwrap();
    errors.read_to_string(&mut said).unwrap();
    assert!(child.wait().unwrap().success(), "{said}");
    assert!(said.contains("waiting for the admission ledger"), "{said}");
}

/// Two compilers of one check on one cache key: the second waits while the first works, which is the check's work.
#[test]
fn a_compiler_of_the_same_check_that_works_is_no_wait() {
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
    script(
        &outside.path().join("npm"),
        "#!/bin/sh\nnode_modules/.bin/tsc --noEmit &\nnode_modules/.bin/tsc --noEmit\nwait\n",
    );
    script(&outside.path().join("node"), "#!/bin/sh\nsleep 2\n");
    script(
        &repo.path().join("node_modules/typescript/bin/tsc"),
        "compiler\n",
    );
    script(&repo.path().join("node_modules/.bin/tsc"), "launcher\n");
    let (said, time) = check_with_six_seconds(
        repo.path(),
        outside.path(),
        "types",
        &[("TSC_CACHE_DIR", &cache)],
    );
    assert!(
        said.contains("waiting for the TypeScript cache lock"),
        "{said}"
    );
    assert!(time["waiting"]["typescript-lock"].is_null(), "{time}");
}

/// Runs a commands check with a limit of `seconds`; returns whether it passed and what it said.
fn check_that_waits_for_memory(
    seconds: &str,
    environment: &[(&str, &std::path::Path)],
) -> (bool, String) {
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.work]\nkind = 'commands'\ncommands = [['true']]\n",
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ccid"));
    command
        .args(["check", "--repo", ".", "--check", "work"])
        .current_dir(repo.path())
        .env("PATH", system_path())
        .env("CI_TIMEOUT", seconds)
        .env_remove("CCID_TIMES");
    for (key, value) in environment {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    )
}

/// The runner's configured wait is longer than the job: the wait ends at half of what is left.
#[test]
fn a_wait_for_memory_takes_at_most_half_of_the_time_left() {
    let folder = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (passed, said) = check_that_waits_for_memory(
        "8",
        &[
            ("CI_MIN_AVAILABLE_MB", std::path::Path::new("999999999")),
            ("CI_ADMISSION_WAIT_SECONDS", std::path::Path::new("60")),
            ("CI_ADMISSION_DIR", folder.path()),
        ],
    );
    assert!(!passed, "{said}");
    assert!(started.elapsed() < Duration::from_secs(20), "{said}");
    assert!(said.contains("admission-wait-limit"), "{said}");
    assert!(said.contains("half of the"), "{said}");
}

#[test]
fn a_job_whose_time_ran_out_while_waiting_for_memory_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let ledger = folder.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    let mut holder = hold(&ledger.join(".gate"), 6, folder.path());
    let (passed, said) = check_that_waits_for_memory(
        "3",
        &[
            ("CI_MIN_AVAILABLE_MB", std::path::Path::new("1")),
            ("CI_ADMISSION_DIR", &ledger),
        ],
    );
    holder.wait().unwrap();
    assert!(!passed, "{said}");
    assert!(
        said.contains("job time over while waiting for memory"),
        "{said}"
    );
}

/// The case of nixvm 8ace51c2 and past it: the lock is held longer than the whole time limit, its holder then
/// dies, and the check that follows is short. The wait ends with the holder and none of it is the check's time.
/// A check that is too long after such a wait is still red.
#[test]
fn a_wait_for_the_lock_longer_than_the_limit_costs_the_check_nothing() {
    for (work, green) in [(1, true), (20, false)] {
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join(".ci")).unwrap();
        fs::write(
            repo.path().join(".ci/ccid.toml"),
            "schema = 1\nproject = 'waiting'\n[checks.flake]\nkind = 'nix'\n",
        )
        .unwrap();
        script(
            &outside.path().join("nix"),
            &format!("#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep {work} ;;\nesac\n"),
        );
        let lock = outside.path().join("heavy-eval.lock");
        // `--no-fork`: the holder is the one process that has the lock, so killing it is its death.
        let taken = outside.path().join("taken");
        let mut holder = std::process::Command::new("flock")
            .arg("--no-fork")
            .arg(&lock)
            .args(["sh", "-c", r#": >"$0"; exec sleep 600"#])
            .arg(&taken)
            .spawn()
            .unwrap();
        while !taken.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let started = Instant::now();
        let child = Command::new(env!("CARGO_BIN_EXE_ccid"))
            .args(["check", "--repo", ".", "--check", "flake"])
            .current_dir(repo.path())
            .env(
                "PATH",
                format!("{}:{}", outside.path().display(), system_path()),
            )
            .env("HEAVY_LOCK", &lock)
            .env("CI_TIMEOUT", "6")
            .env_remove("HEAVY_LOCK_HELD")
            .env_remove("CIDA_ADMIT_SHARED_DIR")
            .env_remove("CIDA_ADMIT_HELD")
            .env_remove("CCID_TIMES")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_secs(9));
        holder.kill().unwrap();
        holder.wait().unwrap();
        let output = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), green, "{said}");
        assert!(started.elapsed() >= Duration::from_secs(9), "{said}");
        assert!(said.contains("s for the heavy-eval lock"), "{said}");
        assert!(said.contains(", held by "), "{said}");
        assert_eq!(said.contains("time limit"), !green, "{said}");
    }
}

/// Through the result cache's executor, where a check that is not cached runs under the selection's own deadline:
/// the lock wait of the first check is not taken from the one after it either, though it was longer than the limit.
#[test]
fn a_long_wait_for_the_lock_is_not_taken_from_the_next_check() {
    let outside = tempfile::tempdir().unwrap();
    let store = outside.path().join("store");
    fs::write(&store, "a file holds no results\n").unwrap();
    script(
        &outside.path().join("nix"),
        "#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep 1 ;;\nesac\n",
    );
    let lock = outside.path().join("heavy-eval.lock");
    let mut holder = hold(&lock, 9, outside.path());
    let path = format!("{}:{}", outside.path().display(), system_path());
    let checks = format!(
        "[checks.flake]\nkind = 'nix'\ncache = false\n{}cache = false\n",
        working("after", 3, "")
    );
    let (green, said) = through_the_executor(
        &checks,
        &store,
        &["--check", "flake", "--check", "after"],
        &[("PATH", std::path::Path::new(&path)), ("HEAVY_LOCK", &lock)],
    );
    holder.wait().unwrap();
    assert!(said.contains("s for the heavy-eval lock"), "{said}");
    assert!(green, "{said}");
}

/// Two compilers of one check on two cache keys: one works past the limit while the other waits for a lock another
/// job holds. That wait is no time the check stood still: the check stays red.
#[test]
fn a_wait_beside_a_working_compiler_does_not_lift_the_limit() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let cache = outside.path().join("tsc-cache");
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::create_dir_all(repo.path().join("long")).unwrap();
    fs::create_dir_all(repo.path().join("short")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.types]\nkind = 'javascript'\ninstall = false\n",
    )
    .unwrap();
    let learn = outside.path().join("learn");
    script(
        &outside.path().join("npm"),
        &format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exec node_modules/.bin/tsc --noEmit -p short; fi\n\
             node_modules/.bin/tsc --noEmit -p long &\nlong=$!\nnode_modules/.bin/tsc --noEmit -p short || exit\nwait $long\n",
            learn.display()
        ),
    );
    script(
        &outside.path().join("node"),
        "#!/bin/sh\ncase \"$*\" in *long*) sleep 8 ;; esac\n",
    );
    script(
        &repo.path().join("node_modules/typescript/bin/tsc"),
        "compiler\n",
    );
    script(&repo.path().join("node_modules/.bin/tsc"), "launcher\n");
    let environment: [(&str, &std::path::Path); 1] = [("TSC_CACHE_DIR", &cache)];
    fs::write(&learn, "").unwrap();
    check_with_six_seconds(repo.path(), outside.path(), "types", &environment);
    fs::remove_file(&learn).unwrap();
    let lock = fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "lock"))
        .unwrap();
    let mut holder = hold(&lock, 4, outside.path());
    let output = Command::new(env!("CARGO_BIN_EXE_ccid"))
        .args(["check", "--repo", ".", "--check", "types"])
        .current_dir(repo.path())
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", outside.path().display()),
        )
        .env("CI_TIMEOUT", "6")
        .env("TSC_CACHE_DIR", &cache)
        .env_remove("CCID_TIMES")
        .output()
        .unwrap();
    holder.wait().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{said}");
}

/// The same with a sibling that is no compiler: whatever of the check works, its time is the check's.
#[test]
fn a_wait_beside_other_work_of_the_check_does_not_lift_the_limit() {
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
    let learn = outside.path().join("learn");
    script(
        &outside.path().join("npm"),
        &format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exec node_modules/.bin/tsc --noEmit; fi\n\
             sleep 8 &\nother=$!\nnode_modules/.bin/tsc --noEmit || exit\nwait $other\n",
            learn.display()
        ),
    );
    script(&outside.path().join("node"), "#!/bin/sh\n");
    script(
        &repo.path().join("node_modules/typescript/bin/tsc"),
        "compiler\n",
    );
    script(&repo.path().join("node_modules/.bin/tsc"), "launcher\n");
    let environment: [(&str, &std::path::Path); 1] = [("TSC_CACHE_DIR", &cache)];
    fs::write(&learn, "").unwrap();
    check_with_six_seconds(repo.path(), outside.path(), "types", &environment);
    fs::remove_file(&learn).unwrap();
    let lock = fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "lock"))
        .unwrap();
    let mut holder = hold(&lock, 4, outside.path());
    let output = Command::new(env!("CARGO_BIN_EXE_ccid"))
        .args(["check", "--repo", ".", "--check", "types"])
        .current_dir(repo.path())
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", outside.path().display()),
        )
        .env("CI_TIMEOUT", "6")
        .env("TSC_CACHE_DIR", &cache)
        .env_remove("CCID_TIMES")
        .output()
        .unwrap();
    holder.wait().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("s for the TypeScript cache lock"), "{said}");
    assert!(!output.status.success(), "{said}");
}
