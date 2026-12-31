//! `render/lfs-pull.sh` run by sh under `set -eu`, as every step runs it, with a `git` that writes down how it was called.
use std::process::Command;

/// What git was asked, and whether the step went on. The stand-in serves LFS files only `served`: `/dev/null` is the forge itself (the
/// runner's own configuration switched off), `runner` the runner's routing. `sound` is what the check of the store finds.
fn step(attributes: &str, served: &str, store: Option<&str>, sound: bool) -> (Vec<String>, bool) {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("log");
    let script = format!(
        r#"set -eu
git() {{
  echo "$GIT_CONFIG_SYSTEM $*" >> "$LOG"
  case "$*" in
    show*) echo '{attributes}' ;;
    *"lfs pull"*) echo "umask $(umask)" >> "$LOG"; [ "$GIT_CONFIG_SYSTEM" = "{served}" ] ;;
    *fsck*) {sound} ;;
  esac
}}
{}
echo "after: umask $(umask)" >> "$LOG"
"#,
        include_str!("lfs-pull.sh")
    );
    let mut command = Command::new("sh");
    command
        .args(["-c", &format!("umask 022\n{script}")])
        .env("LOG", &log)
        .env("CCID_FORGE_TOKEN", "hidden")
        .env("GIT_CONFIG_SYSTEM", "runner")
        .env_remove("CCID_LFS_STORAGE");
    if let Some(store) = store {
        command.env("CCID_LFS_STORAGE", store);
    }
    let went_on = command.output().unwrap().status.success();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !calls.contains("hidden"),
        "the token is no argument: {calls}"
    );
    (calls.lines().map(str::to_owned).collect(), went_on)
}

fn asked(calls: &[String], what: &str) -> Vec<String> {
    calls
        .iter()
        .filter(|call| call.contains(what))
        .map(|call| call.split(' ').next().unwrap().to_owned())
        .collect()
}

const LFS: &str = "*.png filter=lfs diff=lfs merge=lfs -text";

#[test]
fn a_repository_without_lfs_files_asks_for_none() {
    let (calls, went_on) = step("*.png binary", "runner", Some("/store"), true);
    assert!(went_on);
    assert!(asked(&calls, "lfs").is_empty(), "{calls:?}");
}

/// The fault of 0.1.16: srv routes git to a local copy of the repository, which has no LFS files, and the step stopped there.
#[test]
fn files_the_routing_does_not_serve_come_from_the_forge_itself() {
    let (calls, went_on) = step(LFS, "/dev/null", None, true);
    assert!(went_on, "{calls:?}");
    assert_eq!(asked(&calls, "lfs pull"), ["runner", "/dev/null"]);
    // Where the routing serves them the forge is not asked a second time.
    let (calls, went_on) = step(LFS, "runner", None, true);
    assert!(went_on);
    assert_eq!(asked(&calls, "lfs pull"), ["runner"]);
    // Nobody has them: the step stops, it never goes on with pointer files.
    let (calls, went_on) = step(LFS, "nobody", None, true);
    assert!(!went_on);
    assert_eq!(asked(&calls, "lfs pull"), ["runner", "/dev/null"]);
}

#[test]
fn a_shared_store_is_named_before_the_pull_and_held_against_the_hashes_after_it() {
    let (calls, went_on) = step(LFS, "runner", Some("/store"), true);
    assert!(went_on, "{calls:?}");
    let place = |what: &str| calls.iter().position(|call| call.contains(what)).unwrap();
    assert!(place("config lfs.storage /store") < place("lfs pull"));
    assert!(place("lfs pull") < place("lfs fsck --objects"));
    // Only what the pull writes is writable for the group, nothing after it.
    assert!(calls.contains(&"umask 0002".to_owned()) || calls.contains(&"umask 002".to_owned()));
    let last = calls.last().unwrap();
    assert!(last == "after: umask 0022" || last == "after: umask 022");
    // A file in the store that is not what its name says stops the step.
    assert!(!step(LFS, "runner", Some("/store"), false).1);
    // Without a shared store every file was just downloaded, and git-lfs checked it then.
    let (calls, _) = step(LFS, "runner", None, true);
    assert!(asked(&calls, "lfs.storage").is_empty() && asked(&calls, "fsck").is_empty());
}
