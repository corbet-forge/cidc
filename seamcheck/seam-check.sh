#!/usr/bin/env bash
# seam-check — evaluate every host twice, and diff the two answers.
#
# WHY THIS EXISTS. This repo is the only place the whole module family is composed, so it is the
# only place a cross-repo mistake becomes visible. Two of those mistakes have the same shape and
# neither is detectable from inside the repo that causes it:
#
#   PUBLISH GAP    — an option is written in a sibling's working tree, the consumer here is
#                    updated to use it, but the sibling is not pushed and this repo's flake.lock
#                    still pins the commit before it. Evaluating with local overrides passes;
#                    evaluating as locked fails.
#   LOCAL BREAKAGE — the reverse: what is pinned works, but uncommitted local work breaks it.
#                    Worth knowing before pushing, not after.
#
# So: evaluate every host at the PINNED revisions, evaluate every host against the LOCAL sibling
# working trees, and report the disagreement. The disagreement IS the finding. Either column
# alone is the thing we already had and which already failed to catch this.
#
# Evaluation only -- nothing is built, nothing is deployed, no host is touched.
#
# Usage:  seam-check.sh [--repo DIR] [--published-only|--local-only] [--jobs N] [host ...]
# Exit:   0 both columns agree and pass · 1 a real failure · 2 the two columns disagree

set -uo pipefail

INFRA="${SEAM_CHECK_REPO:-$(pwd)}"
# Default to serial per-host fallback evaluations; callers may override via SEAM_CHECK_JOBS or --jobs.
JOBS="${SEAM_CHECK_JOBS:-1}"
# Evaluation threads of the one evaluation per column (Determinate Nix `eval-cores`). Unset: Nix's own default.
declare -a EVAL_OPTS=()
[ -n "${SEAM_CHECK_EVAL_CORES:-}" ] && EVAL_OPTS=(--option eval-cores "$SEAM_CHECK_EVAL_CORES")
MODE=both
declare -a WANT_HOSTS=()

while [ $# -gt 0 ]; do
  case "$1" in
    --repo)
      [ $# -ge 2 ] && [ -n "$2" ] || { printf 'seam-check: --repo requires a directory\n' >&2; exit 1; }
      INFRA="$(cd -- "$2" && pwd)" || { printf 'seam-check: invalid repository directory: %s\n' "$2" >&2; exit 1; }
      shift
      ;;
    --published-only) MODE=published ;;
    --local-only)     MODE=local ;;
    --jobs)           JOBS="$2"; shift ;;
    -h|--help)        sed -n '2,23p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *)                WANT_HOSTS+=("$1") ;;
  esac
  shift
done

[ -n "$INFRA" ] && INFRA="$(cd -- "$INFRA" && pwd)" || { printf 'seam-check: invalid repository directory: %s\n' "$INFRA" >&2; exit 1; }
if [ -n "${SEAM_CHECK_SIBLINGS:-}" ]; then
  SIBLINGS="$SEAM_CHECK_SIBLINGS"
else
  SIBLINGS="$(cd -- "$INFRA/.." && pwd)" || { printf 'seam-check: cannot resolve sibling directory for: %s\n' "$INFRA" >&2; exit 1; }
fi

NIX=(nix --extra-experimental-features nix-command --extra-experimental-features flakes)
WORK="$(mktemp -d)"
trap 'rm -r -- "$WORK"' EXIT

note() { printf '%s\n' "$*" >&2; }

# ---------------------------------------------------------------------------------------------
# Which hosts, and which inputs can be overridden.
# ---------------------------------------------------------------------------------------------

if [ ${#WANT_HOSTS[@]} -gt 0 ]; then
  HOSTS=("${WANT_HOSTS[@]}")
else
  mapfile -t HOSTS < <(
    "${NIX[@]}" eval --raw "$INFRA#nixosConfigurations" \
      --apply 'x: builtins.concatStringsSep "\n" (builtins.attrNames x)' 2>/dev/null
  )
fi
[ ${#HOSTS[@]} -gt 0 ] || { note "seam-check: could not enumerate hosts"; exit 1; }

# Only ROOT inputs are overridable by name; a transitive node is reached through its
# parent and has no --override-input handle of its own. Read them from flake metadata rather than
# parsing flake.nix, so a hand-edited input list cannot drift away from what nix actually sees.
#
# Use jq to parse flake metadata, and refuse to continue if ROOT_INPUTS comes back empty so the
# LOCAL column cannot silently fall back to matching PUBLISHED without overriding anything.
#
# Each line is "<input-name><TAB><owner>/<repo>" from the lock (the locked url for git inputs), because a sibling directory that
# merely shares an input's name may be a different repository. A sibling is only substituted when
# its own `origin` remote actually points at the repository the lock names.
mapfile -t ROOT_INPUTS < <(
  "${NIX[@]}" flake metadata "$INFRA" --json 2>/dev/null |
    jq -r '
      .locks.nodes as $n
      | .locks.nodes.root.inputs
      | to_entries[]
      | select(.value | type == "string")
      | . as $e
      | $n[$e.value].locked
      | select(. != null and (.type == "github" or .type == "git"))
      | (if .type == "git" then (.url // "") else "\(.owner // "")/\(.repo // "")" end) as $slug
      | select($slug != "" and $slug != "/")
      | "\($e.key)\t\($slug)"
    '
)
[ ${#ROOT_INPUTS[@]} -gt 0 ] || {
  note "seam-check: could not enumerate root inputs (is jq present, and does \`nix flake metadata\` work?)"
  note "seam-check: refusing to report agreement from a check that did not run"
  exit 1
}

declare -a OVERRIDES=() OVERRIDDEN=() DIRTY=() UNPUSHED=() MISMATCHED=()
for entry in "${ROOT_INPUTS[@]}"; do
  name="${entry%%$'\t'*}"
  slug="${entry##*$'\t'}"
  dir="$SIBLINGS/$name"
  [ -f "$dir/flake.nix" ] || continue
  # The identity check the name alone cannot make.
  remote="$(git -C "$dir" remote get-url origin 2>/dev/null)"
  # An empty slug would make *"$slug"* match every remote (wildcard bypass);
  # require non-empty slug (and non-empty url, already enforced in the jq
  # filter) before the origin identity check can pass.
  if [ -z "$slug" ] || [ -z "$remote" ]; then
    MISMATCHED+=("$name"); continue
  fi
  case "$remote" in
    *"$slug"*) : ;;
    *) MISMATCHED+=("$name"); continue ;;
  esac
  # `path:` rather than `git+file:`, deliberately: git+file only sees TRACKED content, so a
  # brand-new module file that has not been `git add`ed is invisible to it -- which is precisely
  # the state that produced the publish gap this script exists to catch. path: takes the
  # directory as it actually is on disk.
  OVERRIDES+=(--override-input "$name" "path:$dir")
  OVERRIDDEN+=("$name")
  if [ -n "$(git -C "$dir" status --porcelain 2>/dev/null)" ]; then DIRTY+=("$name"); fi
  if [ -n "$(git -C "$dir" log --oneline '@{u}..' 2>/dev/null)" ]; then UNPUSHED+=("$name"); fi
done

# ---------------------------------------------------------------------------------------------
# Evaluate. One host per job; the result of a column is a drvPath or a failure reason.
# ---------------------------------------------------------------------------------------------

evaluate() { # $1=host  $2=column  (rest: extra nix args)
  local host="$1" column="$2"; shift 2
  local out rc
  out="$("${NIX[@]}" eval --raw \
        "$INFRA#nixosConfigurations.$host.config.system.build.toplevel.drvPath" \
        --no-write-lock-file "$@" 2>&1)"
  rc=$?
  if [ $rc -eq 0 ] && [ -n "${out##*[!/]*}" ] || printf '%s' "$out" | grep -q '\.drv$'; then
    printf '%s' "$out" | tail -1 > "$WORK/$host.$column.drv"
    printf 'OK' > "$WORK/$host.$column.status"
  else
    printf 'FAIL' > "$WORK/$host.$column.status"
    # The one line worth showing: nix puts the actual cause last, under pages of module trace.
    printf '%s' "$out" | grep -E '^ *error: ' | tail -1 | sed 's/^ *//' > "$WORK/$host.$column.why"
  fi
}

# Every host of a column in ONE evaluation: the flake, nixpkgs and the shared modules are fetched, parsed
# and evaluated once instead of once per host. A failure anywhere fails the whole evaluation without
# saying which host, so then the column is evaluated again one host at a time, which names each failure
# exactly as before. Host names reach the Nix expression as string literals, so only plain names qualify.
evaluate_all() { # $1=column  (rest: extra nix args)
  local column="$1"; shift
  local host list="" out
  for host in "${HOSTS[@]}"; do
    [[ "$host" =~ ^[A-Za-z0-9._-]+$ ]] || return 1
    list+=" \"$host\""
  done
  out="$("${NIX[@]}" eval --json "$INFRA#nixosConfigurations" --no-write-lock-file "${EVAL_OPTS[@]}" "$@" \
        --apply "cs: builtins.listToAttrs (map (h: { name = h; value = (builtins.getAttr h cs).config.system.build.toplevel.drvPath; }) [$list ])" \
        2>/dev/null)" || return 1
  for host in "${HOSTS[@]}"; do
    printf '%s' "$out" | jq -er --arg h "$host" '.[$h] | select(type == "string" and endswith(".drv"))' \
      > "$WORK/$host.$column.drv" 2>/dev/null || return 1
  done
  for host in "${HOSTS[@]}"; do printf 'OK' > "$WORK/$host.$column.status"; done
}

run_column() { # $1=column  (rest: extra nix args)
  local column="$1"; shift
  local host
  evaluate_all "$column" "$@" && return 0
  [ ${#HOSTS[@]} -gt 1 ] && note "  one evaluation of every host failed; evaluating them one by one to name the failure"
  for host in "${HOSTS[@]}"; do
    evaluate "$host" "$column" "$@" &
    while [ "$(jobs -r | wc -l)" -ge "$JOBS" ]; do wait -n; done
  done
  wait
}

note "seam-check: ${#HOSTS[@]} hosts, ${#OVERRIDDEN[@]} overridable sibling trees, ${JOBS} at a time"
[ ${#DIRTY[@]}      -gt 0 ] && note "  dirty locally : ${DIRTY[*]}"
[ ${#UNPUSHED[@]}   -gt 0 ] && note "  unpushed      : ${UNPUSHED[*]}"
# Named, never silent: a skipped input is coverage this run did not have.
[ ${#MISMATCHED[@]} -gt 0 ] && note "  NOT overridden (local checkout is a different repository): ${MISMATCHED[*]}"

[ "$MODE" != local ] && { note "  evaluating as locked..."; run_column published; }
[ "$MODE" != published ] && { note "  evaluating against local trees..."; run_column local "${OVERRIDES[@]}"; }

# ---------------------------------------------------------------------------------------------
# Report. The verdict column is the whole point.
# ---------------------------------------------------------------------------------------------

status() { cat "$WORK/$1.$2.status" 2>/dev/null || echo '-'; }
why()    { cat "$WORK/$1.$2.why"    2>/dev/null; }
drv()    { cat "$WORK/$1.$2.drv"    2>/dev/null; }

printf '\n%-22s %-10s %-10s %s\n' HOST PUBLISHED LOCAL VERDICT
printf '%-22s %-10s %-10s %s\n' '----' '---------' '-----' '-------'

rc=0
for host in "${HOSTS[@]}"; do
  p="$(status "$host" published)"; l="$(status "$host" local)"
  verdict=""
  if   [ "$p" = FAIL ] && [ "$l" = OK   ]; then
    verdict="PUBLISH GAP -- works locally, broken as locked"; rc=2
  elif [ "$p" = OK   ] && [ "$l" = FAIL ]; then
    verdict="LOCAL BREAKAGE -- uncommitted work breaks this"; rc=2
  elif [ "$p" = FAIL ] && [ "$l" = FAIL ]; then
    verdict="BROKEN both ways"; [ $rc -eq 0 ] && rc=1
  elif { [ "$p" = FAIL ] && [ "$l" = - ]; } || { [ "$p" = - ] && [ "$l" = FAIL ]; }; then
    # One column only (--published-only or --local-only): a failure there is a real failure.
    verdict="BROKEN"; [ $rc -eq 0 ] && rc=1
  elif [ "$p" = OK ] && [ "$l" = OK ] && [ "$(drv "$host" published)" != "$(drv "$host" local)" ]; then
    # Not a failure: local work that changes the system is the normal state mid-change. Worth
    # naming, because it is also what an unpushed change looks like right before it becomes a gap.
    verdict="differs (local work not yet published)"
  fi
  printf '%-22s %-10s %-10s %s\n' "$host" "$p" "$l" "$verdict"
done

for host in "${HOSTS[@]}"; do
  for column in published local; do
    w="$(why "$host" "$column")"
    [ -n "$w" ] && printf '\n%s / %s:\n  %s\n' "$host" "$column" "$w"
  done
done

exit $rc
