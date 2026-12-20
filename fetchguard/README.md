# fetchguard

`fetch-guard` runs `nix build --dry-run` (or reads a saved dry-run output) and refuses when a Linux kernel or kernel build piece would be compiled locally instead of fetched from a binary cache.

Small out-of-tree kernel modules (`zfs-kernel-*` and derivations taking a kernel derivation's `dev` output) are allowed and listed on stdout. A locally built ZFS kernel module also prints a warning on stderr.

## Usage

```
fetch-guard INSTALLABLE...
fetch-guard --check-output FILE [--derivations JSON]
```

| Mode / Argument | Meaning |
|---|---|
| `INSTALLABLE...` | Run `nix build --dry-run` on the given Nix installables and inspect its output |
| `--check-output FILE` | Inspect a saved `nix build --dry-run` output without running `nix` |
| `--derivations JSON` | Optional saved `nix derivation show` JSON (format 4 or legacy `inputDrvs`) used with `--check-output` to detect out-of-tree kernel modules |

## Environment variables

| Variable | Meaning |
|---|---|
| `FETCH_GUARD_HINT` | Optional hint appended to `fetch-guard: nothing was built.` on stderr when a kernel build is refused. Defaults to `Check the input the kernel comes from.` |

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | No kernel would be built (out-of-tree modules, if any, are listed on stdout; locally built ZFS modules emit a warning on stderr) |
| `1` | Refused because a kernel or kernel piece would be built, or `nix build --dry-run` failed |
| `2` | Usage error (missing or invalid arguments) |

## Self-test

Run the offline test suite (no `nix` or network required; requires `bash` and `jq`):

```
./fetch-guard-test
```
