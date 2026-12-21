#!/usr/bin/env bash
# Self-test of check-duplicate-keys.py on throwaway files. Run: k8schecks/duplicate-keys.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/check-duplicate-keys.py"
command -v python3 >/dev/null 2>&1 || { echo "duplicate-keys self-test: python3 is required" >&2; exit 2; }
python3 -c 'import yaml' >/dev/null 2>&1 || { echo "duplicate-keys self-test: python3 with PyYAML is required" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
fails=0
expect() { # expect <ok|fail> <description> <command...>
  local want=$1 what=$2 rc=0
  shift 2
  "$@" >"$tmp/out" 2>&1 || rc=$?
  if { [ "$want" = ok ] && [ "$rc" -eq 0 ]; } || { [ "$want" = fail ] && [ "$rc" -ne 0 ]; }; then echo "ok    $what"
  else echo "FAIL  $what (wanted $want, exit $rc)"; sed 's/^/        /' "$tmp/out"; fails=$((fails + 1)); fi
}
cat >"$tmp/dup.yaml" <<'Y'
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
configMapGenerator:
- name: a
  files: [a.txt]
resources:
- x.yaml
configMapGenerator:
- name: b
  files: [b.txt]
Y
cat >"$tmp/ok.yaml" <<'Y'
configMapGenerator:
- name: a
  files: [a.txt]
- name: b
  files: [b.txt]
Y
cat >"$tmp/multi.yaml" <<'Y'
a: 1
---
a: 2
---
b: {c: 1}
Y
cat >"$tmp/nested.yaml" <<'Y'
spec:
  template:
    metadata: {labels: {x: "1", x: "2"}}
Y
cat >"$tmp/sops.yaml" <<'Y'
data: ENC[AES256_GCM,data:abc]
data: ENC[AES256_GCM,data:def]
sops:
  version: 3.9.0
Y
expect fail "a second top-level configMapGenerator is refused" "$gate" "$tmp/dup.yaml"
grep -q "line 8 repeats line 3" "$tmp/out" && echo "ok    the message names both lines" || { echo "FAIL  message: $(cat "$tmp/out")"; fails=$((fails + 1)); }
expect ok   "one generator list passes" "$gate" "$tmp/ok.yaml"
expect ok   "the same key in different documents of one file passes" "$gate" "$tmp/multi.yaml"
expect fail "a duplicate deep inside a document is refused" "$gate" "$tmp/nested.yaml"
expect ok   "a sops-encrypted file is skipped" "$gate" "$tmp/sops.yaml"
# --skip-prefix in directory mode: a generated tree carrying duplicate keys is
# skipped only when its prefix is named. Throwaway git repo, files tracked by git.
repo="$tmp/repo"
mkdir -p "$repo/generated" "$repo/live"
printf 'a: 1\na: 2\n' > "$repo/generated/dup.yaml"
printf 'b: 1\n' > "$repo/live/ok.yaml"
git -C "$repo" init -q
git -C "$repo" add .
expect fail "directory mode without --skip-prefix refuses the generated duplicate" "$gate" "$repo"
expect ok   "directory mode with --skip-prefix generated/ skips the generated tree" "$gate" --skip-prefix generated/ "$repo"
expect ok   "directory mode with CHECK_DUPLICATE_KEYS_SKIP_PREFIX env fallback skips it" env CHECK_DUPLICATE_KEYS_SKIP_PREFIX=generated/ "$gate" "$repo"
[ "$fails" -eq 0 ] || { echo "$fails check-duplicate-keys self-test(s) failed" >&2; exit 1; }
echo "check-duplicate-keys self-test: all passed"
