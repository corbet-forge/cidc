#!/usr/bin/env bash
# The encrypted stores of a repository are frozen: no NEW secret store file may appear. A secret store file is a tracked file
#   * named *.enc or *.enc.<ext> (sops or age blobs),
#   * named *.sops.yaml / *.sops.yml (the rules file .sops.yaml itself is not one),
#   * or holding a SealedSecret (a line `kind: SealedSecret`, YAML or JSON).
# Values belong in a secrets repository; Kubernetes reads them through OpenBao. Until a migration has removed the existing
# files, they stay where they are. The existing ones are listed in the grandfather list (file names only). The check fails on
#   * a secret store file that is not in the list (a new one, or an old one under a new path),
#   * a list entry that is no longer a secret store file (remove its line in the same commit; under a generated tree, where a
#     render removes the file, only a warning),
#   * with a base commit (see --base): a line the list gained since that commit. The list only shrinks. Without the base
#     commit in the clone this part is skipped with a note.
# Reads names and `kind:` lines only; decrypts nothing.
# Usage: check-secret-freeze.sh [--list PATH] [--generated-prefix REGEX] [--base REV] [repository-root]  (needs git)
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: check-secret-freeze.sh [--list PATH] [--generated-prefix REGEX] [--base REV] [repository-root]

Fail if a new secret store file (*.enc, *.enc.<ext>, *.sops.yaml / *.sops.yml other than the rules
file itself, or a file holding a SealedSecret) is tracked, if a grandfathered entry is stale, or
if the grandfather list gained a line since the base commit. The list only shrinks.

Options:
  --list PATH                Grandfather list, one path per line (default:
                             SECRET_FREEZE_LIST, else secret-freeze-grandfathered.txt
                             relative to the repository root).
  --generated-prefix REGEX   Extended regex for generated-tree paths whose stale entries only
                             warn (default: SECRET_FREEZE_GENERATED_PREFIX, else empty, so
                             stale entries always fail).
  --base REV                 Commit to compare the grandfather list against (default:
                             SECRET_FREEZE_BASE, then CCID_PUSH_BEFORE, then
                             CCID_INFRA_LOCAL_BASE; an all-zero revision is ignored).
  --help, -h                 Print this usage and exit 0.

Exit codes: 0 = ok, 1 = check failed, 2 = unknown argument.
EOF
}

cli_base=
while [ $# -gt 0 ]; do
  case "$1" in
    --help | -h)
      usage
      exit 0
      ;;
    --list)
      [ $# -ge 2 ] || { echo "check-secret-freeze: --list requires a value" >&2; exit 2; }
      list_arg=$2
      shift 2
      ;;
    --list=*)
      list_arg=${1#--list=}
      shift
      ;;
    --generated-prefix)
      [ $# -ge 2 ] || { echo "check-secret-freeze: --generated-prefix requires a value" >&2; exit 2; }
      generated_arg=$2
      shift 2
      ;;
    --generated-prefix=*)
      generated_arg=${1#--generated-prefix=}
      shift
      ;;
    --base)
      [ $# -ge 2 ] || { echo "check-secret-freeze: --base requires a value" >&2; exit 2; }
      cli_base=$2
      shift 2
      ;;
    --base=*)
      cli_base=${1#--base=}
      shift
      ;;
    -*)
      echo "check-secret-freeze: unknown argument '$1'" >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done

root=${1:-$(git rev-parse --show-toplevel)}
cd "$root"
list=${list_arg:-${SECRET_FREEZE_LIST:-secret-freeze-grandfathered.txt}}
generated=${generated_arg:-${SECRET_FREEZE_GENERATED_PREFIX:-}} # generated tree: a source removed elsewhere removes the copy here later
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
bad=0
fail() { echo "check-secret-freeze: $*" >&2; bad=1; }

[ -f "$list" ] || { echo "check-secret-freeze: the list $list is missing" >&2; exit 1; }
entries() { sed -e 's/#.*//' -e 's/[[:space:]]*$//' -e '/^$/d' "$@" | LC_ALL=C sort -u; }
entries "$list" >"$tmp/list"

{
  git ls-files -z | tr '\0' '\n' | grep -E '\.enc$|\.enc\.[^/]+$|(^|/)[^/]+\.sops\.ya?ml$' | grep -vE '(^|/)\.sops\.ya?ml$' || true
  git grep -lIE -e '^[[:space:]]*(-[[:space:]]+)?kind:[[:space:]]*["'"'"']?SealedSecret["'"'"']?[[:space:]]*(#.*)?$' \
    -e '"kind"[[:space:]]*:[[:space:]]*"SealedSecret"' -- . || true
} | LC_ALL=C sort -u >"$tmp/now"

while IFS= read -r f; do
  fail "$f: a new secret store file (the stores are frozen: the value goes into the secrets repository, Kubernetes reads it through OpenBao)"
done < <(LC_ALL=C comm -23 "$tmp/now" "$tmp/list")

while IFS= read -r f; do
  if [ -n "$generated" ] && grep -qE "$generated" <<<"$f"; then
    echo "check-secret-freeze: warning: $f is in $list but no longer a secret store file (generated tree): remove its line"
  else
    fail "$f is in $list but no longer a secret store file: remove its line"
  fi
done < <(LC_ALL=C comm -13 "$tmp/now" "$tmp/list")

# the base: given on the command line, else SECRET_FREEZE_BASE, else the previous tip of a push
# (CCID_PUSH_BEFORE, a check with history), else the base of a local run (CCID_INFRA_LOCAL_BASE)
base=${cli_base:-${SECRET_FREEZE_BASE:-${CCID_PUSH_BEFORE:-${CCID_INFRA_LOCAL_BASE:-}}}}
if [ -n "$base" ] && [ -z "${base//0/}" ]; then base=; fi # a new branch: the push names no commit before it
if [ -n "$base" ]; then
  if ! git cat-file -e "$base^{commit}" 2>/dev/null; then
    echo "check-secret-freeze: note: the base $base is not in this clone: the list is not compared with it"
  elif git cat-file -e "$base:$list" 2>/dev/null; then
    git show "$base:$list" | entries >"$tmp/base"
    while IFS= read -r f; do fail "$f: added to $list since $base (the list only shrinks)"; done < <(LC_ALL=C comm -23 "$tmp/list" "$tmp/base")
  else
    echo "check-secret-freeze: note: $list does not exist at $base: the list is not compared with it"
  fi
fi

[ "$bad" -eq 0 ] || exit 1
echo "check-secret-freeze: ok ($(wc -l <"$tmp/now") grandfathered secret store files, none new)"
