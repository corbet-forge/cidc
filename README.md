# cidc

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

The checks letter of the forge family `cid`: the checks and proofs a change must pass.

The packages of this letter are the members of one Cargo workspace, each in a directory of its own.

| Package | Kind | What | Where |
|---|---|---|---|
| `buildinputs` | binary | Checks that every repository path a delivered Nix configuration reads is a declared build input | [`buildinputs/`](buildinputs/README.md) |
| `cfrgc` | library | Evidence collection and native commit statuses of cfrg; moved here from the cfrg repository with its history | [`cfrgc/`](cfrgc/) |
| `checkchangedrs` | binary | The check planner: computes the `check-changed` plan (Rust plan half, byte-identical to the bash script) | [`checkchangedrs/`](checkchangedrs/README.md) |
| `cqlt` | library | Deterministic organization and repository quality checks over explicit evidence; moved here from `corbet-libre/cqlt` with its history | [`cqlt/`](cqlt/README.md) |
| `drvpaths` | binary | The per-commit record of what the system and home configurations of a flake repository evaluate to, computed once and kept | [`drvpaths/`](drvpaths/README.md) |
| `cigate` | binary | The publication gate: nothing unchecked is ever published; waits for the CI verdict of a commit | [`cigate/`](cigate/README.md) |
| `secretfreeze` | binary | Fails when a repository gains a new secret store file; the grandfather list only shrinks | [`secretfreeze/`](secretfreeze/README.md) |

CI is declared once, in `.ci/ccid.toml`.

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception (see `LICENSE` and `LICENSES/`).
