# checkchangedrs

`checkchangedrs` is the Rust plan half of `checkchanged/check-changed`: given
a repository, a base revision and a JSON plan config it computes the check
plan — what changed, which hosts and planes the change selects, whether the
render runs and why, the always-on checks and the fleet checks the traced
reads select — and prints it. `--plan --json` output is byte-identical to the
bash script's, on stdout, with the same key order
(`base, changed, docs_only, sets, checks, hosts, planes, render, render_why,
extra, fleet, fleet_map`); `--plan` prints the same human lines. Exit codes
match: `0` plan printed, `2` refused (unknown argument, bad revision,
`--json` without `--plan`, unreadable or malformed plan config,
`--require-map` unavailable, `--require-map` with `--map none`).

The run half does **not** live here: spawning checks, snapshot worktrees, the
`heavy_lock`/`CHECK_CHANGED_LOCK_CMD` execution and the ccid job runs stay in
the bash `check-changed` (a later slice moves them once the engine settles).
Invoking `checkchangedrs` without `--plan` and without `--reads` prints the
human plan, says the run half stays in `check-changed`, and exits `2`. It
never half-runs a check.

## Usage

```
checkchangedrs [--repo DIR] [--plan-config PATH] [--base REV] [--plan [--json]]
               [--quick] [--map DIR|none [--require-map]] [--no-render] [--keep-logs]
checkchangedrs --reads READS_DIR [--set NAME] --base REV
```

| Option | Meaning |
|---|---|
| `--repo DIR` | Repository to plan (default: the git toplevel of the current directory, else the current directory) |
| `--plan-config PATH` | JSON plan config. Default: `$CHECK_CHANGED_PLAN_CONFIG`, else `configs/ci/check-plan.json` under the repository root. No readable config fails closed, exit 2 |
| `--base REV` | The change is `REV` to the working tree (default: merge base with `origin/main`, after a fetch) |
| `--plan` | Print what would run, run nothing |
| `--json` | With `--plan`: one JSON object on stdout, nothing else |
| `--quick` | Only the config's `quick_sets`; no host evaluation, no render |
| `--map DIR\|none` | Traced-reads directory for the fleet selection (default: the commit named by the config's `fleet_reads_ref` of `origin`; `none`: no fleet selection) |
| `--require-map` | Fail closed (exit 2, nothing on stdout) when the fleet selection is unavailable. Not with `--map none` |
| `--no-render` | The plan still says why the render would have run; `render` stays false |
| `--reads DIR` | Print, one per line, the named set's checks that `REV..HEAD` touch, and nothing else (`--fleet DIR` is the same with `--set ci-fleet`) |
| `--set NAME` | Check set for `--reads`/`--fleet` (default `ci-fleet`) |
| `-h`, `--help` | Print usage and exit 0 |

The plan config schema is the one in
[`checkchanged/plan-schema.example.json`](../checkchanged/plan-schema.example.json)
and [`checkchanged/README.md`](../checkchanged/README.md)'s *Plan config*
table (host/plane rules are first-match-wins per path; an empty `hosts` list
is an explicit stop rule). A config that is not a JSON object of schema 1
fails closed, exit 2.

Fleet selection delegates to the same selector the bash uses —
`$CHECK_CHANGED_READS_BIN` (default `tools/check-reads.py` under the
repository root, else the sibling `flakereads/check-reads.py`) run as
`python3 -I <bin> select DIR <traces…> [--lock-old F --lock-new F]` with the
changed paths on stdin. A changed `flake.lock` passes both lock versions when
both exist; a `DEGENERATE MAP` from the selector becomes the same
`check-changed: WARNING: …` line on stderr.

## Environment variables

Same as the bash script: `CHECK_CHANGED_PLAN_CONFIG`,
`CHECK_CHANGED_READS_BIN`, `CHECK_CHANGED_FETCH_TRIES`,
`CHECK_CHANGED_FETCH_BACKOFF`, `CHECK_CHANGED_FULL`, `CHECK_CHANGED_ENGINE`,
`GITHUB_ACTIONS`, `CCID_HEAVY_LOCK`. Every git command takes its credentials
from the caller's git configuration.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Plan printed, `--reads` printed, or nothing to check |
| `2` | Refused: unknown argument, bad revision, `--json` without `--plan`, unreadable/malformed plan config, unavailable fleet map under `--require-map`, `--require-map` with `--map none`, or a run-half invocation (no `--plan`, no `--reads`) |

## Self-test

```sh
cargo test -p checkchangedrs
```

The integration tests build throw-away repositories covering the bash
suite's corpus (no change, docs-only, host/plane rules, stop rule, catch-all,
`hosts_select_all_planes`, render trigger, `--no-render`, `--quick`, exact
`--plan --json` schema, `--map` selection, `--require-map` fail-closed,
`--reads`) and assert byte equality with the bash script on the same fixture.
They need `bash`, `git` and `python3`.
