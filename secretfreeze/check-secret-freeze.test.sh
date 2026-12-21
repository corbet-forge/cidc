#!/usr/bin/env bash
# Self-test of check-secret-freeze.sh on throwaway repositories. Run: bash secretfreeze/check-secret-freeze.test.sh
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/check-secret-freeze.sh"
tmp=$(mktemp -d)
trap 'chmod -R u+w -- "$tmp" 2>/dev/null || true; rm -r -- "$tmp"' EXIT
list=secret-freeze-grandfathered.txt
# The test's own commit identity, from a config file of its own (never the job's, and not by naming the GIT_COMMITTER_* variables: ccid's purity scan counts every
# token that starts with GIT_COMMIT as a read of run metadata and keeps the whole `static` check out of the verdict cache, cmnp src/purity.rs PROVENANCE_PREFIXES).
printf '[user]\n\tname = t\n\temail = t@example.invalid\n' > "$tmp/gitconfig"
export GIT_CONFIG_GLOBAL="$tmp/gitconfig" GIT_CONFIG_NOSYSTEM=1
unset SECRET_FREEZE_BASE SECRET_FREEZE_LIST SECRET_FREEZE_GENERATED_PREFIX CCID_PUSH_BEFORE CCID_INFRA_LOCAL_BASE

fails=0
expect() { # expect <ok|fail> <description> <command...>
  local want=$1 what=$2 rc=0
  shift 2
  "$@" >"$tmp/out" 2>&1 || rc=$?
  if { [ "$want" = ok ] && [ "$rc" -eq 0 ]; } || { [ "$want" = fail ] && [ "$rc" -ne 0 ]; }; then
    echo "ok    $what"
  else
    echo "FAIL  $what (wanted $want, exit $rc)"; sed 's/^/        /' "$tmp/out"; fails=$((fails + 1))
  fi
}
expect_code() { # expect_code <code> <description> <command...>
  local want=$1 what=$2 rc=0
  shift 2
  "$@" >"$tmp/out" 2>&1 || rc=$?
  if [ "$rc" -eq "$want" ]; then
    echo "ok    $what"
  else
    echo "FAIL  $what (wanted exit $want, got $rc)"; sed 's/^/        /' "$tmp/out"; fails=$((fails + 1))
  fi
}

# repo <name> <list lines (one string, may be empty)> [<path> <content>]...: a git repository with these tracked files
repo() {
  local d=$tmp/$1 lines=$2; shift 2
  mkdir -p "$d"
  printf '# header\n%b' "$lines" >"$d/$list"
  while [ $# -gt 0 ]; do mkdir -p "$d/$(dirname "$1")"; printf '%s\n' "$2" >"$d/$1"; shift 2; done
  git -C "$d" init -q
  git -C "$d" add -A
}
sealed=$(printf 'apiVersion: bitnami.com/v1alpha1\nkind: %s\nmetadata: {name: x}' SealedSecret)
sealed_json=$(printf '{"kind": "%s"}' SealedSecret)

repo listed 'a/x.sops.yaml
b/s.yaml
' a/x.sops.yaml 'sops: {}' b/s.yaml "$sealed" .sops.yaml 'creation_rules: []'
repo new-sops '' a/x.sops.yaml 'sops: {}'
repo new-sops-yml '' a/x.sops.yml 'sops: {}'
repo new-enc '' secrets/k.enc 'blob'
repo new-enc-yaml '' secrets/k.enc.yaml 'blob'
repo new-sealed '' b/s.yaml "$sealed"
repo new-sealed-list-item '' b/l.yaml "$(printf 'items:\n  - kind: %s\n' SealedSecret)"
repo new-sealed-json '' b/s.json "$sealed_json"
repo rules-file-only '' .sops.yaml 'creation_rules: []' a/.sops.yaml 'creation_rules: []'
repo plain-secret '' b/p.yaml 'kind: Secret'
repo stale 'a/gone.sops.yaml
'
repo stale-generated 'generated/x/s.yaml
'

expect ok   "listed files pass; the rules file is no secret store"          "$gate" "$tmp/listed"
expect fail "a new *.sops.yaml"                                             "$gate" "$tmp/new-sops"
expect fail "a new *.sops.yml"                                              "$gate" "$tmp/new-sops-yml"
expect fail "a new *.enc"                                                   "$gate" "$tmp/new-enc"
expect fail "a new *.enc.yaml"                                              "$gate" "$tmp/new-enc-yaml"
expect fail "a new SealedSecret under any name"                             "$gate" "$tmp/new-sealed"
expect fail "a SealedSecret as a list item"                                 "$gate" "$tmp/new-sealed-list-item"
expect fail "a SealedSecret in JSON"                                        "$gate" "$tmp/new-sealed-json"
expect ok   ".sops.yaml rule files are not secret store files"              "$gate" "$tmp/rules-file-only"
expect ok   "a plain Secret is not this check's business"                   "$gate" "$tmp/plain-secret"
expect fail "a stale entry must be removed"                                 "$gate" "$tmp/stale"
expect ok   "a stale entry under the generated tree only warns"             "$gate" --generated-prefix '^generated/' "$tmp/stale-generated"
expect fail "without a generated prefix a stale entry fails"                "$gate" "$tmp/stale-generated"

# a custom list path, as a caller outside this repository would pass it
d=$tmp/custom-list
mkdir -p "$d/configs/iam" "$d/a"
printf '# header\n' >"$d/configs/iam/secret-freeze-grandfathered.txt"
printf 'sops: {}\n' >"$d/a/x.sops.yaml"
git -C "$d" init -q
git -C "$d" add -A
expect fail "a new *.sops.yaml is refused with --list custom/list.txt"       "$gate" --list configs/iam/secret-freeze-grandfathered.txt "$d"
printf 'a/x.sops.yaml\n' >>"$d/configs/iam/secret-freeze-grandfathered.txt"
git -C "$d" add -A
expect ok   "the listed file passes with --list custom/list.txt"            "$gate" --list configs/iam/secret-freeze-grandfathered.txt "$d"
rm -r -- "$d/configs/iam"
expect_code 1 "a missing --list file fails with exit 1"                      "$gate" --list configs/iam/secret-freeze-grandfathered.txt "$d"

# the ratchet: the list may lose lines since the base, never gain one
d=$tmp/ratchet
repo ratchet 'a/x.sops.yaml
' a/x.sops.yaml 'sops: {}'
git -C "$d" commit -qm base
base=$(git -C "$d" rev-parse HEAD)
printf 'b/y.sops.yaml\n' >>"$d/$list"; mkdir -p "$d/b"; printf 'sops: {}\n' >"$d/b/y.sops.yaml"
git -C "$d" add -A
expect ok   "without a base the grown list passes"                          "$gate" "$d"
expect fail "a line added since the base is refused"                        env SECRET_FREEZE_BASE="$base" "$gate" "$d"
expect fail "a line added since the base is refused with --base"            "$gate" --base "$base" "$d"
git -C "$d" rm -qf b/y.sops.yaml a/x.sops.yaml
printf '# header\n' >"$d/$list"; git -C "$d" add -A
expect ok   "lines removed since the base pass"                             env SECRET_FREEZE_BASE="$base" "$gate" "$d"
expect ok   "a base that is not in the clone is a note"                     env SECRET_FREEZE_BASE=1234567890abcdef1234567890abcdef12345678 "$gate" "$d"
expect ok   "the zero commit (a new branch) is no base"                     env SECRET_FREEZE_BASE=0000000000000000000000000000000000000000 "$gate" "$d"

expect_code 0 "--help exits 0"                                              "$gate" --help
expect_code 0 "-h exits 0"                                                  "$gate" -h
expect_code 2 "an unknown flag exits 2"                                     "$gate" --frobnicate
if "$gate" --frobnicate >"$tmp/out" 2>&1; then
  echo "FAIL  an unknown flag was accepted"; fails=$((fails + 1))
else
  grep -Fq "check-secret-freeze: unknown argument '--frobnicate'" "$tmp/out" && echo "ok    an unknown flag names the argument" || { echo "FAIL  an unknown flag does not name the argument"; sed 's/^/        /' "$tmp/out"; fails=$((fails + 1)); }
fi

[ "$fails" -eq 0 ] || { echo "$fails check-secret-freeze self-test(s) failed" >&2; exit 1; }
echo "check-secret-freeze self-test: all passed"
