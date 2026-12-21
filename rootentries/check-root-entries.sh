#!/usr/bin/env bash
# check-root-entries: no declaration may put a NEW entry into the root directory of a machine ("/" holds only the
# operating system's own folders and one root per storage volume). The declared sources are read as text, so the check needs no evaluation and
# runs in seconds. It looks at the forms that create or mount something at an absolute path:
#   * systemd tmpfiles rules that create (d D f F L c b p q Q v w), `"d /name ..."`
#   * a service bind `"/source:/name"` (BindPaths): systemd creates a missing target on the host
#   * a mount point: fileSystems."/name", mountpoint = "/name", mountPoint = "/name", where = "/name", `lxc.mount.entry = <src> <target>`
# and takes the first path component. It must be a system folder or a volume root (the allowed list), or be listed in
# the grandfathered list (`name<TAB>file<TAB>reason`). The grandfathered list may only SHRINK: a line whose entry no longer
# occurs is an error too (migrations go to 100 %, the old line is deleted in the same commit that removes the declaration).
# Comment lines are skipped.
set -u

usage() {
  cat <<'EOF'
Usage: check-root-entries.sh [--allowed FILE] [--grandfathered FILE] [--list] [--help|-h] [REPO_ROOT]

Checks REPO_ROOT (default: git rev-parse --show-toplevel) for declarations
that put a new entry into the root directory "/".

Options:
  --allowed FILE    Allowed top-level root directory names, one per line
                    (`#` comments and blank lines ignored). Fallback
                    environment: CHECK_ROOT_ENTRIES_ALLOWED. Default:
                    scripts/root-entries.allowed.
  --grandfathered FILE
                    Grandfathered `<name><TAB><file><TAB><reason>` entries;
                    the list may only shrink. Fallback environment:
                    CHECK_ROOT_ENTRIES_GRANDFATHERED. Default:
                    scripts/root-entries-grandfathered.txt.
  --list            Print every declared `<name><TAB><file>` entry (sorted
                    uniquely) and exit 0. Does not require the allowed or
                    grandfathered files to exist.
  --help, -h        Print this usage and exit 0.
  REPO_ROOT         Repository root (default: git rev-parse --show-toplevel).

Exit codes: 0 clean, 1 findings, 2 usage error or missing lists.
EOF
}

allowed=${CHECK_ROOT_ENTRIES_ALLOWED:-scripts/root-entries.allowed}
grand=${CHECK_ROOT_ENTRIES_GRANDFATHERED:-scripts/root-entries-grandfathered.txt}
list_only=0
repo=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --allowed)
      [ "$#" -ge 2 ] || { echo "check-root-entries: --allowed requires a FILE argument" >&2; exit 2; }
      allowed=$2
      shift 2
      continue
      ;;
    --allowed=*)
      allowed=${1#--allowed=}
      ;;
    --grandfathered)
      [ "$#" -ge 2 ] || { echo "check-root-entries: --grandfathered requires a FILE argument" >&2; exit 2; }
      grand=$2
      shift 2
      continue
      ;;
    --grandfathered=*)
      grand=${1#--grandfathered=}
      ;;
    --list)
      list_only=1
      ;;
    --help | -h)
      usage
      exit 0
      ;;
    --)
      shift
      if [ "$#" -gt 0 ]; then
        [ -z "$repo" ] || { echo "check-root-entries: unexpected argument: $1" >&2; exit 2; }
        repo=$1
        shift
      fi
      [ "$#" -eq 0 ] || { echo "check-root-entries: unexpected argument: $1" >&2; exit 2; }
      break
      ;;
    -*)
      echo "check-root-entries: unknown option: $1" >&2
      exit 2
      ;;
    *)
      [ -z "$repo" ] || { echo "check-root-entries: unexpected argument: $1" >&2; exit 2; }
      repo=$1
      ;;
  esac
  shift
done

if [ -n "$repo" ]; then
  cd -- "$repo" || exit 2
else
  cd -- "$(git rev-parse --show-toplevel)" || exit 2
fi

# file:line:text for every candidate line in the declared sources (not the docs, not the tests, not this check)
cands() {
  git grep -n -I -E \
    -e '"[dDfFLcbpqQvw]\+?!? +/[A-Za-z0-9._+-]+([/ "]|$)' \
    -e 'fileSystems\."/[A-Za-z0-9._+-]+' \
    -e '[mM]ount[pP]oint *= *"/[A-Za-z0-9._+-]+' \
    -e '(^|[^A-Za-z])where *= *"/[A-Za-z0-9._+-]+' \
    -e '"/[A-Za-z0-9._/+-]+:/[A-Za-z0-9._+-]+(/[^" ]*)?(:[a-z,]+)?"' \
    -e 'lxc\.mount\.entry *= *[^ ]+ +[A-Za-z0-9._+-]+' \
    -- 'hosts/**.nix' 'modules/**.nix' 'lib/**.nix' 'configs/**.nix' 'nix/**.nix' 'machines/**.nix' 'hosts/**.sh' ':!*.test.*' ':!hosts/**/README*' 2>/dev/null |
    grep -v -E '^[^:]+:[0-9]+:[[:space:]]*#'
}

# name<TAB>file for each declared root entry
entries() {
  cands | while IFS= read -r l; do
    f=${l%%:*}; rest=${l#*:}; text=${rest#*:}
    case $text in
      *lxc.mount.entry*)
        # the target is relative to the container root; a path under a system or volume folder is fine
        t=$(printf '%s\n' "$text" | sed -E 's/.*lxc\.mount\.entry *= *[^ ]+ +([^ ]+).*/\1/'); n=${t%%/*}; n=${n#/} ;;
      *)
        n=$(printf '%s\n' "$text" | grep -o -E '"/[A-Za-z0-9._/+-]+:/[A-Za-z0-9._+-]+' | head -1 | sed -E 's|^.*:/||')
        [ -n "$n" ] || n=$(printf '%s\n' "$text" | grep -o -E '("[dDfFLcbpqQvw]\+?!? +|fileSystems\."|[mM]ount[pP]oint *= *"|where *= *")/[A-Za-z0-9._+-]+' | head -1 | sed -E 's|.*/||') ;;
    esac
    [ -n "${n:-}" ] && printf '%s\t%s\n' "$n" "$f"
  done | sort -u
}

if [ "$list_only" = 1 ]; then entries; exit 0; fi

[ -f "$allowed" ] && [ -f "$grand" ] || { echo "check-root-entries: $allowed or $grand missing" >&2; exit 2; }

fail=0
declared=$(entries)
while IFS=$'\t' read -r n f; do
  [ -n "$n" ] || continue
  grep -qxF -- "$n" "$allowed" && continue
  if grep -q -E "^${n//./\\.}	" "$grand"; then continue; fi
  echo "ERROR: $f declares an entry in the root directory: /$n (not a system folder or a volume root; list a stated exception in $allowed)" >&2
  fail=1
done <<<"$declared"
# the list only shrinks
while IFS=$'\t' read -r n f _; do
  [ -n "$n" ] || continue
  case $n in \#*) continue ;; esac
  printf '%s\n' "$declared" | grep -q -E "^${n//./\\.}	" || { echo "ERROR: $grand lists /$n but nothing declares it any more: delete the line" >&2; fail=1; }
done <"$grand"
[ "$fail" = 0 ] && echo "check-root-entries: ok"
exit "$fail"
