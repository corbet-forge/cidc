#!/usr/bin/env bash
# Test the coverage wrapper against a stub cargo: the nightly-only flags are refused with exit 2 and never reach cargo,
# everything else is passed through with the separate instrumented target directory the wrapper sets.
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
COV="${1:-$HERE/coverage}"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail=0
ok() { printf 'ok: %s\n' "$*"; }
bad() { printf 'FAIL: %s\n' "$*" >&2; fail=1; }
mkdir -p "$work/bin"
cat > "$work/bin/cargo" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$CARGO_ARGS"
printf '%s\n' "${CARGO_LLVM_COV_TARGET_DIR}" > "$CARGO_DIR"
EOF
chmod +x "$work/bin/cargo"

run() { env PATH="$work/bin:$PATH" CARGO_ARGS="$work/args" CARGO_DIR="$work/dir" bash "$COV" "$@"; }

# 1. the nightly-only flags are refused, and cargo is not called
for f in --branch --doctests --mcdc; do
  rm -f "$work/args"
  if run --lcov "$f" > "$work/out" 2>&1; then bad "$f was accepted"; else
    [ "$(cat "$work/out" | grep -c 'nightly-only')" -ge 1 ] && ok "$f is refused with a reason" || bad "$f has no reason"
  fi
  [ ! -e "$work/args" ] && ok "$f never reaches cargo" || bad "cargo ran for $f"
done

# 2. a normal invocation reaches cargo unchanged, with the instrumented target dir
run --workspace --all-targets --lcov --output-path cov/lcov.info
expect() { if [ "$1" = "$2" ]; then ok "$3"; else bad "$3 (expected '$2', got '$1')"; fi; }
expect "$(tr '\n' ' ' < "$work/args")" "llvm-cov --no-fail-fast --workspace --all-targets --lcov --output-path cov/lcov.info " "the arguments pass through to cargo llvm-cov"
expect "$(cat "$work/dir")" "target/llvm-cov-target" "the instrumented build goes to its own target dir"

# 3. a caller may name the instrumented dir (a lane keeps it below its cache)
run --json >/dev/null
expect "$(cat "$work/dir")" "target/llvm-cov-target" "the default is stable"
env PATH="$work/bin:$PATH" CARGO_ARGS="$work/args" CARGO_DIR="$work/dir" CARGO_LLVM_COV_TARGET_DIR=/tmp/cov bash "$COV" --json >/dev/null
expect "$(cat "$work/dir")" "/tmp/cov" "an explicit CARGO_LLVM_COV_TARGET_DIR is kept"

exit "$fail"
