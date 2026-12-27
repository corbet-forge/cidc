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
}

/// The id of the queue's run whose green verdict stands for `push`, or `None`: compute. `get` answers a path below the
/// repository's API (`actions/...`), `None` when the forge cannot be asked.
pub(crate) fn green_batch_run(push: &Push, get: impl Fn(&str) -> Option<String>) -> Option<u64> {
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
    let field = |run: &Value, name: &str| run.get(name).and_then(Value::as_str).map(str::to_owned);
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
    // A run is also "success" when its job was skipped: the job itself must have succeeded, and no other job of it failed.
    let jobs: Value = serde_json::from_str(&get(&format!("actions/runs/{id}/jobs"))?).ok()?;
    let jobs = jobs.as_array()?;
    let green = |job: &Value| field(job, "status").as_deref() == Some("success");
    (jobs.iter().all(green)
        && jobs
            .iter()
            .any(|job| field(job, "name").as_deref() == Some(push.job)))
    .then_some(id)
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
        }
    }

    fn run(id: u64, status: &str) -> Value {
        json!({"id": id, "workflow_id": "verify.yml", "commit_sha": SHA, "trigger_event": "workflow_dispatch",
               "prettyref": "queue-batch/10683900-1", "status": status})
    }

    fn ask(push: &Push, runs: &[Value], jobs: Value) -> Option<u64> {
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

    #[test]
    fn the_queues_green_run_of_this_commit_and_workflow_stands_for_the_push() {
        assert_eq!(ask(&push(), &[run(7, "success")], jobs("success")), Some(7));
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
        assert_eq!(ask(&push(), &runs, jobs("success")), Some(9));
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
}
