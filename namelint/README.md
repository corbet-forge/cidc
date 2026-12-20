# namelint

Two regression-guard lint scripts for repository naming hygiene.

## `name-lint.py`

Guards against `home` joined to site/infrastructure words (such as `nas`, `cluster`, `lan`, `s3`, `forge`, `probe`, `tenant`, `site`, `k8s`, `move`, `render`, `context`, `store`, `tier`, etc.) in file paths and non-comment lines of code files (`.nix`, `.toml`, `.tf`, `.hcl`, `.rs`, `.py`, `.sh`, `.lua`, `.yaml`, `.yml`, `.json`, `.cfg`, `.conf`). Comments and non-code files (such as Markdown) are ignored.

### Usage

```text
name-lint.py [--exclude PREFIX]... <root> <allowlist>
```

- `--exclude PREFIX` (repeatable): skip paths relative to `<root>` that start with `PREFIX` (for example, `--exclude generated/`). Defaults to no exclusions.
- `<root>`: directory tree to scan.
- `<allowlist>`: file of regex patterns (one per line; blank lines and `#` comments ignored; optional inline comments separated by two spaces and `#`, i.e. `pattern  # note`).

### Exit codes

- `0`: clean (no findings).
- `1`: one or more findings reported.

## `retired.py`

Guards against retired tokens reappearing in file paths or UTF-8 text files outside explicitly kept path globs. Binary suffixes (`.png`, `.jpg`, `.gz`, `.sops`, `.age`, `.enc`, `.lock`) are skipped for content scanning (their paths are still checked unless kept).

### Usage

```text
retired.py <root> <list>
```

- `<root>`: directory tree to scan.
- `<list>`: list file containing directives (one per line; blank lines and `#` comments ignored):
  - `token <regex>` — retired token pattern to flag (at least one `token` line is required).
  - `keep <glob>` — `fnmatch` path glob relative to `<root>` to skip completely.

### Exit codes

- `0`: clean (`retired names left: 0`).
- `1`: one or more findings reported (or configuration error such as no `token` in `<list>`).
