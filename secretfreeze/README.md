# secretfreeze

`check-secret-freeze.sh` fails when a repository gains a new secret store file. A secret store file is a tracked file named `*.enc` or `*.enc.<ext>`, named `*.sops.yaml` or `*.sops.yml` (the rules file `.sops.yaml` itself is not one), or holding a `SealedSecret` (`kind: SealedSecret`, in YAML or JSON). Values belong in a secrets repository; Kubernetes reads them through OpenBao. The files that already existed when the stores were frozen stay listed in a grandfather list of file names only. The list only shrinks: a commit that migrates a file away deletes the file and its line together.

The check fails on:

- a secret store file that is not in the grandfather list (a new one, or an old one under a new path);
- a list entry that is no longer a secret store file, unless the entry matches the generated-prefix regex (a generated tree, where a render removes the file, only warns);
- with a base revision, a line the list gained since that revision.

Without the base commit in the clone, the ratchet comparison is skipped with a note. The check reads file names and `kind:` lines only; it decrypts nothing. It needs `git`.

## Usage

```
check-secret-freeze.sh [--list PATH] [--generated-prefix REGEX] [--base REV] [repository-root]
```

`repository-root` defaults to the top level of the current repository (`git rev-parse --show-toplevel`). `--list`, `--generated-prefix` and `--base` accept both `--flag value` and `--flag=value`. `--help` / `-h` print usage and exit `0`; any other `--*` flag is an unknown argument and exits `2`.

## Options and environment variables

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--list PATH` | `SECRET_FREEZE_LIST` | `secret-freeze-grandfathered.txt` (relative to the repository root) | Grandfather list, one path per line; `#` starts a comment, blank lines are ignored. |
| `--generated-prefix REGEX` | `SECRET_FREEZE_GENERATED_PREFIX` | empty | Extended regex; stale entries matching it only warn instead of failing. Empty means stale entries always fail. |
| `--base REV` | `SECRET_FREEZE_BASE`, then `CCID_PUSH_BEFORE`, then `CCID_INFRA_LOCAL_BASE` | none | Commit to compare the grandfather list against; the list may lose lines since `REV`, never gain one. An all-zero revision is ignored (a new branch names no commit before it). |

A caller keeps its list and generated tree in its own repository and passes them in, for example:

```bash
secretfreeze/check-secret-freeze.sh --list configs/iam/secret-freeze-grandfathered.txt --generated-prefix '^gitops/rendered/' --base "$BASE"
```

## Output examples

```
check-secret-freeze: ok (3 grandfathered secret store files, none new)
check-secret-freeze: a/x.sops.yaml: a new secret store file (the stores are frozen: the value goes into the secrets repository, Kubernetes reads it through OpenBao)
check-secret-freeze: warning: gitops/rendered/x/s.yaml is in secret-freeze-grandfathered.txt but no longer a secret store file (generated tree): remove its line
check-secret-freeze: note: the base abc123 is not in this clone: the list is not compared with it
```

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | No new secret store file, no stale entry, no list growth since the base. |
| `1` | The check failed (a new secret store file, a stale entry, a grown list, or a missing grandfather list). |
| `2` | Unknown argument. |

## Self-test

Run the offline test suite, which builds throwaway repositories covering listed files, new stores, stale entries, the ratchet, and flag handling:

```bash
bash secretfreeze/check-secret-freeze.test.sh
```
