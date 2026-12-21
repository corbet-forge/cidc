# rootentries — check-root-entries

`check-root-entries.sh` keeps the top-level `/` directory clean: no
declaration in a repository may create a NEW entry in the root directory
of a machine. `/` holds only the operating system's own folders and one
root per storage volume. The declared sources are read as text, so the
check needs no evaluation and runs in seconds.

## Usage

```bash
bash rootentries/check-root-entries.sh [REPO_ROOT]
bash rootentries/check-root-entries.sh --allowed scripts/root-entries.allowed --grandfathered scripts/root-entries-grandfathered.txt /path/to/repo
bash rootentries/check-root-entries.sh --list /path/to/repo
```

| Option | Meaning |
|---|---|
| `--allowed FILE` | Allowed top-level root directory names, one per line; `#` comments and blank lines are ignored. Fallback environment: `CHECK_ROOT_ENTRIES_ALLOWED`. Default: `scripts/root-entries.allowed`. `--allowed=FILE` also works. |
| `--grandfathered FILE` | Grandfathered `<name><TAB><file><TAB><reason>` entries. Fallback environment: `CHECK_ROOT_ENTRIES_GRANDFATHERED`. Default: `scripts/root-entries-grandfathered.txt`. `--grandfathered=FILE` also works. |
| `--list` | Print every declared `<name><TAB><file>` entry (sorted uniquely) and exit `0`. Does not require the allowed or grandfathered files to exist. |
| `--help`, `-h` | Print usage and exit `0`. An unknown flag exits `2`. |
| `REPO_ROOT` | Repository root (default: `git rev-parse --show-toplevel`). |

## Detected declaration forms

The check runs `git grep` over the declared sources (`hosts/**.nix`,
`modules/**.nix`, `lib/**.nix`, `configs/**.nix`, `nix/**.nix`,
`machines/**.nix`, `hosts/**.sh`, excluding `*.test.*` and
`hosts/**/README*`) and takes the first path component of:

- systemd tmpfiles rules that create (`d D f F L c b p q Q v w`):
  `"d /name ..."`
- `fileSystems."/..."`
- `[mM]ount[pP]oint = "/..."`
- `where = "/..."`
- `BindPaths` `"/src:/target"` (the target is the root entry)
- `lxc.mount.entry = <src> <target>` (the target is taken relative to
  the container root)

Comment lines (`#` after `file:line:`) are skipped.

## Allowed and grandfathered file formats

The allowed file lists one allowed top-level name per line; `#` comment
lines and blank lines are ignored. A declared entry is fine when its
first component appears in that file.

The grandfathered file lists `<name><TAB><file><TAB><reason>` per line
for entries that were declared before the rule. The list may only
SHRINK: a line whose entry no longer occurs is an error, so deleting
the declaration and its grandfather line go in the same commit.

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | Clean: every declared root entry is allowed or grandfathered (or `--list` printed the entries). Prints `check-root-entries: ok` on a clean check run. |
| `1` | Findings: an unlisted root entry, or a stale grandfather entry. |
| `2` | Usage error, or the allowed/grandfathered file is missing. |

## Test

Offline self-test on a throwaway repository; no network calls:

```bash
bash rootentries/check-root-entries.test.sh
```

## Why not an off-the-shelf tool

No standard Nix linter checks top-level `/` directory hygiene across
systemd tmpfiles rules, `BindPaths`, `fileSystems`/`mountPoint`/`where`,
and `lxc.mount.entry` against a shrinking grandfather list without
evaluating the full NixOS graph. That is what this text-level `bash` +
`git` + `grep` + `sed` check exists to provide.
