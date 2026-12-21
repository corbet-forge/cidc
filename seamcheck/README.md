# seamcheck

`seam-check.sh` evaluates every `nixosConfigurations` host of a flake repository twice — once as pinned by `flake.lock` (`PUBLISHED`) and once with matching sibling working trees overridden via `--override-input <name> path:<dir>` (`LOCAL`) — and reports the verdict for each host. Nothing is built or deployed. The locked-input comparison covers `github` and `git` inputs; other input types are skipped.

```
seam-check.sh [--repo DIR] [--published-only|--local-only] [--jobs N] [host ...]
```

## Arguments

| Argument | Meaning |
|---|---|
| `--repo DIR` | flake repository to evaluate (overrides `SEAM_CHECK_REPO` and defaults the sibling parent directory to `DIR/..`) |
| `--published-only` | evaluate only the `PUBLISHED` column (as locked) |
| `--local-only` | evaluate only the `LOCAL` column (against local sibling trees) |
| `--jobs N` | maximum parallel per-host fallback evaluations (overrides `SEAM_CHECK_JOBS`) |
| `host ...` | specific hosts to evaluate (default: all `nixosConfigurations` attribute names) |

## Environment variables

| Variable | Meaning |
|---|---|
| `SEAM_CHECK_REPO` | flake repository to evaluate when `--repo` is not passed (default: current working directory) |
| `SEAM_CHECK_SIBLINGS` | parent directory containing sibling flake checkouts (default: parent directory of the target repo) |
| `SEAM_CHECK_JOBS` | maximum parallel per-host fallback evaluations when `--jobs` is not passed (default: `1`) |
| `SEAM_CHECK_EVAL_CORES` | if set, passes `--option eval-cores "$SEAM_CHECK_EVAL_CORES"` to the batched evaluation |

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | all evaluated columns pass and agree (hosts whose `PUBLISHED` and `LOCAL` derivation paths differ are still reported with `differs (local work not yet published)`) |
| `1` | a real failure: unable to enumerate hosts or root inputs, a host fails in both columns (`BROKEN both ways`), or a host fails in a single-column run (`BROKEN`) |
| `2` | column disagreement on at least one host: `PUBLISH GAP` (published fails, local passes) or `LOCAL BREAKAGE` (published passes, local fails) |

## Requirements

- `bash`, `nix` (with `nix-command` and `flakes`), `jq`, and `git` on `PATH`.
- Sibling directories under `SEAM_CHECK_SIBLINGS` are only overridden when they contain `flake.nix` and their `origin` remote URL matches the `<owner>/<repo>` recorded in `flake.lock`.
