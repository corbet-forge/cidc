#!/usr/bin/env bash
# check-no-new-code: this repository holds no NEW program code.
# Program code is tracked *.sh *.py *.rs *.js *.mjs *.ts, plus tracked
# extensionless programs (see below), outside the excluded pathspecs; tests
# are not counted (a test is named as one: *.test.*, a file name ending in
# -test or containing -test., a name starting test- or test_, test.*, or a
# file under a tests/ directory; a path that merely contains "test", like
# tools/latest-prog, is NOT a test). Every such file must be listed in the
# allow-list (`path<TAB>reason`); the list only shrinks as files leave. The
# check fails on
#   * a code file that is not in the list: new code belongs in its own
#     repository; a stated exception goes into the list, with its reason,
#     in the same commit (the reason is read in review);
#   * a list line whose file is no longer there or no longer code (delete
#     the line in the commit that moves or removes the file);
#   * a list line without a reason.
# A program also counts when it has no code extension: a tracked regular
# file with mode 100755 in the index, or whose first two bytes are `#!`, is
# code whatever its name. The same exclusions apply; symlinks and submodules
# are not looked at. Dropping an extension, or marking a script
# not-executable, no longer takes a file out of the check.
# Known limit: a mode 100644 file with no #! at its very first byte (a
# program run as `bash file`, a blank line or a BOM before the #!) is not
# seen; and every name-based test exclusion can be used by naming a program
# like a test: review reads new test-like names.
# Reads names, the index modes and the first two bytes of the other tracked
# files.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: check-no-new-code.sh [--list PATH] [--exclude PATHSPEC]... [--no-default-excludes] [--help|-h] [REPO_ROOT]

Checks REPO_ROOT (default: git rev-parse --show-toplevel): every tracked
program-code file must be listed, with a reason, in the allow-list.

Options:
  --list PATH       Allow-list file (<path><TAB><reason> per line, relative
                    to REPO_ROOT or absolute). Fallback environment:
                    CHECK_NO_NEW_CODE_LIST. Default:
                    scripts/code-files-allowed.txt. A missing list fails
                    with exit 2.
  --exclude PATHSPEC
                    Exclude a pathspec from code counting (repeatable).
                    A leading :! is added when absent. When no --exclude
                    is given and --no-default-excludes is not set, the
                    default exclusion is gitops/.
  --no-default-excludes
                    Omit the default gitops/ exclusion (explicit
                    --exclude pathspecs and the test-name exclusions
                    still apply).
  --help, -h        Print this usage and exit 0.
  REPO_ROOT         Repository root (default: git rev-parse --show-toplevel).

Exit codes: 0 clean, 1 findings, 2 usage error or missing allow-list.
EOF
}

list=${CHECK_NO_NEW_CODE_LIST:-scripts/code-files-allowed.txt}
excludes=()
no_default_excludes=0
repo=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --list)
      [ "$#" -ge 2 ] || { echo "check-no-new-code: --list requires a PATH argument" >&2; exit 2; }
      list=$2
      shift 2
      continue
      ;;
    --list=*)
      list=${1#--list=}
      ;;
    --exclude)
      [ "$#" -ge 2 ] || { echo "check-no-new-code: --exclude requires a PATHSPEC argument" >&2; exit 2; }
      excludes+=("$2")
      shift 2
      continue
      ;;
    --exclude=*)
      excludes+=("${1#--exclude=}")
      ;;
    --no-default-excludes)
      no_default_excludes=1
      ;;
    --help | -h)
      usage
      exit 0
      ;;
    --)
      shift
      if [ "$#" -gt 0 ]; then
        [ -z "$repo" ] || { echo "check-no-new-code: unexpected argument: $1" >&2; exit 2; }
        repo=$1
        shift
      fi
      [ "$#" -eq 0 ] || { echo "check-no-new-code: unexpected argument: $1" >&2; exit 2; }
      break
      ;;
    -*)
      echo "check-no-new-code: unknown option: $1" >&2
      exit 2
      ;;
    *)
      [ -z "$repo" ] || { echo "check-no-new-code: unexpected argument: $1" >&2; exit 2; }
      repo=$1
      ;;
  esac
  shift
done

if [ -n "$repo" ]; then
  cd -- "$repo"
else
  cd -- "$(git rev-parse --show-toplevel)"
fi

[ -f "$list" ] || { echo "check-no-new-code: the list $list is missing" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'chmod -R u+w -- "$tmp" 2>/dev/null || true; rm -r -- "$tmp"' EXIT
bad=0
fail() { echo "check-no-new-code: $*" >&2; bad=1; }

excl=()
if [ "${#excludes[@]}" -eq 0 ] && [ "$no_default_excludes" -eq 0 ]; then
  excl+=(':!gitops/')
fi
for p in ${excludes[@]+"${excludes[@]}"}; do
  case "$p" in
    ':!'*) excl+=("$p") ;;
    *) excl+=(":!$p") ;;
  esac
done
excl+=(':!*/tests/*' ':!*.test.*' ':!*-test' ':!*-test.*' ':!*/test-*' ':!*/test_*' ':!*/test.*')
git ls-files -- '*.sh' '*.py' '*.rs' '*.js' '*.mjs' '*.ts' "${excl[@]}" | LC_ALL=C sort -u > "$tmp/now"

git ls-files -s -z -- "${excl[@]}" > "$tmp/index" # listed first: a list git cannot give ends the run
# programs without a code extension: one `git ls-files -s` pass; the first bytes are read with the bash builtin `read`, no process per file
while IFS= read -r -d '' entry; do
  mode=${entry%% *}
  path=${entry#*$'\t'}
  case $path in *.sh | *.py | *.rs | *.js | *.mjs | *.ts) continue ;; esac # counted above
  case $mode in
    100755) printf '%s\n' "$path" ;;
    100644)
      head2= # bash drops NUL bytes: a binary with NULs before a #! pair counts as a program (fails closed: it asks for a stated exception)
      { LC_ALL=C read -r -N2 head2 < "$path"; } 2> /dev/null || true
      [ "$head2" = "#!" ] && printf '%s\n' "$path"
      ;;
  esac
done < "$tmp/index" >> "$tmp/now"
LC_ALL=C sort -u "$tmp/now" -o "$tmp/now"

: > "$tmp/listed"
while IFS= read -r line || [ -n "$line" ]; do
  case $line in '' | '#'*) continue ;; esac
  path=${line%%$'\t'*}
  reason=${line#*$'\t'}
  if [ "$reason" = "$line" ] || [ -z "${reason//[[:space:]]/}" ]; then fail "$list: '$path' has no reason (path<TAB>reason)"; fi
  printf '%s\n' "$path" >> "$tmp/listed"
done < "$list"
LC_ALL=C sort -u "$tmp/listed" -o "$tmp/listed"

while IFS= read -r f; do
  fail "$f: new program code (code belongs in its own repository); list a stated exception in $list with its reason"
done < <(LC_ALL=C comm -23 "$tmp/now" "$tmp/listed")
while IFS= read -r f; do
  fail "$f is in $list but is no longer a code file here: delete its line"
done < <(LC_ALL=C comm -13 "$tmp/now" "$tmp/listed")

[ "$bad" = 0 ] && echo "check-no-new-code: ok ($(wc -l < "$tmp/now") code files, all listed)"
exit "$bad"
