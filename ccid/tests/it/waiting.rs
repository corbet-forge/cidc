//! Waiting is told apart from work (`docs/execution.md`, "Waiting"): a check that waits for the heavy-eval lock does
//! not spend its own time limit on it, and says what it waited.
#![cfg(target_os = "linux")]

use super::Command;
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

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

/// The time limit of the checks here, in seconds. What a test lets pass within it is a few seconds of work, so a
/// loaded machine that is slow to start a check changes nothing.
const LIMIT: u64 = 40;

/// A wait that only counts while it ends within the limit is held this long, and the work beside it is `WORK` long:
/// together longer than the limit, each with room for a loaded machine that is slow to start a check.
const HELD: u64 = 25;
const WORK: u32 = 20;

/// Runs `command` while another process holds `lock`. The wait is counted from the moment ccid says `heard`, not from
/// a time after the start: `held` seconds later the holder dies. Returns whether ccid passed and what it said.
fn run_while_held(
    command: &mut std::process::Command,
    lock: &std::path::Path,
    outside: &std::path::Path,
    heard: &str,
    held: u64,
) -> (bool, String) {
    use std::io::{BufRead, BufReader, Read};
    let taken = outside.join("held");
    // `--no-fork`: the holder is the one process that has the lock, so killing it releases it.
    let mut holder = std::process::Command::new("flock")
        .arg("--no-fork")
        .arg(lock)
        .args(["sh", "-c", r#": >"$0"; exec sleep 600"#])
        .arg(&taken)
        .spawn()
        .unwrap();
    while !taken.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut child = command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(child.stderr.take().unwrap());
    let mut said = String::new();
    while !said.contains(heard) && errors.read_line(&mut said).unwrap() != 0 {}
    std::thread::sleep(Duration::from_secs(held));
    holder.kill().unwrap();
    holder.wait().unwrap();
    errors.read_to_string(&mut said).unwrap();
    (child.wait().unwrap().success(), said)
}

/// `ccid check` of one check of `repo`, with the programs of `outside` before all others.
fn check(repo: &std::path::Path, outside: &std::path::Path, name: &str, limit: u64) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ccid"));
    command
        .args(["check", "--repo", ".", "--check", name])
        .current_dir(repo)
        .env("PATH", format!("{}:{}", outside.display(), system_path()))
        .env("CI_TIMEOUT", limit.to_string())
        .env_remove("HEAVY_LOCK_HELD")
        .env_remove("CIDA_ADMIT_HELD")
        .env_remove("CCID_TIMES");
    command
}

fn check_time(receipt: &std::path::Path) -> serde_json::Value {
    fs::read_to_string(receipt)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| event["event"] == "check-time")
        .unwrap()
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
    // A stand-in for nix: the flake check itself works for five seconds.
    script(
        &outside.path().join("nix"),
        "#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*drvPath*) echo '{\"a\":\"/nix/store/x-a.drv\"}' ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep 5 ;;\nesac\n",
    );
    // Held by a sibling: a lock of an ancestor, this process, would let the check pass.
    let lock = outside.path().join("heavy-eval.lock");
    let receipt = outside.path().join("receipt.jsonl");
    // The wait and the work are each below the limit, together they are not.
    let (passed, said) = run_while_held(
        check(repo.path(), outside.path(), "flake", LIMIT)
            .env("HEAVY_LOCK", &lock)
            .env("CCID_RECEIPT", &receipt),
        &lock,
        outside.path(),
        "waiting for the heavy-eval lock",
        LIMIT - 3,
    );
    assert!(passed, "{said}");
    for line in [
        "ccid: waiting for the heavy-eval lock",
        "s for the heavy-eval lock",
        "(largest cause heavy-eval; heavy-eval ",
    ] {
        assert!(said.contains(line), "{line}: {said}");
    }
    let time = check_time(&receipt);
    assert!(
        time["waiting"]["heavy-eval"].as_f64().unwrap() >= (LIMIT - 4) as f64,
        "{time}"
    );
    assert!(
        time["total_seconds"].as_f64().unwrap() >= LIMIT as f64,
        "{time}"
    );
    assert!(time["cpu_seconds"].as_f64().is_some(), "{time}");
}

fn script(path: &std::path::Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Runs one check of `repo`, which must pass; returns what it said and its `check-time` event.
fn passing_check(
    repo: &std::path::Path,
    outside: &std::path::Path,
    name: &str,
    environment: &[(&str, &std::path::Path)],
) -> (String, serde_json::Value) {
    let receipt = outside.join("receipt.jsonl");
    let _ = fs::remove_file(&receipt);
    let mut command = check(repo, outside, name, LIMIT);
    command.env("CCID_RECEIPT", &receipt);
    for (key, value) in environment {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    (said, check_time(&receipt))
}

#[test]
fn a_wait_for_the_admission_ledger_is_waiting_and_not_the_checks_time() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.work]\nkind = 'commands'\ncommands = [['sleep', '20']]\n",
    )
    .unwrap();
    let ledger = outside.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    let receipt = outside.path().join("receipt.jsonl");
    let (passed, said) = run_while_held(
        check(repo.path(), outside.path(), "work", LIMIT)
            .env("CI_MIN_AVAILABLE_MB", "1")
            .env("CI_ADMISSION_DIR", &ledger)
            .env("CCID_RECEIPT", &receipt),
        &ledger.join(".gate"),
        outside.path(),
        "waiting for the admission ledger",
        HELD,
    );
    assert!(passed, "{said}");
    let time = check_time(&receipt);
    assert!(
        time["waiting"]["admission"].as_f64().unwrap() >= (HELD - 1) as f64,
        "{time}"
    );
}

/// The lock the compiler wrapper takes in `cache` for the check a first run made.
fn typescript_lock(cache: &std::path::Path) -> std::path::PathBuf {
    fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "lock"))
        .unwrap()
}

/// A javascript check whose `npm` is `npm` and whose compiler is `node`.
fn typescript_project(
    repo: &std::path::Path,
    outside: &std::path::Path,
    npm: &str,
    node: &str,
) -> std::path::PathBuf {
    let cache = outside.join("tsc-cache");
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(repo.join(".ci")).unwrap();
    fs::write(
        repo.join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.types]\nkind = 'javascript'\ninstall = false\n",
    )
    .unwrap();
    script(&outside.join("npm"), npm);
    script(&outside.join("node"), node);
    script(&repo.join("node_modules/typescript/bin/tsc"), "compiler\n");
    script(&repo.join("node_modules/.bin/tsc"), "launcher\n");
    cache
}

/// The TypeScript cache lock is taken by the wrapper, a process below the check: the check hears of the wait.
#[test]
fn a_wait_for_the_typescript_cache_is_waiting_and_not_the_checks_time() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    // npm starts the launcher, node is the compiler and works for as long as `work` says.
    let work = outside.path().join("work");
    let cache = typescript_project(
        repo.path(),
        outside.path(),
        "#!/bin/sh\nexec node_modules/.bin/tsc --noEmit\n",
        &format!("#!/bin/sh\nsleep \"$(cat '{}')\"\n", work.display()),
    );
    // A first run names the lock.
    fs::write(&work, "0").unwrap();
    passing_check(
        repo.path(),
        outside.path(),
        "types",
        &[("TSC_CACHE_DIR", &cache)],
    );
    fs::write(&work, WORK.to_string()).unwrap();
    let receipt = outside.path().join("receipt.jsonl");
    let _ = fs::remove_file(&receipt);
    let (passed, said) = run_while_held(
        check(repo.path(), outside.path(), "types", LIMIT)
            .env("TSC_CACHE_DIR", &cache)
            .env("CCID_RECEIPT", &receipt),
        &typescript_lock(&cache),
        outside.path(),
        "waiting for the TypeScript cache lock",
        HELD,
    );
    assert!(passed, "{said}");
    let time = check_time(&receipt);
    assert!(
        time["waiting"]["typescript-lock"].as_f64().unwrap() >= (HELD - 1) as f64,
        "{time}"
    );
}

/// Runs checks of a fresh project through the result cache's executor with a time limit of `limit` seconds. `store`
/// is `CCID_RESULT_CACHE`: a file there cannot hold results, so the check runs uncached; a folder, with no moon
/// on `PATH`, runs it as moon's task would.
fn through_the_executor(
    limit: u64,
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
        .env("CI_TIMEOUT", limit.to_string())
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
        let (passed, said) = through_the_executor(6, &work, store, arguments, &[]);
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
        6,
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
    // The first alone keeps the limit, however slow it starts; the two together cannot.
    let checks = format!("{}{}", working("first", 18, ""), working("second", 18, ""));
    let (passed, said) = through_the_executor(
        30,
        &checks,
        &unusable,
        &["--check", "first", "--check", "second"],
        &[],
    );
    assert!(!passed, "{said}");
    assert!(said.contains("Check deadline exceeded"), "{said}");
}

/// What is waited below the executor reaches the run's own account as waiting. No limit is set here: a limit would be
/// kept or broken by how busy the machine is. That waiting is left out of the work a limit judges is proven on the
/// numbers themselves (`cached::epoch_tests::waiting_is_left_out_of_the_work_the_limit_judges`).
#[test]
fn a_wait_through_the_executor_is_still_not_work() {
    std::thread::scope(|scope| {
        for usable in [false, true] {
            scope.spawn(move || a_wait_for_the_ledger_is_counted_as_waiting(usable));
        }
    });
}

/// `ccid cached` of `checks` in a fresh project, to be run while a lock is held.
fn cached(
    checks: &str,
    outside: &std::path::Path,
    store: &std::path::Path,
) -> (tempfile::TempDir, Command) {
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
        .current_dir(repo.path())
        .env("PATH", format!("{}:{}", outside.display(), system_path()))
        .env("CI_TIMEOUT", LIMIT.to_string())
        .env("CCID_RESULT_CACHE", store)
        .env_remove("HEAVY_LOCK_HELD")
        .env_remove("CIDA_ADMIT_HELD")
        .env_remove("CCID_TIMES");
    (repo, command)
}

fn a_wait_for_the_ledger_is_counted_as_waiting(usable: bool) {
    let outside = tempfile::tempdir().unwrap();
    let store = outside.path().join("store");
    if usable {
        fs::create_dir_all(&store).unwrap();
    } else {
        fs::write(&store, "a file holds no results\n").unwrap();
    }
    let ledger = outside.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    let (_repo, mut command) = cached(&working("work", 1, ""), outside.path(), &store);
    let (passed, said) = run_while_held(
        command
            .args(["--check", "work"])
            .env_remove("CI_TIMEOUT")
            .env("CI_MIN_AVAILABLE_MB", "1")
            .env("CI_ADMISSION_DIR", &ledger),
        &ledger.join(".gate"),
        outside.path(),
        "waiting for the admission ledger",
        3,
    );
    assert!(passed, "{said}");
    assert!(said.contains("waiting for the admission ledger"), "{said}");
    // The last line of the run: "... waiting N s (largest cause admission; ...".
    let told: f64 = said
        .rsplit_once(", waiting ")
        .and_then(|(_, rest)| rest.split_once(" s"))
        .and_then(|(seconds, _)| seconds.parse().ok())
        .unwrap_or_else(|| panic!("no account: {said}"));
    assert!(
        told >= 2.9 && said.contains("largest cause admission"),
        "{said}"
    );
}

/// Two compilers of one check on one cache key: the second waits while the first works, which is the check's work.
#[test]
fn a_compiler_of_the_same_check_that_works_is_no_wait() {
    use std::io::{BufRead, BufReader, Read};
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let (working, release) = (
        outside.path().join("working"),
        outside.path().join("release"),
    );
    // The second compiler starts once the first works, and the first works until the second is heard to wait.
    let cache = typescript_project(
        repo.path(),
        outside.path(),
        &format!(
            "#!/bin/sh\nnode_modules/.bin/tsc --noEmit &\nwhile [ ! -e '{}' ]; do sleep 0.1; done\nnode_modules/.bin/tsc --noEmit\nwait\n",
            working.display()
        ),
        &format!(
            "#!/bin/sh\n: >'{}'\nwhile [ ! -e '{}' ]; do sleep 0.1; done\n",
            working.display(),
            release.display()
        ),
    );
    let receipt = outside.path().join("receipt.jsonl");
    let mut child = check(repo.path(), outside.path(), "types", LIMIT)
        .env("TSC_CACHE_DIR", &cache)
        .env("CCID_RECEIPT", &receipt)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = BufReader::new(child.stderr.take().unwrap());
    let mut said = String::new();
    while !said.contains("waiting for the TypeScript cache lock")
        && errors.read_line(&mut said).unwrap() != 0
    {}
    std::thread::sleep(Duration::from_secs(2));
    fs::write(&release, "").unwrap();
    errors.read_to_string(&mut said).unwrap();
    assert!(child.wait().unwrap().success(), "{said}");
    assert!(
        said.contains("waiting for the TypeScript cache lock"),
        "{said}"
    );
    let time = check_time(&receipt);
    // The two seconds in which the first compiler worked are not waiting. The moment between its end and the lock changing
    // hands is, and a busy machine makes it long enough to be written down.
    let waited = time["waiting"]["typescript-lock"].as_f64().unwrap_or(0.0);
    assert!(waited < 1.0, "{time}");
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
    let (passed, said) = check_that_waits_for_memory(
        "30",
        &[
            ("CI_MIN_AVAILABLE_MB", std::path::Path::new("999999999")),
            ("CI_ADMISSION_WAIT_SECONDS", std::path::Path::new("600")),
            ("CI_ADMISSION_DIR", folder.path()),
        ],
    );
    assert!(!passed, "{said}");
    assert!(said.contains("admission-wait-limit"), "{said}");
    assert!(said.contains("half of the"), "{said}");
}

#[test]
fn a_job_whose_time_ran_out_while_waiting_for_memory_says_so() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".ci")).unwrap();
    fs::write(
        repo.path().join(".ci/ccid.toml"),
        "schema = 1\nproject = 'waiting'\n[checks.work]\nkind = 'commands'\ncommands = [['true']]\n",
    )
    .unwrap();
    let ledger = outside.path().join("admission");
    fs::create_dir_all(&ledger).unwrap();
    let (passed, said) = run_while_held(
        check(repo.path(), outside.path(), "work", 20)
            .env("CI_MIN_AVAILABLE_MB", "1")
            .env("CI_ADMISSION_DIR", &ledger),
        &ledger.join(".gate"),
        outside.path(),
        "waiting for the admission ledger",
        22,
    );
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
    // The two cases wait for their own locks: side by side they take as long as the longer one.
    std::thread::scope(|scope| {
        for case in [(LIMIT, 1, true), (10, 20, false)] {
            scope.spawn(move || a_wait_longer_than_the_limit(case));
        }
    });
}

fn a_wait_longer_than_the_limit((limit, work, green): (u64, u32, bool)) {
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
        &format!("#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*drvPath*) echo '{{\"a\":\"/nix/store/x-a.drv\"}}' ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep {work} ;;\nesac\n"),
    );
    let lock = outside.path().join("heavy-eval.lock");
    let (passed, said) = run_while_held(
        check(repo.path(), outside.path(), "flake", limit).env("HEAVY_LOCK", &lock),
        &lock,
        outside.path(),
        "waiting for the heavy-eval lock",
        limit + 3,
    );
    assert_eq!(passed, green, "{said}");
    assert!(said.contains("s for the heavy-eval lock"), "{said}");
    assert!(said.contains(", held by "), "{said}");
    assert_eq!(said.contains("time limit"), !green, "{said}");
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
        "#!/bin/sh\ncase \"$*\" in\n*currentSystem*) printf x86_64-linux ;;\n*drvPath*) echo '{\"a\":\"/nix/store/x-a.drv\"}' ;;\n*attrNames*) echo '[\"a\"]' ;;\n'flake check'*) sleep 1 ;;\nesac\n",
    );
    let lock = outside.path().join("heavy-eval.lock");
    let checks = format!(
        "[checks.flake]\nkind = 'nix'\ncache = false\n{}cache = false\n",
        working("after", 3, "")
    );
    let (_repo, mut command) = cached(&checks, outside.path(), &store);
    let (passed, said) = run_while_held(
        command
            .args(["--check", "flake", "--check", "after"])
            .env("HEAVY_LOCK", &lock),
        &lock,
        outside.path(),
        "waiting for the heavy-eval lock",
        LIMIT + 3,
    );
    assert!(said.contains("s for the heavy-eval lock"), "{said}");
    assert!(passed, "{said}");
}

/// Two compilers of one check on two cache keys: one works past the limit while the other waits for a lock another
/// job holds. That wait is no time the check stood still: the check stays red.
#[test]
fn a_wait_beside_a_working_compiler_does_not_lift_the_limit() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join("long")).unwrap();
    fs::create_dir_all(repo.path().join("short")).unwrap();
    let learn = outside.path().join("learn");
    let cache = typescript_project(
        repo.path(),
        outside.path(),
        &format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exec node_modules/.bin/tsc --noEmit -p short; fi\n\
             node_modules/.bin/tsc --noEmit -p long &\nlong=$!\nnode_modules/.bin/tsc --noEmit -p short || exit\nwait $long\n",
            learn.display()
        ),
        "#!/bin/sh\ncase \"$*\" in *long*) sleep 26 ;; esac\n",
    );
    beside_work_is_red(repo.path(), outside.path(), &learn, &cache);
}

/// The same with a sibling that is no compiler: whatever of the check works, its time is the check's.
#[test]
fn a_wait_beside_other_work_of_the_check_does_not_lift_the_limit() {
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let learn = outside.path().join("learn");
    let cache = typescript_project(
        repo.path(),
        outside.path(),
        &format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exec node_modules/.bin/tsc --noEmit; fi\n\
             sleep 26 &\nother=$!\nnode_modules/.bin/tsc --noEmit || exit\nwait $other\n",
            learn.display()
        ),
        "#!/bin/sh\n",
    );
    let said = beside_work_is_red(repo.path(), outside.path(), &learn, &cache);
    assert!(said.contains("s for the TypeScript cache lock"), "{said}");
}

/// The work takes 26 s of a limit of 20 s. Ten seconds of a wait beside it, taken off, would turn it green.
fn beside_work_is_red(
    repo: &std::path::Path,
    outside: &std::path::Path,
    learn: &std::path::Path,
    cache: &std::path::Path,
) -> String {
    fs::write(learn, "").unwrap();
    passing_check(repo, outside, "types", &[("TSC_CACHE_DIR", cache)]);
    fs::remove_file(learn).unwrap();
    let (passed, said) = run_while_held(
        check(repo, outside, "types", 20).env("TSC_CACHE_DIR", cache),
        &typescript_lock(cache),
        outside,
        "waiting for the TypeScript cache lock",
        10,
    );
    assert!(!passed, "{said}");
    said
}
