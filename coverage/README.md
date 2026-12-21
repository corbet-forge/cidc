# coverage

`coverage` wraps `cargo llvm-cov --no-fail-fast` to collect source-based Rust coverage on the stable toolchain (`-C instrument-coverage`, using the `llvm-cov` and `llvm-profdata` tools shipped with the `llvm-tools` rustup component).

Using stable `-C instrument-coverage` avoids pulling in a nightly toolchain and a second set of compile-cache entries. Flags that require nightly are refused before `cargo` is invoked.

## Usage

```
coverage [cargo llvm-cov arguments...]
```

Examples:

```bash
coverage --workspace --all-targets
coverage --lcov --output-path cov/lcov.info
coverage --json --output-path cov/report.json
```

## Refused flags

The following nightly-only flags are refused with exit code `2` without invoking `cargo`:

| Flag | Reason | Alternative |
|---|---|---|
| `--branch` | Requires nightly (`-Z coverage-options=branch`) | Use line and region coverage on stable |
| `--doctests` | Requires nightly instrumentation for doc tests | Cover doc tests in a normal `cargo test` run |
| `--mcdc` | Requires nightly MC/DC instrumentation | Use line and region coverage on stable |

## Environment variables

| Variable | Meaning |
|---|---|
| `CARGO_LLVM_COV_TARGET_DIR` | Separate target directory for instrumented builds so normal build caches are not invalidated (default: `target/llvm-cov-target`). If already set in the environment, the caller's value is preserved. |

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | `cargo llvm-cov` succeeded |
| `2` | One of the refused nightly-only flags (`--branch`, `--doctests`, `--mcdc`) was passed |
| other | Propagated directly from `cargo llvm-cov` |

## Self-test

Run the offline test suite against a stub `cargo`:

```bash
bash coverage/coverage.test.sh
```
