# Safe Rust (`ccid safe-rust`)

No repository ships Rust with `unsafe` in it, and nobody can add it without saying so where reviewers look.

```sh
ccid safe-rust                      # report mode: prints the findings, always passes
ccid safe-rust --mode enforce       # exits 1 on any finding
```

It runs no compiler and downloads nothing: it reads the tracked files and asks
`cargo metadata --no-deps --offline` for the packages and their crate roots.

## What is checked

Every package of the repository, found from every tracked `Cargo.toml`, so packages outside the main workspace (fuzz
targets, test helpers, fixtures) count too:

1. The manifest sets the lint: `[lints.rust] unsafe_code = "forbid"`, or `[lints] workspace = true` with
   `[workspace.lints.rust] unsafe_code = "forbid"`.
2. Every crate root (library, program, build script, integration test, example, benchmark) has
   `#![forbid(unsafe_code)]`. One behind `cfg_attr` does not count.
3. No tracked `.rs` file says `allow`, `expect` or `warn` of `unsafe_code` unless an exception names the file.

A manifest that cargo cannot read is a finding. A repository with no Rust packages says so and passes without calling
`cargo`.

```text
safe-rust: example-cli: src/bin/tool.rs: missing #![forbid(unsafe_code)]
safe-rust: example-core: Cargo.toml: unsafe_code is "deny" but no [[allow]] entry of .ci/safe-rust.toml names it
```

## Exceptions

One entry for each file, in the committed file `.ci/safe-rust.toml` (`[[allow]]`, or `[[safe-rust.allow]]`), every
field required:

```toml
[[allow]]
package = "example-test-helper"
file = "tests/helper/src/lib.rs"
reason = "The profiling runtime offers its capture only as an unsafe function."
```

The package of an entry sets `unsafe_code = "deny"` instead of `"forbid"` and `publish = false` (a package that can be
published has no exception), and the named file allows the lint at the one item that needs it. Its crate roots may say
`#![deny(unsafe_code)]`, since `forbid` would not let a module allow it. An entry that no file needs is noted on stderr.

## In every repository

The standard check named [`portable-paths`](portable-paths.md), which every repository on the central channel
(`render_schema` 2 or 3) runs without declaring it, runs this after the file names, in report mode: it never fails CI.
It has no check name of its own, so no rendered file changes. A repository switches to enforce once its report is empty:

```toml
[safe_rust]                         # in .ci/ccid.toml; an older ccid refuses the key
mode = "enforce"                    # default "report"
```

A repository that declares its own `[checks.portable-paths]`, or pins its own ccid, declares the check itself:
`commands = [["ccid", "safe-rust", "--mode", "report"]]`.

## Exit status

`0` in report mode whatever is found, and in enforce mode without findings; `1` in enforce mode with a finding; `2` for
an operational error (not a git repository, no cargo, unreadable or malformed exceptions), in both modes.
