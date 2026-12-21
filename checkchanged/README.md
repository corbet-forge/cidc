# checkchanged — the pre-push check planner/runner

`check-changed` reads what a change touches, prints (or runs) every check the
change selects, in parallel, one line per check, and exits non-zero on any
red. `--plan` prints the selection and runs nothing; `--plan --json` prints
it as one JSON object for downstream staging.

Every fleet-specific name — host names, plane names, the path rules that
select them, the check sets and checks, the render triggers and the trailer
rule — lives in a declarative JSON plan config, never in the script. The
script also carries no repository name, forge URL, or cache path; those come
from the environment (see below).

## Usage

```
check-changed [--repo DIR] [--plan-config PATH] [--base REV] [--plan [--json]]
              [--quick] [--map DIR|none [--require-map]] [--no-render] [--keep-logs]
check-changed --reads READS_DIR [--set NAME] --base REV
```

| Option | Meaning |
|---|---|
| `--repo DIR` | Repository to plan or check (default: the git toplevel of the current directory, else the current directory) |
| `--plan-config PATH` | JSON plan config (see *Plan config*). Default: `$CHECK_CHANGED_PLAN_CONFIG`, else `configs/ci/check-plan.json` under the repository root when present. A non-`--reads` invocation with no readable plan config fails closed, exit 2 |
| `--base REV` | The change is the diff from `REV` to the working tree (default: the merge base with `origin/main`, after a fetch; a revision, not a name, so `--base FETCH_HEAD` survives the fleet-map fetch) |
| `--plan` | Print what would run, run nothing |
| `--json` | With `--plan`: one JSON object on stdout, nothing else (exact keys `{base, changed, docs_only, sets, checks, hosts, planes, render, render_why, extra, fleet, fleet_map}`; `hosts` and `planes` keep first-seen order without duplicates) |
| `--map DIR\|none` | Traced-reads directory for the fleet selection. Default: the commit named by the config's `fleet_reads_ref` of `origin`. `none`: no fleet selection |
| `--require-map` | Fail closed (exit 2, nothing on stdout) when the fleet selection is unavailable: the map cannot be fetched (retried `CHECK_CHANGED_FETCH_TRIES` times), holds no trace, or the reads selector fails. Not with `--map none` |
| `--ccid` / `--legacy` | Run through the ccid engine (default; needs `CHECK_CHANGED_FORGE_URL` and a released `ccid`) or the in-script legacy runner |
| `--quick` | The local pre-push check: the static checks and script tests only. No evaluation, no render. The plan then names only the config's `quick_sets` |
| `--no-render` | Skip the render step (the plan still says why it would have run) |
| `--keep-logs` | Keep the run directory (red runs keep their logs either way) |
| `--reads DIR` | Print, one per line, the named set's checks that `REV..HEAD` touch, and nothing else. `DIR` holds the traced reads (`../flakereads/check-reads.py` selects) |
| `--fleet DIR` | Alias for `--reads DIR` with `--set ci-fleet` |
| `--set NAME` | Check set for `--reads`/`--fleet` (default `ci-fleet`); must match `[A-Za-z0-9._-]+` |
| `-h`, `--help` | Print usage and exit 0 |

## Plan config

Point `--plan-config` (or `CHECK_CHANGED_PLAN_CONFIG`) at a JSON file;
[`plan-schema.example.json`](plan-schema.example.json) in this directory is a
complete neutral example. Relative paths resolve under the repository root.

| Key | Meaning |
|---|---|
| `schema` | `1` (absent is accepted) |
| `all_hosts` | Every host evaluation name; `"all"` expansions draw from this |
| `all_planes` | Every plane-build name; `"all"` expansions draw from this |
| `always_sets` | Check sets every full plan names (default `ci-scripts`, `ci-nix`, `ci-workloads`) |
| `quick_sets` | Check sets a `--quick` plan names (default `ci-scripts`) |
| `always_checks` | Named checks every full plan carries before the host/plane entries (default `no-home-in-names`) |
| `docs_globs` | Globs whose paths count as documentation (default `*.md`, `docs/*`) |
| `host_rules` | Ordered rules, **first match wins** per path: `{"globs": [...], "hosts": [...] \| "all" \| [], "planes": [...] \| "all"}`. `"all"` expands to `all_hosts`/`all_planes`; an empty list is an explicit stop rule that keeps the path out of any later catch-all |
| `plane_rules` | Ordered rules evaluated independently per path: every matching rule contributes its `hosts`/`planes` (`"all"` expands the same way) |
| `hosts_select_all_planes` | When `true` (the default), any path that selects a host evaluation also selects every plane in `all_planes` |
| `render_globs` | Globs that trigger the render; the first triggering path is `render_why` |
| `extra_always` | Script run lines carried in every plan's `extra` (and run by the legacy static job when the files exist) |
| `trailer_host`, `trailer_key` | When the plan selects `trailer_host`, a `--quick` run requires a `<trailer_key>` commit trailer in `base..HEAD` (`none` declares no unit) |
| `fleet_reads_ref` | Ref fetched from `origin` for the default fleet map (default `refs/verdicts/fleet-reads`) |
| `ccid_repository`, `ccid_owner` | Repository and owner handed to `ccid job-run` (required when a ccid job runs) |

Globs use shell pattern matching (`*`, `?`, bracket expressions), exactly as
a `case` statement would. A config that is not a JSON object of schema 1
fails closed, exit 2.

## Environment variables

| Variable | Meaning |
|---|---|
| `CHECK_CHANGED_PLAN_CONFIG` | Plan config path (lower precedence than `--plan-config`) |
| `CHECK_CHANGED_READS_BIN` | The reads selector (default: `../flakereads/check-reads.py` next to this script, or `tools/check-reads.py` under the repository root when that file is present). Must accept `select DIR NAME... [--lock-old F --lock-new F]` with the changed paths on stdin |
| `CHECK_CHANGED_CACHED_BIN` | The check runner (default: `../checkscached/checks-cached.sh` next to this script, or `tools/checks-cached.sh` under the repository root when present) |
| `CHECK_CHANGED_LOCK_CMD` | Optional lock hook: a command prefix, word-split (e.g. `flock /path/lock`). The heavy jobs (the legacy nix job, the fleet jobs) run through it — there is no lock around the ccid job, whose own result lock must come first. Unset, the jobs run directly |
| `CHECK_CHANGED_FORGE_URL` | Forge base URL; required when a ccid job runs (exit 2 when unset) |
| `CHECK_CHANGED_RESULT_CACHE` | Shared verdict store handed to ccid jobs (`CCID_RESULT_CACHE` takes precedence; empty by default) |
| `CCID_RESULT_CACHE` | Shared verdict store (precedence over the above) |
| `CHECK_CHANGED_WORKLOADS_URL` | Override for the `workloads` input of the legacy runner's `ci-workloads` set |
| `CHECK_CHANGED_CCIDBIN` | Path to the ccid provisioner helper (fallback: `tools/ccidbin` under the repository root when present) |
| `CHECK_CHANGED_TRAILER_DOC` | Hint appended to the trailer error message |
| `CHECK_CHANGED_ENGINE` | `ccid` (default) or `legacy` |
| `CHECK_CHANGED_FETCH_TRIES` / `CHECK_CHANGED_FETCH_BACKOFF` | Fleet-map fetch tries (under `--require-map`) and the sleep between them |
| `CHECK_CHANGED_FULL` | Set to silence the full-local-run notice |
| `CCID_BIN` | A released `ccid` binary (else `ccid` on `PATH`, else the provisioner) |

Every git command takes its credentials from the caller's git configuration
(the environment, e.g. `GIT_CONFIG_COUNT`/`KEY`/`VALUE` carrying an
`http.extraHeader`, or a credential helper).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Plan printed, all checks green, or nothing to check |
| 1 | A check failed |
| 2 | Refused: unknown argument, bad revision, `--json` without `--plan`, an unreadable or malformed plan config, a missing `CHECK_CHANGED_FORGE_URL`, an unavailable fleet map under `--require-map`, or `--require-map` with `--map none` |

## Tests

```sh
bash checkchanged/check-changed.test.sh
```

The suite is offline. It builds throw-away repositories (one changed path
each) and asserts the plan for: no change, documentation-only, specific host
rules, the plane-only stop rule (which must not fall through to the
catch-all), the catch-all, `hosts_select_all_planes` on and off, the render
trigger and `render_why`, `--no-render`, `--quick`, the exact `--plan --json`
schema, `--map DIR` with the real `flakereads/check-reads.py`, a per-input
`flake.lock` selection, `--require-map` fail-closed on a missing, empty and
unfetched map, the `--require-map` + `--map none` contradiction, `--reads`
with a stub `nix`, and `CHECK_CHANGED_LOCK_CMD` invocation by a legacy
`--quick` run. It needs `bash`, `git`, `jq` and `python3`.
