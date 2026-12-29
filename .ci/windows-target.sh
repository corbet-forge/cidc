#!/usr/bin/env bash
# The compile for Windows needs that target's standard library beside the compiler. The home runner's Rust homes hold it
# (infra: hosts/srv/forgejo-runner.nix); a job room of another machine has the compiler of nixpkgs without it. The judge
# keeps a job at home when a script of its checks names nix, as this one does.
set -euo pipefail
target=${1:?the target to look for}
lib=$(rustc --print target-libdir --target "$target")
compgen -G "$lib/libcore-*.rlib" > /dev/null || {
  echo "windows-target: this machine's Rust has no standard library for $target (looked in $lib)" >&2
  exit 1
}
