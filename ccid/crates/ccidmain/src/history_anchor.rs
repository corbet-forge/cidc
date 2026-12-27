//! The commit from which a check over history has to verify (`CCID_HISTORY_ANCHOR`): what the default branch holds
//! went through the same gate when it came in. No store holds it, since a gate cannot rest on what every job may write.

use crate::job_run::{fetch_from_forge, Pace};
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) const VARIABLE: &str = "CCID_HISTORY_ANCHOR";

/// The manifest holds the checks and their `history_whole_on`: a change to it always means the whole history, so no
/// commit takes a path off the list unseen.
const MANIFEST: &str = ".ci/ccid.toml";

/// The anchor of this run, or `None` for the whole history: a tag, a run of the default branch, a commit with no base on the default branch, or a change to a path of `whole_on` since the anchor.
/// `dir` holds the whole history of `sha`.
pub(crate) fn find(
    dir: &Path,
    sha: &str,
    event: Option<&serde_json::Value>,
    git_ref: &str,
    whole_on: &[String],
    token: &str,
    pace: &Pace,
) -> Option<String> {
    let default = event?.get("repository")?.get("default_branch")?.as_str()?;
    if git_ref.starts_with("refs/tags/") || default.is_empty() {
        return None;
    }
    let git = |args: &[&str]| {
        let output = Command::new(&pace.git)
            .current_dir(dir)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    // The default branch is always verified whole: a previous tip need not have been verified (its run was superseded,
    // cancelled or red), so nothing a push names is trusted.
    if git_ref == format!("refs/heads/{default}") {
        return None;
    }
    let spec = format!("+refs/heads/{default}:refs/ccid/default");
    if let Err(error) = fetch_from_forge(dir, &spec, token, pace) {
        eprintln!("ccid job-run: no anchor, the whole history: {error}");
        return None;
    }
    let anchor = git(&["merge-base", sha, "refs/ccid/default"])?
        .trim()
        .to_owned();
    let changed = git(&["diff", "--name-only", "--no-renames", "-z", &anchor, sha])?;
    let listed = |path: &str| {
        std::iter::once(MANIFEST)
            .chain(whole_on.iter().map(String::as_str))
            .any(|entry| {
                let entry = entry.trim_end_matches('/');
                path == entry
                    || path
                        .strip_prefix(entry)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
    };
    let whole = changed.split('\0').any(listed);
    (!whole).then_some(anchor)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn commit(dir: &Path, path: &str, text: &str) -> String {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), text).unwrap();
        run(dir, &["add", path]);
        run(dir, &["commit", "--quiet", "-m", text]);
        run(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn the_anchor_is_what_the_default_branch_holds_and_nothing_where_a_listed_path_moved() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir_all(&source).unwrap();
        run(&source, &["init", "--quiet", "-b", "trunk"]);
        let first = commit(&source, "a", "first");
        let second = commit(&source, "a", "second");
        run(&source, &["checkout", "--quiet", "-b", "batch"]);
        let batch = commit(&source, "b", "batch");
        let judge = commit(&source, "gate/signers", "judge");
        let manifest = commit(&source, ".ci/ccid.toml", "manifest");
        run(&source, &["checkout", "--quiet", "--orphan", "alone"]);
        let alone = commit(&source, "c", "alone");

        let clone = dir.path().join("clone");
        let url = format!("file://{}", source.display());
        run(dir.path(), &["clone", "--quiet", &url, "clone"]);
        let whole_on = vec!["gate/".to_owned()];
        let pace = Pace::default();
        let event = |before: &str, after: &str| json!({"before": before, "after": after, "repository": {"default_branch": "trunk"}});
        let find = |sha: &str, event: &serde_json::Value, git_ref: &str| {
            find(&clone, sha, Some(event), git_ref, &whole_on, "", &pace)
        };
        let zeros = "0".repeat(40);
        // a batch or branch: the merge base with the default branch, whatever the event calls the previous tip
        let new = event(&zeros, &batch);
        assert_eq!(find(&batch, &new, "refs/heads/batch"), Some(second.clone()));
        // the default branch, also with a previous tip that is an ancestor: the whole history
        let push = event(&first, &second);
        assert_eq!(find(&second, &push, "refs/heads/trunk"), None);
        // no anchor: a commit with no base, a tag, an event that names no default branch
        let lone = event(&zeros, &alone);
        assert_eq!(find(&alone, &lone, "refs/heads/alone"), None);
        assert_eq!(find(&batch, &new, "refs/tags/v1"), None);
        let unnamed = json!({"before": first, "after": batch});
        assert_eq!(find(&batch, &unnamed, "refs/heads/batch"), None);
        // a path of the list, or the manifest, differs from the anchor
        for sha in [&judge, &manifest] {
            assert_eq!(find(sha, &event(&zeros, sha), "refs/heads/batch"), None);
        }
    }
}
