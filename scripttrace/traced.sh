#!/usr/bin/env bash
# traced.sh LOG -- CMD...: run CMD under `strace -f` for the script-test harness and exit with CMD's
# status as soon as CMD itself has ended.
#
# strace -f follows every descendant, including background daemons the test leaves behind (such as gpg's
# keyboxd and gpg-agent): waiting for strace directly would block on them indefinitely. So CMD writes its
# exit status to a file, and once the file exists strace is stopped with SIGTERM: it detaches from what is
# left, flushes its log and exits. The leftovers die with the build sandbox. `-I1`: with `-o FILE PROG`
# strace ignores SIGTERM by default (-I3), so without `-I1` the stop signal would never take effect.
set -u
log=$1
shift
[ "${1:-}" = -- ] && shift
dir=$(mktemp -d)
# shellcheck disable=SC2016 # the inner scripts expand their own arguments
sh -c 'echo $$ > "$1"; log=$2; shift 2; exec strace -I1 -f -qq -y -o "$log" -e trace=%file,%process,getdents64,fchdir -- "$@"' \
  sh "$dir/pid" "$log" sh -c '"$@"; echo $? > "$0"' "$dir/rc" "$@" &
bg=$!
while [ ! -e "$dir/rc" ] && kill -0 "$bg" 2> /dev/null; do sleep 0.2; done
if [ -e "$dir/rc" ]; then
  sleep 0.5 # the last exit events reach the log
  kill -TERM "$(cat "$dir/pid")" 2> /dev/null || true
fi
wait "$bg" 2> /dev/null || true
rc=$(cat "$dir/rc" 2> /dev/null || echo 125)
rm -f -- "$dir/pid" "$dir/rc"
rmdir -- "$dir" 2> /dev/null || true
exit "${rc:-125}"
