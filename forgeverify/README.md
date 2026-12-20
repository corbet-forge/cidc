# forgeverify

Build-free Nix verification scripts for forge-hosted Git inputs and SHA-bound source archive lock corpora.

Repository-specific manifests (such as `.ci/owned-forge-inputs.json`) remain in the consuming repository and are passed to these scripts via CLI flags.

## Scripts

### `verify-forge-inputs.py`

Fetches each declared Git repository input at its exact 40-character commit SHA via `nix eval` (`builtins.fetchTree`) without passing the expected NAR hash to Nix, then compares the returned `rev` and `narHash` against the manifest.

#### CLI flags

| Flag | Required | Default | Validation / Notes |
| --- | --- | --- | --- |
| `--inputs` | no | `.ci/owned-forge-inputs.json` | Path to schema-1 input manifest JSON |
| `--receipt` | yes | — | Path for atomic JSON receipt output |
| `--source-revision` | yes | — | 40-char lowercase hex Git commit SHA |
| `--source-sha256` | yes | — | 64-char lowercase hex archive SHA-256 |
| `--fetch-timeout` | no | `180` | Integer seconds in `1..600` |
| `--interval` | no | `1.0` | Float seconds in `1..60` (sleep between inputs) |
| `--forge-host` | no | `git.corbet.ch` | Canonical forge hostname matching `^[A-Za-z0-9.-]+$`; every manifest URL must equal `https://<forge-host>/<identity>.git` |

#### Receipt JSON (schema 1)

Top-level fields:
- `schema`: `1`
- `status`: `"running"`, `"passed"`, `"failed"`, or `"interrupted"`
- `started_at`: ISO-8601 UTC timestamp
- `finished_at`: ISO-8601 UTC timestamp (added on completion)
- `interruption`: signal description string (present only when `status == "interrupted"`)
- `source_revision`: value of `--source-revision`
- `source_archive_sha256`: value of `--source-sha256`
- `manifest_sha256`: SHA-256 of the raw manifest file
- `nix_version`: output of `nix --version`
- `method`: `"builtins.fetchTree git exact rev; expected narHash not supplied"`
- `expected_count`: integer input count
- `passed`: integer count of inputs with `status == "passed"`
- `failed`: integer count of inputs with any non-passed status
- `results`: list of per-input result objects

Per-input result fields:
- `identity`, `url`, `rev`, `narHash`: fields copied from the manifest entry
- `status`: one of `"passed"`, `"revision-mismatch"`, `"nar-hash-mismatch"`, `"fetch-failed"`, `"invalid-fetch-result"`, `"fetch-timeout"`
- `actual`: `{"rev": ..., "narHash": ...}` (present when Nix returned a valid JSON identity object)
- `exit_code`, `stderr_sha256`: present when `status == "fetch-failed"` (stderr is digested rather than emitted)
- `seconds`: elapsed monotonic seconds rounded to 3 decimal places

### `verify-forge-locks.py`

Verifies a tar corpus of SHA-bound `git archive` source tarballs: checks corpus SHA-256, manifest schema, each archive's SHA-256 and embedded `git get-tar-commit-id`, the committed `flake.lock` digest, and runs `nix flake metadata --json --no-write-lock-file --refresh path:<dir>` to prove that Nix resolves the exact same lock without modifying `flake.lock`.

#### CLI flags

| Flag | Required | Default | Validation / Notes |
| --- | --- | --- | --- |
| `--corpus` | yes | — | Path to uncompressed `.tar` corpus containing `manifest.json` and `archives/<sha256>.tar` |
| `--corpus-sha256` | yes | — | 64-char lowercase hex SHA-256 of `--corpus` |
| `--receipt` | yes | — | Path for atomic JSON receipt output |
| `--verifier-revision` | yes | — | 40-char lowercase hex Git commit SHA |
| `--verifier-source-sha256` | yes | — | 64-char lowercase hex SHA-256 |
| `--timeout` | no | `300` | Integer seconds in `1..600` |
| `--interval` | no | `1.0` | Float seconds in `1..60` (sleep between entries) |
| `--forge-host` | no | `git.corbet.ch` | Canonical forge hostname matching `^[A-Za-z0-9.-]+$`; every corpus entry URL must equal `https://<forge-host>/<identity>.git` |

#### Receipt JSON (schema 1)

Top-level fields:
- `schema`: `1`
- `status`: `"running"`, `"passed"`, `"failed"`, or `"interrupted"`
- `started_at`: ISO-8601 UTC timestamp
- `finished_at`: ISO-8601 UTC timestamp (added on completion)
- `interruption`: signal description string (present only when `status == "interrupted"`)
- `verifier_revision`: value of `--verifier-revision`
- `verifier_source_sha256`: value of `--verifier-source-sha256`
- `corpus_sha256`: value of `--corpus-sha256`
- `nix_version`: output of `nix --version`
- `method`: `"verified committed source archives; nix flake metadata path --no-write-lock-file --refresh"`
- `expected_count`: integer repository count
- `passed`: integer count of entries with `status == "passed"`
- `failed`: integer count of entries with any non-passed status
- `results`: list of per-repository result objects

Per-repository result fields:
- `identity`, `url`, `revision`, `archive_sha256`: fields copied from the corpus manifest entry
- `status`: one of `"passed"`, `"archive-hash-mismatch"`, `"archive-commit-mismatch"`, `"source-lock-hash-mismatch"`, `"metadata-timeout"`, `"lock-file-written"`, `"metadata-failed"`, `"invalid-metadata-result"`, `"lock-resolution-changed"`, `"validation-error"`
- `lock_sha256`, `lock_node_count`: present when `status == "passed"`
- `exit_code`, `stderr_sha256`: present when `status == "metadata-failed"`
- `changed_original_nodes`, `added_node_count`: present when `status == "lock-resolution-changed"`
- `error_type`: exception class name when `status == "validation-error"`
- `seconds`: elapsed monotonic seconds rounded to 3 decimal places

## Exit Codes

Both scripts use the same exit code contract:

- `0`: Verification completed and every entry passed (`status == "passed"`).
- `1`: Verification ran and wrote a receipt, but one or more entries failed or execution was interrupted by a signal (`SIGTERM`, `SIGINT`, `SIGHUP`).
- `2`: Invalid CLI arguments (`argparse` error) or pre-run/fatal error (`ValueError`, `OSError`, `SubprocessError`, and for `verify-forge-locks.py` also `KeyError` and `tarfile.TarError`); emits `FORGE_INPUTS_ERROR type=<ClassName>` or `FORGE_LOCKS_ERROR type=<ClassName>` to stderr without leaking exception text.
