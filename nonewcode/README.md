# nonewcode — check-no-new-code

`check-no-new-code.sh` keeps the number of program-code files in a
repository from growing. Every tracked program-code file must be named,
with a reason, in a shrinking allow-list; a file that is not listed fails,
and a list line whose file is no longer code also fails, so the list
shrinks as files leave.

## Usage

```bash
bash nonewcode/check-no-new-code.sh [REPO_ROOT]
bash nonewcode/check-no-new-code.sh --list scripts/code-files-allowed.txt --exclude generated/ /path/to/repo
```

| Option | Meaning |
|---|---|
| `--list PATH` | Allow-list file, `<path><TAB><reason>` per line, relative to `REPO_ROOT` or absolute. Fallback environment: `CHECK_NO_NEW_CODE_LIST`. Default: `scripts/code-files-allowed.txt`. A missing list fails closed with exit `2`. |
| `--exclude PATHSPEC` | Exclude a pathspec from code counting (repeatable; `--exclude=PATHSPEC` also works). A leading `:!` is added when absent. When no `--exclude` is given and `--no-default-excludes` is not set, the default exclusion is `gitops/`. |
| `--no-default-excludes` | Omit the default `gitops/` exclusion. Explicit `--exclude` pathspecs and the test-name exclusions still apply. |
| `--help`, `-h` | Print usage and exit `0`. An unknown flag exits `2`. |
| `REPO_ROOT` | Repository root (default: `git rev-parse --show-toplevel`). |

## What counts as program code

- Tracked files with a code extension: `*.sh`, `*.py`, `*.rs`, `*.js`,
  `*.mjs`, `*.ts`.
- Tracked extensionless programs: a regular file with git index mode
  `100755`, or a mode `100644` file whose first two bytes are `#!`.
  Symlinks and submodules are skipped.

Files named as tests are not counted: anything under `*/tests/*`, named
`*.test.*`, ending in `-test` or containing `-test.`, starting `test-` or
`test_` in a directory component, or named `test.*`. A path that merely
contains "test" (for example `tools/latest-prog`) is not a test.

## Allow-list format

One `<path><TAB><reason>` per line. Blank lines and `#` comment lines are
skipped. A line without a tab-separated, non-blank reason fails. The list
must name exactly the current code files: an unlisted code file is new
program code and fails, and a listed path that is no longer a code file
fails as stale (delete its line).

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | Clean: all code files are listed. Prints `check-no-new-code: ok (<N> code files, all listed)`. |
| `1` | Findings: unlisted code files, stale list lines, or list lines without a reason. |
| `2` | Usage error, or the allow-list is missing. |

## Test

Offline self-test on a throwaway repository; no network calls:

```bash
bash nonewcode/check-no-new-code.test.sh
```

## Why not an off-the-shelf tool

General linters and counters (`pre-commit`, `tokei`, `scc`) count or lint
files, but none enforces a shrinking, reason-annotated allow-list over both
extension-based code files and extensionless programs (index mode `100755`
or a `#!` first line) while excluding test-named files and failing on
stale allow-list entries. That shrinking-list discipline is what this
65-line `bash` + `git` check exists to provide.
