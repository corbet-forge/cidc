#!/usr/bin/env bash
# Runs checks that ccid/.ci/ccid.toml declares, with the ccid that runs this script (CCID_BIN, else the parent process),
# else the channel's.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${CCID_BIN:-$(readlink "/proc/$PPID/exe" || true)}
[ "${bin##*/}" = ccid ] && [ -x "$bin" ] || bin=$(bash ccidbin/ccidbin)
# The outer run holds the lock of its target directory: left in the environment, the run below would wait for it until
# the job's time limit. Without it, it takes a free directory of the same pool.
unset CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CCID_TARGET_LOCK_HELD
exec "$bin" check --repo ccid "$@"
