# flakereads

Flake-evaluation `strace` parser and check selector (`check-reads.py`).

Given the `strace` log of a Nix flake check evaluation, it records which repository files were read, which directories were listed, which absent paths were probed, and (when a `flake.lock` is provided) which locked inputs' store trees were touched. From a directory of those JSON records and a list of changed paths, it selects which checks a change can affect.

## Subcommands

| Subcommand | Usage | Purpose |
|---|---|---|
| `parse` | `check-reads.py parse STRACE ROOT [--lock FILE [--drv A --drv-perturbed B]]` | Parse an evaluation `strace` log relative to `ROOT` and emit JSON (`files`, `dirs`, `absent`, plus `lock` with `inputs`, `opens`, `shape`, and optional `sensitive` when `--lock` and `--drv`/`--drv-perturbed` are given). |
| `select` | `check-reads.py select READS_DIR NAME... [--lock-old FILE --lock-new FILE]` | Read newline-separated changed paths from stdin and print the names of checks in `NAME...` affected by the change (one per line on stdout; selection reasons on stderr). Untraced checks are always selected; if more than 10% of traced checks have empty traces, the map is treated as degenerate and all checks are selected. |
| `perturb-lock` | `check-reads.py perturb-lock FILE` | Print a `flake.lock` with perturbed `rev`, `lastModified`, and `revCount` in every locked node while keeping `narHash` and lock structure identical, so metadata sensitivity can be measured. |
| `lock-delta` | `check-reads.py lock-delta OLD NEW` | Print a JSON list of lock node names whose locked source differs between `OLD` and `NEW`, or `null` when the lock structure itself changed. |

A trace older than the lock's present structure still selects per input, by each input's path from the root: a check is left out only when all its inputs are wired as traced, none of them changed and no changed node is newer than the trace.

## Tests

Run the unit test suite with isolated Python mode:

```sh
python3 -I flakereads/check-reads.test.py
```

Set `CHECK_READS_BIN` to point the test suite at another `check-reads.py` binary when verifying parity.
