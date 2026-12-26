#!/usr/bin/env bash
# The files of a ccid release, made by the release run (`cidr release build`; the tests ran on the commit): the
# ccid binary as a dynamically linked x86_64 Linux executable (glibc, like the channel binary), named
# ccid-v<version>-x86_64-unknown-linux-gnu, and after it the same binary for aarch64 Linux as a static executable
# (musl, linked by the toolchain's own rust-lld; cross-built, never run here), named
# ccid-v<version>-aarch64-unknown-linux-musl. Built in the runner's check shell (Wild linker, rustc stable) with
# `cargo build --release --locked --bin ccid` at the root of ccid/.
# The full commit is embedded as CCID_SOURCE_REVISION and checked before anything is published: the binary
# must print it via `ccid source-revision` (a build without it prints "unversioned" and is refused).
# The version and the output directory come from the release run; promotion adds SHA256SUMS.
set -euo pipefail
: "${CIDR_RELEASE_DIR:?run by cidr release build}"
: "${CIDR_RELEASE_VERSION:?run by cidr release build}"
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
commit=$(git rev-parse HEAD)
out="$CIDR_RELEASE_DIR/ccid-v${CIDR_RELEASE_VERSION}-x86_64-unknown-linux-gnu"
mkdir -p "$CIDR_RELEASE_DIR"
# The same commit must give the same file on any machine, and the public file names none: the build has its own
# target directory, takes no compiler cache or wrapper of the job, and maps the local path prefixes that rustc writes to
# neutral ones. A path written by a C compiler is not mapped; the search after the build refuses a file that holds one.
# The runner's CARGO_INCREMENTAL=1 differs from a local shell's, so pin it off; the two give different bytes.
unset CARGO_BUILD_TARGET CARGO_BUILD_TARGET_DIR CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS RUSTFLAGS
export RUSTC_WRAPPER='' RUSTC_WORKSPACE_WRAPPER='' CARGO_BUILD_RUSTC_WRAPPER='' CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER=''
export CCID_SOURCE_REVISION="$commit"
export CARGO_INCREMENTAL=0
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export CARGO_TARGET_DIR="$work/target"
cd "$root"
# The locked sources are fetched first, so that every directory the build reads from exists when the prefixes are listed.
cargo fetch --locked --target x86_64-unknown-linux-gnu
sysroot=$(rustc --print sysroot)
cargo_home=${CARGO_HOME:-$HOME/.cargo}
# The mappings travel in RUSTFLAGS, which Cargo splits at spaces.
for p in "$root" "$work" "$cargo_home" "$sysroot"; do
  case $p in *[[:space:]]*)
    echo "release build: '$p' holds white space, at which Cargo splits RUSTFLAGS: build from paths without it" >&2
    exit 1 ;;
  esac
done
remap=(--remap-path-prefix="$root=/src" --remap-path-prefix="$work=/build" --remap-path-prefix="$sysroot=/rustc")
for src in "$cargo_home"/registry/src/*/ "$cargo_home"/git/checkouts/; do
  [ -d "$src" ] && remap+=(--remap-path-prefix="${src%/}=/cargo")
done
# With the rust-src component installed rustc names the standard library by its local path, without it by
# /rustc/<commit>: map the one to the other, so both machines write the same bytes (the last matching prefix wins).
remap+=(--remap-path-prefix="$sysroot/lib/rustlib/src/rust=/rustc/$(rustc -vV | sed -n 's/^commit-hash: //p')")
# Added to the check shell's target flags, which stay: RUSTFLAGS would replace them.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:-} ${remap[*]}"
# The toolchain is part of what the checksum means: say which one made this file.
rustc -vV >&2
cargo build --release --locked --bin ccid
install -m 0755 "$CARGO_TARGET_DIR/release/ccid" "$out"
# The aarch64 binary comes second, so that nothing it needs can reach the bytes of the one above.
arm=aarch64-unknown-linux-musl
arm_out="$CIDR_RELEASE_DIR/ccid-v${CIDR_RELEASE_VERSION}-$arm"
[ -d "$sysroot/lib/rustlib/$arm/lib" ] || rustup target add "$arm"
host=$(rustc -vV | sed -n 's/^host: //p')
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$sysroot/lib/rustlib/$host/bin/rust-lld" \
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker-flavor=ld.lld -C target-feature=+crt-static -C strip=symbols ${remap[*]}" \
  cargo build --release --locked --target "$arm" --bin ccid
install -m 0755 "$CARGO_TARGET_DIR/$arm/release/ccid" "$arm_out"
# It cannot run here: read from the file that it is a static aarch64 program that carries the commit.
kind=$(file -b "$arm_out")
case $kind in
  *aarch64*static*) ;;
  *) echo "$arm_out is not a static aarch64 program: $kind" >&2; exit 1 ;;
esac
grep -a -q -F "$commit" "$arm_out" || { echo "$arm_out does not carry the commit $commit" >&2; exit 1; }
# A build path left in a file is refused, never published. Not looked for is a prefix that names no machine: an empty
# one, the root directory, and the neutral ones written above.
left=()
for p in "$root" "$work" "$cargo_home" "$sysroot" "$HOME"; do
  case ${p%/} in ''|/src|/build|/cargo|/rustc) ;; *) left+=(-e "${p%/}/") ;; esac
done
# grep: 0 found, 1 not found; anything else is a search that failed, which says nothing about the file.
for file in "$out" "$arm_out"; do
  searched=0
  grep -a -q -F "${left[@]}" "$file" || searched=$?
  if [ "$searched" -ne 1 ]; then
    [ "$searched" -eq 0 ] && echo "a build path is left in $file" >&2 || echo "the search for build paths in $file failed (grep exit $searched)" >&2
    exit 1
  fi
done
# The revision the channel shim checks must be the commit being released, never "unversioned".
[ "$("$out" source-revision)" = "$commit" ] || {
  echo "ccid source-revision does not print $commit: refusing to publish an unstamped binary" >&2
  exit 1
}
[ "$("$out" --version)" = "ccid $CIDR_RELEASE_VERSION" ] || {
  echo "ccid --version does not name $CIDR_RELEASE_VERSION" >&2
  exit 1
}
