//! Offline parity with `ci-gate.test.sh` and `ci-gate-render.test.sh`: a
//! tiny `std::net::TcpListener` loopback mock Forgejo server answers
//! canned statuses / Actions runs / commits, and the binary runs against
//! it. Every scenario of both shell suites appears here with its exact
//! verdict line and exit code (path-dependent values like `waited=` are
//! matched by prefix, exactly as the shell tests `grep -q` them).

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const PARENT: &str = "89abcdef0123456789abcdef0123456789abcdef";
const GRAND: &str = "fedcba9876543210fedcba9876543210fedcba98";
const C1: &str = "1111111111111111111111111111111111111111";
const C2: &str = "2222222222222222222222222222222222222222";
const C3: &str = "3333333333333333333333333333333333333333";

#[derive(Clone, Default)]
struct Mock {
    // sha -> statuses JSON body; falls back to "[]"
    statuses: Arc<Mutex<Vec<(String, String)>>>,
    // sha -> workflow_runs JSON body
    runs: Arc<Mutex<Vec<(String, String)>>>,
    // sha -> git/commits JSON body
    commits: Arc<Mutex<Vec<(String, String)>>>,
    // commit list body for commits?sha=main
    commit_list: Arc<Mutex<String>>,
    // every request line, for assertions
    log: Arc<Mutex<Vec<String>>>,
}

fn set(map: &Arc<Mutex<Vec<(String, String)>>>, key: &str, value: &str) {
    let mut guard = map.lock().unwrap();
    guard.retain(|(k, _)| k != key);
    guard.push((key.to_string(), value.to_string()));
}

fn get(map: &Arc<Mutex<Vec<(String, String)>>>, key: &str) -> Option<String> {
    map.lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

impl Mock {
    fn body(&self, path: &str) -> String {
        // The binary addresses <api>/statuses/... where <api> ends in
        // /api/v1/repos/o/r, so match the tail segment, not the prefix.
        let tail = path.split("/repos/o/r").nth(1).unwrap_or(path);
        if let Some(sha) = tail
            .strip_prefix("/statuses/")
            .and_then(|rest| rest.split('?').next())
        {
            return get(&self.statuses, sha).unwrap_or_else(|| "[]".to_string());
        }
        if tail.starts_with("/actions/runs") {
            let sha = path
                .split("head_sha=")
                .nth(1)
                .and_then(|rest| rest.split('&').next())
                .unwrap_or("");
            return get(&self.runs, sha).unwrap_or_else(|| "{\"workflow_runs\":[]}".to_string());
        }
        if let Some(sha) = tail.strip_prefix("/git/commits/") {
            return get(&self.commits, sha).unwrap_or_default();
        }
        if tail.starts_with("/commits?") {
            return self.commit_list.lock().unwrap().clone();
        }
        "[]".to_string()
    }

    fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mock = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mock = mock.clone();
                thread::spawn(move || {
                    let mut buf = vec![0u8; 65536];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let line = text.lines().next().unwrap_or("").to_string();
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    mock.log.lock().unwrap().push(text.clone());
                    let body = mock.body(&path);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        format!("http://{addr}/api/v1/repos/o/r")
    }

    fn requests(&self) -> String {
        self.log.lock().unwrap().join("\n")
    }
}

fn status(id: u64, context: &str, state: &str, pipeline: &str) -> String {
    format!(
        "{{\"id\":{id},\"context\":\"{context}\",\"status\":\"{state}\",\"target_url\":\"https://crow.invalid/repos/1/pipeline/{pipeline}/1\"}}"
    )
}

fn statuses_json(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}

struct Harness {
    mock: Mock,
    api: String,
    dir: PathBuf,
}

impl Harness {
    fn new(tag: &str) -> Harness {
        let mock = Mock::default();
        let api = mock.serve();
        let dir = std::env::temp_dir().join(format!(
            "cigate-test-{}-{tag}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        fs::write(&token, "secret-token-value\n").unwrap();
        Harness { mock, api, dir }
    }

    fn run(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        self.run_in(args, envs, &self.dir)
    }

    fn run_in(&self, args: &[&str], envs: &[(&str, &str)], cwd: &PathBuf) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
        for name in [
            "FLEET_CI_GATE_API",
            "FLEET_CI_GATE_EVENT",
            "FLEET_CI_GATE_CONTEXT",
            "FLEET_CI_GATE_URL",
            "FLEET_CI_GATE_CONTEXT_MAP",
            "FLEET_CI_GATE_WORKFLOWS",
            "FLEET_CI_GATE_ALSO",
            "FLEET_CI_GATE_NONE_GRACE",
            "FLEET_CI_GATE_TIMEOUT",
            "FLEET_CI_GATE_INTERVAL",
            "FLEET_CI_GATE_RENDER_WORKFLOW",
            "FLEET_RENDER_FRESH_WAIT",
            "FLEET_CI_HOST_GATE",
            "NIXDEPLOY_HOSTS",
            "CHECKS_CACHED",
            "CI_PIPELINE_EVENT",
            "CI_PIPELINE_NUMBER",
            "FORGEJO_TOKEN_FILE",
            "CI_CREDENTIALS_DIR",
        ] {
            cmd.env_remove(name);
        }
        cmd.env("FLEET_CI_GATE_API", &self.api)
            .env("FLEET_CI_GATE_INTERVAL", "0")
            .env("FLEET_CI_GATE_TIMEOUT", "60")
            .env("FORGEJO_TOKEN_FILE", self.dir.join("token"))
            .env("CI_PIPELINE_NUMBER", "42")
            .env("CI_PIPELINE_EVENT", "push")
            .current_dir(cwd);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.args(args).output().unwrap()
    }

    fn wait(&self, sha: &str, envs: &[(&str, &str)]) -> Output {
        self.run(&["wait", sha], envs)
    }
}

impl Drop for Harness {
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
fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn set_statuses(h: &Harness, sha: &str, body: &str) {
    set(&h.mock.statuses, sha, body);
}
fn set_runs(h: &Harness, sha: &str, body: &str) {
    set(&h.mock.runs, sha, body);
}
fn set_commit(h: &Harness, sha: &str, message: &str, parent: &str) {
    let body = format!(
        "{{\"commit\":{{\"message\":{}}},\"parents\":[{{\"sha\":\"{parent}\"}}]}}",
        serde_json::to_string(message).unwrap()
    );
    set(&h.mock.commits, sha, &body);
}

#[test]
fn skipped_event_asks_nothing() {
    let h = Harness::new("skipped");
    let o = h.wait(SHA, &[("CI_PIPELINE_EVENT", "tag")]);
    assert_eq!(code(&o), 0);
    assert!(out(&o).contains("CI_GATE_SKIPPED event=tag"), "{}", out(&o));
    thread::sleep(Duration::from_millis(50));
    assert!(
        h.mock.requests().is_empty(),
        "requests: {}",
        h.mock.requests()
    );
}

#[test]
fn malformed_revision_is_refused() {
    let h = Harness::new("malformed");
    let o = h.wait("abc", &[]);
    assert_eq!(code(&o), 2);
    assert!(
        err(&o).contains("ci gate: not a full commit id: abc"),
        "{}",
        err(&o)
    );
    let o = h.wait("XYZ!", &[]);
    assert_eq!(code(&o), 2);
    assert!(
        err(&o).contains("ci gate: not a commit id: 'XYZ!'"),
        "{}",
        err(&o)
    );
}

#[test]
fn success_of_this_run_passes_and_token_travels_in_header() {
    let h = Harness::new("success");
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            status(1, "ci/crow/push/ci", "pending", "42"),
            status(2, "ci/crow/push/fleet-build", "pending", "42"),
            status(3, "ci/crow/push/ci", "success", "42"),
        ]),
    );
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("CI_GATE_PASSED context=ci/crow/push/ci"),
        "{}",
        out(&o)
    );
    let req = h.mock.requests();
    assert!(
        req.to_lowercase()
            .contains("authorization: token secret-token-value"),
        "{req}"
    );
    let want = format!("/statuses/{SHA}?limit=50&page=1");
    assert!(req.contains(&want), "{req}");
    // The token is never on a command line (the binary has none) and never printed.
    assert!(!out(&o).contains("secret-token-value"));
    assert!(!err(&o).contains("secret-token-value"));
}

#[test]
fn failure_of_this_run_fails_at_once() {
    let h = Harness::new("failure");
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            status(1, "ci/crow/push/ci", "success", "41"),
            status(2, "ci/crow/push/ci", "pending", "42"),
            status(3, "ci/crow/push/ci", "failure", "42"),
        ]),
    );
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("CI_GATE_FAILED"), "{}", err(&o));
    assert!(err(&o).contains("state=failure"), "{}", err(&o));
}

#[test]
fn only_older_run_success_times_out() {
    let h = Harness::new("older");
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            status(1, "ci/crow/push/ci", "success", "41"),
            status(2, "ci/crow/push/ci", "pending", "42"),
        ]),
    );
    let o = h.wait(SHA, &[("FLEET_CI_GATE_TIMEOUT", "0")]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("CI_GATE_TIMEOUT"), "{}", err(&o));
    assert!(err(&o).contains("state=pending"), "{}", err(&o));
    // no status at all: wait, never pass
    set_statuses(&h, SHA, "[]");
    let o = h.wait(SHA, &[("FLEET_CI_GATE_TIMEOUT", "0")]);
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("state=none"), "{}", err(&o));
}

#[test]
fn newest_status_may_be_on_second_page() {
    let h = Harness::new("pages");
    // The mock serves the same body for any page; 50 filler entries force page 2,
    // and page 2 serves the same body again, so the confirming success ids are on
    // page 2 of the shell test and stay the newest here.
    let mut items: Vec<String> = (1..=50)
        .map(|i| status(i, "ci/crow/push/fleet-build", "pending", "42"))
        .collect();
    items.push(status(51, "ci/crow/push/ci", "pending", "42"));
    items.push(status(52, "ci/crow/push/ci", "success", "42"));
    set_statuses(&h, SHA, &statuses_json(&items));
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("CI_GATE_PASSED"), "{}", out(&o));
    let req = h.mock.requests();
    let want2 = format!("/statuses/{SHA}?limit=50&page=2");
    assert!(req.contains(&want2), "{req}");
}

#[test]
fn another_engine_context_and_no_run_url() {
    let h = Harness::new("engine");
    set_statuses(
        &h,
        SHA,
        "[{\"id\":7,\"context\":\"ci / checks (push)\",\"status\":\"success\",\"target_url\":\"https://forge.invalid/o/r/actions/runs/9\"}]",
    );
    let o = h.wait(
        SHA,
        &[
            ("FLEET_CI_GATE_CONTEXT", "ci / checks (push)"),
            ("FLEET_CI_GATE_URL", ""),
            ("CI_PIPELINE_NUMBER", ""),
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("CI_GATE_PASSED"), "{}", out(&o));
}

#[test]
fn dispatched_run_satisfies_but_failure_status_blocks() {
    let h = Harness::new("dispatched");
    set_statuses(&h, SHA, "[]");
    set_runs(
        &h,
        SHA,
        "{\"workflow_runs\":[{\"workflow_id\":\"ci.yml\",\"status\":\"success\"}]}",
    );
    let o = h.wait(
        SHA,
        &[
            ("FLEET_CI_GATE_CONTEXT", "ci / ci-verdict (push)"),
            ("FLEET_CI_GATE_URL", ""),
            ("CI_PIPELINE_NUMBER", ""),
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("CI_GATE_PASSED"), "{}", out(&o));

    set_statuses(
        &h,
        SHA,
        "[{\"id\":8,\"context\":\"ci / ci-verdict (push)\",\"status\":\"failure\",\"target_url\":\"\"}]",
    );
    let o = h.wait(
        SHA,
        &[
            ("FLEET_CI_GATE_CONTEXT", "ci / ci-verdict (push)"),
            ("FLEET_CI_GATE_URL", ""),
            ("CI_PIPELINE_NUMBER", ""),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));

    set_statuses(&h, SHA, "[]");
    set_runs(
        &h,
        SHA,
        "{\"workflow_runs\":[{\"workflow_id\":\"render-fresh.yml\",\"status\":\"success\"},{\"workflow_id\":\"ci.yml\",\"status\":\"failure\"}]}",
    );
    let o = h.wait(
        SHA,
        &[
            ("FLEET_CI_GATE_CONTEXT", "ci / ci-verdict (push)"),
            ("FLEET_CI_GATE_URL", ""),
            ("CI_PIPELINE_NUMBER", ""),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
}

#[test]
fn cron_waits_for_push_run_through_skip_parents() {
    let h = Harness::new("cron");
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            status(1, "ci/crow/push/ci", "pending", "40"),
            status(2, "ci/crow/push/ci", "success", "40"),
            status(3, "ci/crow/cron/ci", "success", "43"),
        ]),
    );
    let o = h.wait(SHA, &[("CI_PIPELINE_EVENT", "cron")]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains(&format!(
            "CI_GATE_PASSED context=ci/crow/push/ci sha={SHA} checked={SHA}"
        )),
        "{}",
        out(&o)
    );

    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            status(1, "ci/crow/push/ci", "pending", "40"),
            status(2, "ci/crow/cron/ci", "success", "43"),
        ]),
    );
    let o = h.wait(
        SHA,
        &[
            ("CI_PIPELINE_EVENT", "cron"),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
        ],
    );
    assert_eq!(code(&o), 1);
    assert!(err(&o).contains("CI_GATE_TIMEOUT"), "{}", err(&o));
    assert!(err(&o).contains("state=pending"), "{}", err(&o));

    set_statuses(&h, SHA, "[]");
    set_commit(&h, SHA, "render: regenerate [skip ci]\n", PARENT);
    set_statuses(
        &h,
        PARENT,
        &statuses_json(&[status(1, "ci/crow/push/ci", "success", "39")]),
    );
    let o = h.wait(SHA, &[("CI_PIPELINE_EVENT", "cron")]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains(&format!("CI skips {SHA}; checking its parent {PARENT}")),
        "{}",
        out(&o)
    );
    assert!(
        out(&o).contains(&format!("checked={PARENT}")),
        "{}",
        out(&o)
    );

    set_statuses(&h, SHA, "[]");
    set_commit(&h, SHA, "render [ci skip]", PARENT);
    set_statuses(
        &h,
        PARENT,
        &statuses_json(&[status(1, "ci/crow/push/ci", "failure", "39")]),
    );
    let o = h.wait(SHA, &[("CI_PIPELINE_EVENT", "cron")]);
    assert_eq!(code(&o), 1);
    assert!(
        err(&o).contains(&format!("checked={PARENT} state=failure")),
        "{}",
        err(&o)
    );

    set_statuses(&h, SHA, "[]");
    set_commit(&h, SHA, "a source change", GRAND);
    let o = h.wait(
        SHA,
        &[
            ("CI_PIPELINE_EVENT", "cron"),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
        ],
    );
    assert_eq!(code(&o), 1);
    assert!(
        err(&o).contains("CI_GATE_TIMEOUT")
            && err(&o).contains(&format!("checked={SHA} state=none")),
        "{}",
        err(&o)
    );
}

#[test]
fn missing_api_fails_closed() {
    let _h = Harness::new("noapi");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
    cmd.env_remove("FLEET_CI_GATE_API")
        .env("FLEET_CI_GATE_INTERVAL", "0")
        .env("FLEET_CI_GATE_TIMEOUT", "60")
        .env("CI_PIPELINE_NUMBER", "42")
        .env("CI_PIPELINE_EVENT", "push")
        .args(["wait", SHA]);
    let o = cmd.output().unwrap();
    assert_eq!(code(&o), 2);
    assert!(
        err(&o).contains("FLEET_CI_GATE_API is required"),
        "{}",
        err(&o)
    );

    for sub in ["render-state", "newer-green"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
        cmd.env_remove("FLEET_CI_GATE_API")
            .env("FLEET_CI_GATE_INTERVAL", "0")
            .env("CI_PIPELINE_NUMBER", "42")
            .env("CI_PIPELINE_EVENT", "push")
            .args([sub, SHA]);
        let o = cmd.output().unwrap();
        assert_eq!(code(&o), 2, "{sub}");
        assert!(
            err(&o).contains("FLEET_CI_GATE_API is required"),
            "{}",
            err(&o)
        );
    }
}

fn render_status(id: u64, workflow: &str, state: &str) -> String {
    status(id, &format!("ci/crow/push/{workflow}"), state, "42")
}

fn render_statuses(h: &Harness, ci: &str, render: Option<&str>) {
    let mut items = vec![render_status(1, "ci", ci)];
    if let Some(state) = render {
        items.push(render_status(2, "render-fresh", state));
    }
    set_statuses(h, SHA, &statuses_json(&items));
}

#[test]
fn wait_all_both_green_and_stale_render() {
    let h = Harness::new("waitall");
    render_statuses(&h, "success", Some("success"));
    let o = h.run(
        &["wait-all", SHA],
        &[("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh")],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));

    render_statuses(&h, "success", Some("failure"));
    let o = h.run(
        &["wait-all", SHA],
        &[("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh")],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    let joined = format!("{}{}", out(&o), err(&o));
    assert!(
        joined.contains("CI_GATE_FAILED context=ci/crow/push/render-fresh"),
        "{joined}"
    );
    // fleet-render's gate (ci only) passes; the default gate_all passes.
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let o = h.run(&["wait-all", SHA], &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
}

#[test]
fn wait_all_red_ci_and_absent_render() {
    let h = Harness::new("waitall2");
    render_statuses(&h, "failure", Some("success"));
    let o = h.run(
        &["wait-all", SHA],
        &[("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh")],
    );
    assert_eq!(code(&o), 1);
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 1);
    render_statuses(&h, "failure", Some("failure"));
    let o = h.wait(SHA, &[]);
    assert_eq!(code(&o), 1);

    render_statuses(&h, "success", None);
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh"),
            ("FLEET_CI_GATE_NONE_GRACE", "0"),
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("CI_GATE_ABSENT"), "{}", out(&o));

    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh"),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
            ("FLEET_CI_GATE_NONE_GRACE", "3600"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));

    render_statuses(&h, "success", Some("pending"));
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_WORKFLOWS", "ci render-fresh"),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
            ("FLEET_CI_GATE_NONE_GRACE", "0"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
}

#[test]
fn render_state_and_skips_ci() {
    let h = Harness::new("renderstate");
    let envs: &[(&str, &str)] = &[("FLEET_RENDER_FRESH_WAIT", "0")];
    let state = |h: &Harness| h.run(&["render-state", SHA], envs);
    let skips = |h: &Harness| h.run(&["render-skips-ci", SHA], envs);

    render_statuses(&h, "success", Some("success"));
    let o = state(&h);
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o).trim(), "success");
    assert_eq!(code(&skips(&h)), 0);

    render_statuses(&h, "success", Some("failure"));
    let o = state(&h);
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o).trim(), "failure");
    assert_eq!(code(&skips(&h)), 1);

    render_statuses(&h, "success", Some("pending"));
    let o = state(&h);
    assert_eq!(out(&o).trim(), "pending");
    assert_eq!(code(&skips(&h)), 1);

    render_statuses(&h, "success", None);
    let o = state(&h);
    assert_eq!(out(&o).trim(), "absent");
    assert_eq!(code(&skips(&h)), 0);

    // The render workflow named by FLEET_CI_GATE_RENDER_WORKFLOW.
    let named = |h: &Harness, state: &str| {
        set_statuses(
            h,
            SHA,
            &statuses_json(&[
                render_status(1, "ci", "success"),
                render_status(2, "render", state),
            ]),
        );
    };
    named(&h, "success");
    let o = h.run(
        &["render-skips-ci", SHA],
        &[
            ("FLEET_RENDER_FRESH_WAIT", "0"),
            ("FLEET_CI_GATE_RENDER_WORKFLOW", "render"),
        ],
    );
    assert_eq!(code(&o), 0);
    named(&h, "failure");
    let o = h.run(
        &["render-skips-ci", SHA],
        &[
            ("FLEET_RENDER_FRESH_WAIT", "0"),
            ("FLEET_CI_GATE_RENDER_WORKFLOW", "render"),
        ],
    );
    assert_eq!(code(&o), 1);
}

#[test]
fn third_workflow_is_a_verdict_and_extra_contexts() {
    let h = Harness::new("third");
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[render_status(1, "ci", "success")]),
    );
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_WORKFLOWS", "ci history"),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));

    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            render_status(1, "ci", "success"),
            render_status(2, "history", "success"),
        ]),
    );
    let o = h.run(
        &["wait-all", SHA],
        &[("FLEET_CI_GATE_WORKFLOWS", "ci history")],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));

    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            render_status(1, "ci", "success"),
            render_status(2, "history", "failure"),
        ]),
    );
    let o = h.run(&["extra", SHA], &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let o = h.run(
        &["extra", SHA],
        &[("FLEET_CI_GATE_ALSO", "ci/crow/push/history")],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));

    set_statuses(
        &h,
        SHA,
        &statuses_json(&[
            render_status(1, "ci", "success"),
            render_status(2, "history", "success"),
        ]),
    );
    let o = h.run(
        &["extra", SHA],
        &[("FLEET_CI_GATE_ALSO", "ci/crow/push/history")],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));

    let o = h.run(
        &["extra", SHA],
        &[
            (
                "FLEET_CI_GATE_ALSO",
                "ci/crow/push/history;ci/crow/push/other",
            ),
            ("FLEET_CI_GATE_TIMEOUT", "0"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
}

fn green_map_json() -> String {
    "[{\"id\":1,\"context\":\"ci / ci-verdict (push)\",\"status\":\"success\",\"target_url\":\"\"},{\"id\":2,\"context\":\"render-fresh / render-fresh (push)\",\"status\":\"success\",\"target_url\":\"\"}]"
        .to_string()
}
fn red_json() -> String {
    "[{\"id\":1,\"context\":\"ci / ci-verdict (push)\",\"status\":\"pending\",\"target_url\":\"\"}]"
        .to_string()
}

#[test]
fn newer_green_coalescing() {
    let h = Harness::new("newergreen");
    *h.mock.commit_list.lock().unwrap() =
        format!("[{{\"sha\":\"{C3}\"}},{{\"sha\":\"{C2}\"}},{{\"sha\":\"{C1}\"}}]");
    set_statuses(&h, C2, &green_map_json());
    set_statuses(&h, C3, &red_json());
    set_statuses(&h, C1, &green_map_json());

    let o = h.run(&["newer-green", C1], &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(out(&o).trim(), C2);

    let o = h.run(&["newer-green", C2], &[]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).trim().is_empty());

    set_statuses(&h, C2, &red_json());
    let o = h.run(&["newer-green", C1], &[]);
    assert_eq!(code(&o), 1);

    // A head whose only verdicts are dispatched runs is the newest green.
    *h.mock.commit_list.lock().unwrap() = format!("[{{\"sha\":\"{C3}\"}},{{\"sha\":\"{C2}\"}}]");
    set_statuses(&h, C2, &green_map_json());
    set_statuses(&h, C3, "[]");
    set_runs(
        &h,
        C3,
        "{\"workflow_runs\":[{\"workflow_id\":\"ci.yml\",\"status\":\"success\"},{\"workflow_id\":\"render-fresh.yml\",\"status\":\"success\"}]}",
    );
    let o = h.run(&["newer-green", C2], &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(out(&o).trim(), C3);
}

#[test]
fn newer_green_multi_workflow() {
    let h = Harness::new("newergreenmulti");
    let map = "verify=verify / verify (push);history=history / history (push);render=render / render (push)";
    let multi_green = "[{\"id\":1,\"context\":\"verify / verify (push)\",\"status\":\"success\",\"target_url\":\"\"},{\"id\":2,\"context\":\"history / history (push)\",\"status\":\"success\",\"target_url\":\"\"},{\"id\":3,\"context\":\"render / render (push)\",\"status\":\"success\",\"target_url\":\"\"}]";
    *h.mock.commit_list.lock().unwrap() = format!("[{{\"sha\":\"{C3}\"}},{{\"sha\":\"{C2}\"}}]");
    set_statuses(&h, C2, multi_green);
    set_statuses(
        &h,
        C3,
        "[{\"id\":1,\"context\":\"verify / verify (push)\",\"status\":\"success\",\"target_url\":\"\"},{\"id\":2,\"context\":\"history / history (push)\",\"status\":\"success\",\"target_url\":\"\"}]",
    );
    let envs: &[(&str, &str)] = &[
        ("FLEET_CI_GATE_WORKFLOWS", "verify history render"),
        ("FLEET_CI_GATE_CONTEXT_MAP", map),
    ];
    let o = h.run(&["newer-green", C1], envs);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(out(&o).trim(), C2);

    set_statuses(&h, C3, "[]");
    set_runs(
        &h,
        C3,
        "{\"workflow_runs\":[{\"workflow_id\":\"verify.yml\",\"status\":\"success\"},{\"workflow_id\":\"history.yml\",\"status\":\"success\"},{\"workflow_id\":\"render.yml\",\"status\":\"success\"}]}",
    );
    let o = h.run(&["newer-green", C1], envs);
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o).trim(), C3);

    set_runs(
        &h,
        C3,
        "{\"workflow_runs\":[{\"workflow_id\":\"verify.yml\",\"status\":\"success\"},{\"workflow_id\":\"history.yml\",\"status\":\"failure\"},{\"workflow_id\":\"render.yml\",\"status\":\"success\"},{\"workflow_id\":\"ci.yml\",\"status\":\"success\"},{\"workflow_id\":\"render-fresh.yml\",\"status\":\"success\"}]}",
    );
    let o = h.run(&["newer-green", C1], envs);
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o).trim(), C2);
}

fn write_exe(dir: &std::path::Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn host_gate_setup_cases() {
    let h = Harness::new("hostgate");
    let bin = h.dir.join("hostbin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(
        &bin,
        "nix",
        "#!/bin/sh\nprintf '%s\\n' '{\"hosts\":[\"host-a\",\"outside-1\",\"outside-2\"],\"outside\":[\"outside-1\",\"outside-2\"]}'\n",
    );
    write_exe(
        &bin,
        "checks",
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = --summary ] && out=$2; shift; done\n[ -n \"${HOST_RESULTS:-}\" ] || exit 2\n{ printf '{\"system\":\"x\",\"pass\":false,\"checks\":['; sep=; for r in $HOST_RESULTS; do printf '%s{\"name\":\"host-eval-%s\",\"status\":\"x\",\"pass\":%s,\"drv\":null,\"out\":null}' \"$sep\" \"${r%%:*}\" \"${r##*:}\"; sep=,; done; printf ']}\\n'; } > \"$out\"\nexit 1\n",
    );
    let checks = bin.join("checks").to_string_lossy().into_owned();
    let path_env = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let hosts = |results: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
        for name in [
            "FLEET_CI_HOST_GATE",
            "NIXDEPLOY_HOSTS",
            "CHECKS_CACHED",
            "HOST_RESULTS",
        ] {
            cmd.env_remove(name);
        }
        cmd.env("PATH", &path_env)
            .env("CHECKS_CACHED", &checks)
            .env("HOST_RESULTS", results)
            .args(["host-gate", "flake"]);
        let o = cmd.output().unwrap();
        (o.status.code().unwrap_or(-1), out(&o), err(&o))
    };

    let (rc, stdout, _) = hosts("host-a:true outside-1:true outside-2:true");
    assert_eq!(rc, 0);
    assert!(!stdout.contains("NIXDEPLOY_HOSTS"), "{stdout}");

    let (rc, stdout, stderr) = hosts("host-a:true outside-1:false outside-2:true");
    assert_eq!(rc, 0, "{stdout}{stderr}");
    assert!(stdout.contains("NIXDEPLOY_HOSTS=host-a"), "{stdout}");
    assert!(
        stdout.contains("outside hosts (outside-1 outside-2)"),
        "{stdout}"
    );

    let (rc, _stdout, stderr) = hosts("host-a:false outside-1:true outside-2:true");
    assert_eq!(rc, 1);
    assert!(stderr.contains("nothing may publish"), "{stderr}");

    let (rc, stdout, _) = hosts("");
    assert_eq!(rc, 0);
    assert!(!stdout.contains("NIXDEPLOY_HOSTS"), "{stdout}");

    // Gate off: nothing changes even when an outside host fails.
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
    cmd.env("PATH", &path_env)
        .env("CHECKS_CACHED", &checks)
        .env("HOST_RESULTS", "host-a:true outside-1:false outside-2:true")
        .env("FLEET_CI_HOST_GATE", "0")
        .args(["host-gate", "flake"]);
    let o = cmd.output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(!out(&o).contains("NIXDEPLOY_HOSTS"), "{}", out(&o));
}

#[test]
fn help_and_unknown_subcommand() {
    let bin = env!("CARGO_BIN_EXE_cigate");
    for args in [
        vec!["--help"],
        vec!["wait", "--help"],
        vec!["wait-all", "--help"],
        vec!["extra", "--help"],
        vec!["render-state", "--help"],
        vec!["render-skips-ci", "--help"],
        vec!["host-gate", "--help"],
        vec!["newer-green", "--help"],
    ] {
        let o = Command::new(bin).args(&args).output().unwrap();
        assert_eq!(code(&o), 0, "{args:?}: {}{}", out(&o), err(&o));
    }
    let o = Command::new(bin).args(["bogus"]).output().unwrap();
    assert_ne!(code(&o), 0);
}

#[test]
fn workflow_context_map_cases() {
    // Exercised through wait-all contexts, which the shell tests pin by
    // calling fleet_ci_gate_workflow_context directly.
    let h = Harness::new("ctxmap");
    let map = "ci=ci / ci-verdict (push);render-fresh=render-fresh / render-fresh (push)";
    set_statuses(
        &h,
        SHA,
        "[{\"id\":1,\"context\":\"render-fresh / render-fresh (push)\",\"status\":\"success\",\"target_url\":\"https://crow.invalid/repos/1/pipeline/42/1\"}]",
    );
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_EVENT", "push"),
            ("FLEET_CI_GATE_CONTEXT_MAP", map),
            ("FLEET_CI_GATE_WORKFLOWS", "render-fresh"),
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        out(&o).contains("context=render-fresh / render-fresh (push)"),
        "{}",
        out(&o)
    );

    // A workflow without a map entry keeps the default pipeline name, and
    // cron reads the push run.
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[status(1, "ci/crow/push/other", "failure", "42")]),
    );
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_EVENT", "push"),
            ("FLEET_CI_GATE_CONTEXT_MAP", map),
            ("FLEET_CI_GATE_WORKFLOWS", "other"),
        ],
    );
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("context=ci/crow/push/other"),
        "{}",
        err(&o)
    );

    set_statuses(
        &h,
        SHA,
        &statuses_json(&[status(1, "ci/crow/push/ci", "success", "40")]),
    );
    let o = h.run(
        &["wait-all", SHA],
        &[
            ("FLEET_CI_GATE_EVENT", "cron"),
            ("FLEET_CI_GATE_WORKFLOWS", "ci"),
        ],
    );
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(out(&o).contains("context=ci/crow/push/ci"), "{}", out(&o));
}

#[test]
fn token_file_default_lookup() {
    let h = Harness::new("tokenlookup");
    let creds = h.dir.join("creds");
    fs::create_dir_all(&creds).unwrap();
    fs::write(creds.join("forgejo-token"), "lookup-token\n").unwrap();
    set_statuses(
        &h,
        SHA,
        &statuses_json(&[status(1, "ci/crow/push/ci", "success", "42")]),
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cigate"));
    cmd.env_remove("FORGEJO_TOKEN_FILE")
        .env("CI_CREDENTIALS_DIR", &creds)
        .env("FLEET_CI_GATE_API", &h.api)
        .env("FLEET_CI_GATE_INTERVAL", "0")
        .env("FLEET_CI_GATE_TIMEOUT", "60")
        .env("CI_PIPELINE_NUMBER", "42")
        .env("CI_PIPELINE_EVENT", "push")
        .args(["wait", SHA]);
    let o = cmd.output().unwrap();
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        h.mock
            .requests()
            .to_lowercase()
            .contains("authorization: token lookup-token"),
        "{}",
        h.mock.requests()
    );
}
