#!/usr/bin/env bash
# The compile for Windows needs that target's standard library beside the compiler. The home runner's Rust homes hold it
# (infra: lib/rustup-stable.nix), the job rooms of the other machines too (infra: tools/runner-dispatch/ci-jail, rust_ready). This says in one
# line which machine lacks it, where cargo would print hundreds.
set -euo pipefail
target=${1:?the target to look for}
lib=$(rustc --print target-libdir --target "$target")
compgen -G "$lib/libcore-*.rlib" > /dev/null || {
  echo "windows-target: this machine's Rust has no standard library for $target (looked in $lib)" >&2
  exit 1
}
