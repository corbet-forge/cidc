# scripttrace

Script-test strace harness and declared-input updater.

## Files

- `reads.py`: parses an `strace -f -qq -y -e trace=%file,%process,getdents64,fchdir` log against a repository root.
  - `reads.py trace LOG REPO OUT.json`: writes JSON with `touched` (`path -> "ok" | "missing"`), `listed` (directories enumerated with `getdents`/`getdents64`), and `git` (whether `.git` was probed).
  - `reads.py guard LOG REPO DECLARED.json`: exits `0` when every missing probe and listed directory is covered by `DECLARED.json` (`{"files": [...], "dirs": [...]}`); otherwise prints each violation to stderr and exits `1`.
- `reads.test.py`: unit tests for `reads.py`. Honours `READS_PY` when set, defaulting to `reads.py` next to the test file.
- `traced.sh`: runs `CMD...` under `strace -I1 -f -qq -y -o LOG -e trace=%file,%process,getdents64,fchdir`, detaches once `CMD` writes its exit status so background daemons do not hang the sandbox, and exits with `CMD`'s status.
  - Usage: `traced.sh LOG [--] CMD...`
- `script-tests-trace.sh`: builds `.#lib.scriptTests.traces.<name>` for the named tests (or all non-`_` entries in the table), reduces each trace to minimal `inputs.files` and `inputs.dirs`, and updates the table JSON in place.
  - Usage: `script-tests-trace.sh [--repo DIR] [--table FILE] [NAME...]`
  - `--repo DIR`: target flake repository root (defaults to `SCRIPT_TESTS_REPO`, or the current working directory if unset).
  - `--table FILE`: path to the `script-tests.json` table to update (defaults to `<repo>/checks/script-tests.json`).

## Tests

```bash
python3 -I scripttrace/reads.test.py
bash -n scripttrace/traced.sh
bash -n scripttrace/script-tests-trace.sh
```
