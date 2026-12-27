//! `reuse_batch_verdict = true`: a push of a commit to the default branch that the landing queue already checked. The queue
//! dispatches the workflow on `queue-batch/<...>` and lands that very commit, so the run of the push would compute the same
//! answer again. It ends at once instead, naming the queue's run. Only the forge's own record of runs and jobs is read (no
//! commit status: whoever holds a token can post one), and everything that is not plainly that green run computes as before.

use serde_json::Value;

/// The branches the queue dispatches its batch checks on.
const BATCH_REFS: &str = "queue-batch/";

/// What the run that may reuse a verdict is.
pub(crate) struct Push<'a> {
    pub event: &'a str,
    pub git_ref: &'a str,
    /// From the event payload (`repository.default_branch`).
    pub default_branch: Option<&'a str>,
    pub sha: &'a str,
    /// The workflow file of this run.
    pub workflow: Option<&'a str>,
    pub job: &'a str,
    /// For a job that reads the push range (`history`): `Some` with the push's `before`, `Some(None)` when the event names
    /// none (a new branch). `None`: the job reads no range.
    pub range: Option<Option<&'a str>>,
}

/// The queue's run a person can open: the forge's own address of it (its web address counts per repository, not by the
/// run's id) and when it ended.
#[derive(Debug, PartialEq)]
pub(crate) struct Green {
    pub url: String,
    pub ended: String,
}

/// The queue's run whose green verdict stands for `push`, or `None`: compute. `get` answers a path below the repository's
/// API (`actions/...`), `None` when the forge cannot be asked. The same commit holds the same workflow files, so a run of
/// the same file name on the same commit ran the same workflow.
pub(crate) fn green_batch_run(push: &Push, get: impl Fn(&str) -> Option<String>) -> Option<Green> {
    let branch = push.git_ref.strip_prefix("refs/heads/")?;
    if push.event != "push" || Some(branch) != push.default_branch {
        return None;
    }
    let workflow = push.workflow?;
    let list: Value = serde_json::from_str(&get(&format!(
        "actions/runs?head_sha={}&page=1&limit=50",
        push.sha
    ))?)
    .ok()?;
    let runs = list.get("workflow_runs")?.as_array()?;
    // A list cut short may hide a newer red run.
    if list.get("total_count")?.as_u64()? != runs.len() as u64 {
        return None;
    }
    // The newest batch run of this workflow on exactly this commit decides: a red one after a green one computes.
    let newest = runs
        .iter()
        .filter(|run| {
            field(run, "commit_sha").as_deref() == Some(push.sha)
                && field(run, "workflow_id").as_deref() == Some(workflow)
                && field(run, "trigger_event").as_deref() == Some("workflow_dispatch")
                && field(run, "prettyref").is_some_and(|name| name.starts_with(BATCH_REFS))
        })
        .max_by_key(|run| run.get("id").and_then(Value::as_u64))?;
    if field(newest, "status").as_deref() != Some("success") {
        return None;
    }
    let id = newest.get("id")?.as_u64()?;
    let found = Green {
        url: field(newest, "html_url")?,
        ended: field(newest, "stopped")?,
    };
    // A run is also "success" when its job was skipped: the job itself must have succeeded, and no other job of it failed.
    let jobs: Value = serde_json::from_str(&get(&format!("actions/runs/{id}/jobs"))?).ok()?;
    let jobs = jobs.as_array()?;
    let green = |job: &Value| field(job, "status").as_deref() == Some("success");
    (jobs.iter().all(green)
        && jobs
            .iter()
            .any(|job| field(job, "name").as_deref() == Some(push.job)))
    .then_some(())?;
    if let Some(before) = push.range {
        if !before.is_some_and(|before| same_range(push, before, newest, runs, &get)) {
            eprintln!("ccid job-run: the queue's run of this commit is green, but the push's `before` is not provably the main it judged the range from; computing");
            return None;
        }
    }
    Some(found)
}

/// Did the queue's run `batch` judge `before..sha`? It judges the range from where the main branch stands while it runs.
/// The forge's record shows that this was `before`: a push run of this workflow on `before` existed before the batch run
/// was made (main stood there or further already), the batch run ended before the push of this commit, whose `before` is
/// the same commit (main had not moved past it), and main only moves forward (`before` is an ancestor of `sha`, so the
/// push was not forced). Anything missing answers no.
fn same_range(
    push: &Push,
    before: &str,
    batch: &Value,
    runs: &[Value],
    get: &impl Fn(&str) -> Option<String>,
) -> bool {
    let on_main = |run: &Value, sha: &str| {
        field(run, "commit_sha").as_deref() == Some(sha)
            && field(run, "workflow_id").as_deref() == push.workflow
            && field(run, "trigger_event").as_deref() == Some("push")
            && field(run, "prettyref").as_deref() == push.default_branch
    };
    let (Some(made), Some(ended)) = (time(batch, "created"), time(batch, "stopped")) else {
        return false;
    };
    let pushed = runs
        .iter()
        .filter(|run| on_main(run, push.sha))
        .map(|run| time(run, "created"))
        .collect::<Option<Vec<_>>>()
        .and_then(|times| times.into_iter().min());
    if !pushed.is_some_and(|pushed| ended <= pushed) {
        return false;
    }
    let forward = get(&history_of(push.sha)).is_some_and(|json| lists_commit(&json, before));
    forward
        && get(&format!("actions/runs?head_sha={before}&page=1&limit=50"))
            .and_then(|json| serde_json::from_str::<Value>(&json).ok())
            .and_then(|list| {
                Some(list.get("workflow_runs")?.as_array()?.iter().any(|run| {
                    on_main(run, before) && time(run, "created").is_some_and(|there| there < made)
                }))
            })
            .unwrap_or(false)
}

fn field(run: &Value, name: &str) -> Option<String> {
    run.get(name).and_then(Value::as_str).map(str::to_owned)
}

/// A time of the record in the one form that compares as text (`2026-12-27T03:06:26Z`).
fn time(run: &Value, name: &str) -> Option<String> {
    field(run, name).filter(|time| time.len() == 20 && time.ends_with('Z'))
}

/// The question to the forge whose answer [`lists_commit`] reads: the history of `tip`, newest first.
///
/// Not `compare/{tip}...{sha}`: with the token of a job the forge answers 404 to that for a private repository (history
/// push runs on 2026-12-27), as if nothing were contained in anything.
pub(crate) fn history_of(tip: &str) -> String {
    format!("commits?sha={tip}&limit=50&stat=false&verification=false&files=false")
}

/// Is `sha` the tip or an ancestor of it? The answer to [`history_of`] lists only such commits. Unreadable, or further
/// back than the listed ones: false.
pub(crate) fn lists_commit(json: &str, sha: &str) -> bool {
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|doc| {
            let commits = doc.as_array()?;
            Some(
                commits
                    .iter()
                    .any(|c| field(c, "sha").as_deref() == Some(sha)),
            )
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHA: &str = "4a2d36d70dbc4a5f2c60ad31b0497a646249d1b4";

    fn push() -> Push<'static> {
        Push {
            event: "push",
            git_ref: "refs/heads/main",
            default_branch: Some("main"),
            sha: SHA,
            workflow: Some("verify.yml"),
            job: "verify",
            range: None,
        }
    }

    fn run(id: u64, status: &str) -> Value {
        json!({"id": id, "workflow_id": "verify.yml", "commit_sha": SHA, "trigger_event": "workflow_dispatch",
               "prettyref": "queue-batch/10683900-1", "status": status,
               "html_url": format!("https://forge.example/o/r/actions/runs/{id}0"), "stopped": "2026-12-27T03:06:26Z"})
    }

    fn ask(push: &Push, runs: &[Value], jobs: Value) -> Option<Green> {
        let list = json!({"total_count": runs.len(), "workflow_runs": runs}).to_string();
        green_batch_run(push, |path| {
            Some(if path.ends_with("/jobs") {
                jobs.to_string()
            } else {
                list.clone()
            })
        })
    }

    fn jobs(status: &str) -> Value {
        json!([{"name": "verify", "status": status}])
    }

    fn found(id: u64) -> Option<Green> {
        Some(Green {
            url: format!("https://forge.example/o/r/actions/runs/{id}0"),
            ended: "2026-12-27T03:06:26Z".into(),
        })
    }

    #[test]
    fn the_queues_green_run_of_this_commit_and_workflow_stands_for_the_push() {
        assert_eq!(
            ask(&push(), &[run(7, "success")], jobs("success")),
            found(7)
        );
    }

    /// What `cidq` 0.2.7 starts: `workflow_dispatch` on `queue-batch/<queue run>-<sequence>`, one run per workflow of
    /// `QUEUE_CI_WORKFLOWS`. The `queue-push` script before it used the same form.
    #[test]
    fn the_batch_runs_of_cidq_are_recognized() {
        for name in ["queue-batch/10683900-5", "queue-batch/cidq-20261227T0306-1"] {
            let mut batch = run(7, "success");
            batch["prettyref"] = json!(name);
            assert_eq!(ask(&push(), &[batch], jobs("success")), found(7), "{name}");
        }
    }

    #[test]
    fn a_run_without_an_address_or_an_end_computes() {
        for name in ["html_url", "stopped"] {
            let mut unclear = run(7, "success");
            unclear.as_object_mut().unwrap().remove(name);
            assert_eq!(ask(&push(), &[unclear], jobs("success")), None, "{name}");
        }
    }

    #[test]
    fn anything_but_a_push_to_the_default_branch_computes() {
        let green = [run(7, "success")];
        for other in [
            Push {
                event: "workflow_dispatch",
                ..push()
            },
            Push {
                event: "pull_request",
                ..push()
            },
            Push {
                git_ref: "refs/heads/queue-batch/1-1",
                ..push()
            },
            Push {
                git_ref: "refs/tags/main",
                ..push()
            },
            Push {
                default_branch: None,
                ..push()
            },
            Push {
                workflow: None,
                ..push()
            },
        ] {
            assert_eq!(ask(&other, &green, jobs("success")), None);
        }
    }

    /// Another workflow file on the batch than on main is another check, also on the same commit.
    #[test]
    fn another_commit_workflow_event_or_branch_computes() {
        for (name, value) in [
            ("commit_sha", "0000000000000000000000000000000000000001"),
            ("workflow_id", "render.yml"),
            ("trigger_event", "push"),
            ("prettyref", "cq/queue-batch/x"),
        ] {
            let mut other = run(7, "success");
            other[name] = json!(value);
            assert_eq!(ask(&push(), &[other], jobs("success")), None, "{name}");
        }
        assert_eq!(ask(&push(), &[], jobs("success")), None);
    }

    #[test]
    fn a_run_or_job_that_is_not_green_computes() {
        // "running" and "waiting" are also what a rerun of a green run shows while it is under way.
        for status in ["failure", "cancelled", "skipped", "running", "waiting"] {
            assert_eq!(
                ask(&push(), &[run(7, status)], jobs("success")),
                None,
                "run {status}"
            );
            assert_eq!(
                ask(&push(), &[run(7, "success")], jobs(status)),
                None,
                "job {status}"
            );
        }
        assert_eq!(ask(&push(), &[run(7, "success")], json!([])), None);
        assert_eq!(
            ask(
                &push(),
                &[run(7, "success")],
                json!([{"name": "other", "status": "success"}])
            ),
            None
        );
    }

    #[test]
    fn the_newest_batch_run_decides() {
        let runs = [run(9, "failure"), run(7, "success")];
        assert_eq!(ask(&push(), &runs, jobs("success")), None);
        let runs = [run(7, "failure"), run(9, "success")];
        assert_eq!(ask(&push(), &runs, jobs("success")), found(9));
    }

    const BEFORE: &str = "90c0f5d2f0976ca91501ff387c29cb24bda65c7e";

    fn at(mut run: Value, created: &str, stopped: &str) -> Value {
        run["created"] = json!(created);
        run["stopped"] = json!(stopped);
        run
    }

    fn pushed(id: u64, sha: &str, created: &str) -> Value {
        let mut push = at(run(id, "success"), created, created);
        push["commit_sha"] = json!(sha);
        push["trigger_event"] = json!("push");
        push["prettyref"] = json!("main");
        push
    }

    /// The record of a landing: the push of `before`, then the batch run, then the push of the commit.
    #[derive(Clone)]
    struct Record {
        before: Option<Vec<Value>>,
        runs: Vec<Value>,
        history: Option<String>,
    }

    fn record() -> Record {
        Record {
            before: Some(vec![pushed(3, BEFORE, "2026-12-27T01:00:00Z")]),
            runs: vec![
                pushed(8, SHA, "2026-12-27T03:10:00Z"),
                at(
                    run(7, "success"),
                    "2026-12-27T03:00:00Z",
                    "2026-12-27T03:05:00Z",
                ),
            ],
            history: Some(json!([{"sha": SHA}, {"sha": BEFORE}]).to_string()),
        }
    }

    fn judged(record: &Record, before: Option<&'static str>) -> bool {
        let list =
            |runs: &[Value]| json!({"total_count": runs.len(), "workflow_runs": runs}).to_string();
        let push = Push {
            range: Some(before),
            ..push()
        };
        green_batch_run(&push, |path| {
            if path.ends_with("/jobs") {
                Some(jobs("success").to_string())
            } else if path.starts_with("commits?sha=") {
                record.history.clone()
            } else if path.contains(BEFORE) {
                record.before.as_deref().map(list)
            } else {
                Some(list(&record.runs))
            }
        })
        .is_some()
    }

    #[test]
    fn a_job_that_reads_the_push_range_reuses_when_before_is_the_main_the_batch_judged_from() {
        assert!(judged(&record(), Some(BEFORE)));
    }

    #[test]
    fn a_before_the_batch_was_not_judged_from_computes() {
        // main reached `before` only after the batch run was made
        let mut late = record();
        late.before = Some(vec![pushed(3, BEFORE, "2026-12-27T03:01:00Z")]);
        assert!(!judged(&late, Some(BEFORE)));
        // `before` never was the tip of a push this workflow saw, or only on another branch or workflow
        let mut unseen = record();
        unseen.before = Some(vec![]);
        assert!(!judged(&unseen, Some(BEFORE)));
        for (name, value) in [
            ("prettyref", "topic"),
            ("workflow_id", "render.yml"),
            ("trigger_event", "workflow_dispatch"),
        ] {
            let mut other = pushed(3, BEFORE, "2026-12-27T01:00:00Z");
            other[name] = json!(value);
            let mut elsewhere = record();
            elsewhere.before = Some(vec![other]);
            assert!(!judged(&elsewhere, Some(BEFORE)), "{name}");
        }
    }

    #[test]
    fn a_missing_before_or_the_first_push_of_a_branch_computes() {
        assert!(!judged(&record(), None));
    }

    #[test]
    fn a_batch_run_that_ended_after_the_push_or_a_forced_push_computes() {
        // run again after the landing, it saw another main
        let mut rerun = record();
        rerun.runs[1]["stopped"] = json!("2026-12-27T03:11:00Z");
        assert!(!judged(&rerun, Some(BEFORE)));
        let mut forced = record();
        forced.history = Some(json!([{"sha": SHA}]).to_string());
        assert!(!judged(&forced, Some(BEFORE)));
    }

    #[test]
    fn a_range_the_forge_does_not_answer_for_computes() {
        let mut silent = record();
        silent.before = None;
        assert!(!judged(&silent, Some(BEFORE)));
        let mut compare = record();
        compare.history = None;
        assert!(!judged(&compare, Some(BEFORE)));
        // no run of this push in the list, or a time in a form that does not compare
        let mut alone = record();
        alone.runs.remove(0);
        assert!(!judged(&alone, Some(BEFORE)));
        let mut zone = record();
        zone.runs[1]["created"] = json!("2026-12-27T04:00:00+01:00");
        assert!(!judged(&zone, Some(BEFORE)));
    }

    #[test]
    fn a_forge_that_does_not_answer_plainly_computes() {
        assert_eq!(green_batch_run(&push(), |_| None), None);
        assert_eq!(green_batch_run(&push(), |_| Some("<html>".into())), None);
        // more runs than the answer holds
        let cut = json!({"total_count": 51, "workflow_runs": [run(7, "success")]}).to_string();
        assert_eq!(green_batch_run(&push(), |_| Some(cut.clone())), None);
        // the runs answer, the jobs do not
        let list = json!({"total_count": 1, "workflow_runs": [run(7, "success")]}).to_string();
        let get = |path: &str| (!path.ends_with("/jobs")).then(|| list.clone());
        assert_eq!(green_batch_run(&push(), get), None);
    }

    #[test]
    fn only_a_tip_that_contains_the_commit_may_supersede_it() {
        let history = r#"[{"sha":"tip"},{"sha":"old"}]"#;
        assert!(lists_commit(history, "old") && lists_commit(history, "tip"));
        assert!(
            !lists_commit(history, "new"),
            "the commit has work the tip lacks (an ancestor tip, or a forced branch)"
        );
        for unreadable in ["[]", "{}", "garbage", r#"{"message":"not found"}"#] {
            assert!(!lists_commit(unreadable, "old"), "{unreadable}");
        }
    }
}
