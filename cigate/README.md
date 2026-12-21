# cigate — the publication gate

A POSIX `sh` library for one rule: nothing unchecked is ever published. A
publisher (a build or render unit) realizes in parallel with the `ci`
workflow of the same commit, and waits here until CI has passed that
commit before anything is cached, pinned, queued or rendered.

The verdict is engine-agnostic: it is read from the forge's commit statuses
(one posted per workflow, or per job by Forgejo Actions) and from Actions
runs, never from a CI engine's own API. The library is meant to be sourced:

```sh
. ./cigate/ci-gate.sh
fleet_ci_gate "$SOURCE_REVISION"
```

## Functions

| Function | Behaviour |
|---|---|
| `fleet_ci_gate_get <api path>` | GET `$FLEET_CI_GATE_API/<api path>`; the forge token is read from `FORGEJO_TOKEN_FILE` (or `CI_CREDENTIALS_DIR/forgejo-token`) and handed to `curl` on stdin, never in argv |
| `fleet_ci_gate_state <sha>` | prints the newest state (success, pending, none, failure, …) of the status context for the commit; a green dispatched Actions run of the same workflow on exactly this sha also counts, but never overrides a failure |
| `fleet_ci_gate_run_green <sha> <workflow file>` | success when an Actions run of that workflow on exactly `<sha>` is success |
| `fleet_ci_gate_skip_parent <sha>` | prints the first parent when CI skips `<sha>` by its message (`[CI SKIP]` / `[skip ci]`) |
| `fleet_ci_gate <sha>` | waits for the gate context of `<sha>` (on cron: for the push run, walking up to 20 `[CI SKIP]` parents); prints `CI_GATE_PASSED`, `CI_GATE_FAILED`, `CI_GATE_TIMEOUT`, `CI_GATE_ABSENT` or `CI_GATE_SKIPPED` |
| `fleet_ci_gate_workflow_context <workflow>` | prints the status context of a workflow of the gate's event, honouring `FLEET_CI_GATE_CONTEXT_MAP` |
| `fleet_ci_gate_all <sha> [workflow …]` | every workflow of `FLEET_CI_GATE_WORKFLOWS` (default `ci`) must pass; the render workflow only until the first has passed, and an absent status counts after the grace |
| `fleet_ci_gate_extra <sha>` | waits, in full, for each further context of `FLEET_CI_GATE_ALSO` (`;`-separated) |
| `fleet_ci_gate_render_state <sha>` | prints `success`, `failure` or `absent` for the render workflow, waiting up to `FLEET_RENDER_FRESH_WAIT` |
| `fleet_render_commit_skips_ci <sha>` | succeeds when the render verdict of `<sha>` is success or absent, i.e. its render commit may carry `[CI SKIP]` |
| `fleet_ci_host_gate_setup <flake ref>` | per-host release: local hosts that evaluate may publish when only outside hosts fail; sets `NIXDEPLOY_HOSTS`; returns 1 when no host may publish |
| `fleet_ci_newer_green <sha>` | prints the newest green commit of main (all of `FLEET_CI_GATE_WORKFLOWS`) when it is newer than `<sha>` |

## Environment variables

| Variable | Meaning |
|---|---|
| `FLEET_CI_GATE_API` | **required** — the repository's API base, e.g. `https://forge.example/api/v1/repos/owner/repo`. Unset or empty fails closed: exit 2, `ci gate: FLEET_CI_GATE_API is required` |
| `FORGEJO_TOKEN_FILE` | token file read and passed to `curl` on stdin (fallback `CI_CREDENTIALS_DIR/forgejo-token`) |
| `FLEET_CI_GATE_CONTEXT` | status context to wait for (default `ci/crow/<event>/ci`, on cron `ci/crow/push/ci`) |
| `FLEET_CI_GATE_CONTEXT_MAP` | Forgejo Actions names: `<workflow>=<status context>;…`; a workflow without an entry keeps the default name |
| `FLEET_CI_GATE_WORKFLOWS` | workflows `fleet_ci_gate_all` requires (default `ci`) |
| `FLEET_CI_GATE_ALSO` | further contexts `fleet_ci_gate_extra` waits for, `;`-separated |
| `FLEET_CI_GATE_URL` | substring of the status target URL naming this run (default `/pipeline/<n>/` from `CI_PIPELINE_NUMBER`, none on cron) |
| `FLEET_CI_GATE_EVENT` | the event (default `CI_PIPELINE_EVENT`); only `push`, `manual` and `cron` are gated |
| `FLEET_CI_GATE_TIMEOUT` | seconds to wait in `fleet_ci_gate` (default 2700) |
| `FLEET_CI_GATE_INTERVAL` | poll seconds (default 15) |
| `FLEET_CI_GATE_NONE_GRACE` | seconds after which a workflow with no status counts as absent, once the primary passed (default 180 where applied) |
| `FLEET_CI_GATE_RENDER_WORKFLOW` | the render workflow (default `render-fresh`) |
| `FLEET_RENDER_FRESH_WAIT` | seconds `fleet_ci_gate_render_state` waits (default 300) |
| `FLEET_CI_HOST_GATE` | set to `0` to switch the per-host release off (default on) |
| `CHECKS_CACHED` | runner for the per-host cache query (default `bash tools/checks-cached.sh`) |

## Exit codes

`0` passed (or skipped: the event publishes nothing, or an absent secondary
workflow), `1` failed, timed out, or — for `fleet_ci_newer_green` and
`fleet_render_commit_skips_ci` — the question does not hold, `2` refused:
not a full commit id, or `FLEET_CI_GATE_API` missing.

## Tests

Both suites are offline and use a stub `curl`:

```sh
sh cigate/ci-gate.test.sh        # the gate itself, [CI SKIP] parents, per-host release, newer-green
sh cigate/ci-gate-render.test.sh # several required workflows and the [CI SKIP] decision
```

## The `cigate` binary

The same gate as a Rust binary (`cigate`, crate in this directory), built on
`cidf`'s HTTP client with no new external dependencies. It reads the same
environment variables as the shell library and prints the same lines with
the same exit codes (0 passed/skipped/absent, 1 failed/timed out, 2 refused).

| Subcommand | Shell function |
|---|---|
| `cigate wait <sha>` | `fleet_ci_gate` |
| `cigate wait-all <sha>` | `fleet_ci_gate_all` |
| `cigate extra <sha>` | `fleet_ci_gate_extra` |
| `cigate render-state <sha>` | `fleet_ci_gate_render_state` |
| `cigate render-skips-ci <sha>` | `fleet_render_commit_skips_ci` |
| `cigate host-gate <flake-ref>` | `fleet_ci_host_gate_setup` |
| `cigate newer-green <sha>` | `fleet_ci_newer_green` |

```sh
cargo run -p cigate -- wait "$SOURCE_REVISION"
FLEET_CI_GATE_TIMEOUT=0 cargo run -p cigate -- wait-all "$SOURCE_REVISION"
```

`--api URL` overrides `FLEET_CI_GATE_API`; `--token-file PATH` overrides
`FORGEJO_TOKEN_FILE`. `host-gate` prints `NIXDEPLOY_HOSTS=<hosts>` (or
writes `<hosts>` to `--export-hosts-file PATH`) when narrowed, and exits 1
when no host may publish.

Tests: `cargo test -p cigate` runs every scenario of both shell suites
against a loopback mock Forgejo server, fully offline.
