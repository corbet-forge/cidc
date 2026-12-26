#!/usr/bin/env bash
# Self-test of check-secrets.sh on throwaway git repos.
# Run: bash k8schecks/check-secrets.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/check-secrets.sh"
tmp=$(mktemp -d)
trap 'chmod -R u+w -- "$tmp" 2>/dev/null || true; rm -r -- "$tmp"' EXIT
export GIT_CONFIG_GLOBAL="$tmp/gitconfig"
printf '[user]\n\tname = Test\n\temail = test@example.invalid\n' > "$GIT_CONFIG_GLOBAL"
fails=0
ok() { echo "ok    $1"; }
bad() { echo "FAIL  $1"; fails=$((fails + 1)); }
run_gate() { # run_gate <args...> ; sets rc, output in $tmp/out
  rc=0
  "$@" >"$tmp/out" 2>&1 || rc=$?
}
expect_rc() { # expect_rc <want> <description>
  if [ "$rc" -eq "$1" ]; then ok "$2 (exit $rc)"; else bad "$2 (wanted exit $1, got $rc)"; sed 's/^/        /' "$tmp/out"; fi
}
expect_contains() { # expect_contains <needle> <description>
  if grep -qF -- "$1" "$tmp/out"; then ok "$2"; else bad "$2 (missing: $1)"; sed 's/^/        /' "$tmp/out"; fi
}
mkrepo() { # mkrepo <name> ; echoes repo path
  local d="$tmp/$1"
  mkdir -p "$d"
  git -C "$d" init -q -b main
  printf '%s' "$d"
}
commit_all() { git -C "$1" add -A && git -C "$1" commit -qm fixture; }

# Fake markers and ciphertext, assembled at run time from pieces on
# separate lines so no single source line carries a complete marker.
pem_a='-----BEGIN '
pem_b='RSA PRIVATE KEY'
pem_marker="${pem_a}${pem_b}"
age_a='AGE-SECRET-'
age_b='KEY-1FAKEFAKEFAKE'
age_marker="${age_a}${age_b}"
enc_a='ENC[AES256_GCM,'
enc_b='data:fakeciphertext]'
enc_val="${enc_a}${enc_b}"
quoted_enc_val="\"${enc_val}\""

write_configmap() {
  cat >"$1/cm.yaml" <<'Y'
apiVersion: v1
kind: ConfigMap
metadata:
  name: example
data:
  key: value
Y
}

# 1. Clean repo: ConfigMap plus a properly encrypted Secret.
repo=$(mkrepo clean)
write_configmap "$repo"
cat >"$repo/secret.yaml" <<EOF
apiVersion: v1
kind: Secret
metadata:
  name: example
data:
  password: $enc_val
sops:
  version: 3.9.0
EOF
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 0 "clean repo passes"
expect_contains "check-secrets: ok" "clean repo prints ok"

# 2. Unencrypted kind: Secret (no SOPS ciphertext) fails.
repo=$(mkrepo plain-secret)
write_configmap "$repo"
cat >"$repo/secret.yaml" <<'Y'
apiVersion: v1
kind: Secret
metadata:
  name: example
stringData:
  password: plaintext
Y
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "unencrypted Secret fails"
expect_contains "without SOPS ciphertext" "unencrypted Secret is reported"

# 3. *.sops.yaml with ciphertext but no sops: metadata block fails.
repo=$(mkrepo sops-no-block)
cat >"$repo/app.sops.yaml" <<EOF
apiVersion: v1
kind: Secret
metadata:
  name: example
data:
  password: $enc_val
EOF
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "*.sops.yaml without sops: block fails"
expect_contains "no sops metadata block" "missing sops: block is reported"

# 4. *.sops.yaml with sops: block, one ciphertext leaf and one plaintext
#    leaf under stringData: fails and names the plaintext leaf.
repo=$(mkrepo sops-plaintext-leaf)
cat >"$repo/app.sops.yaml" <<EOF
apiVersion: v1
kind: Secret
metadata:
  name: example
data:
  password: $enc_val
stringData:
  token: plaintext-token
sops:
  version: 3.9.0
EOF
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "*.sops.yaml with plaintext stringData leaf fails"
expect_contains "plaintext value below data/stringData" "plaintext leaf is reported"

# 5. Allow-listed plain Secret: passes only with --allow; a missing
#    allow-list fails closed.
repo=$(mkrepo allowlist)
cat >"$repo/secret.yaml" <<'Y'
apiVersion: v1
kind: Secret
metadata:
  name: example
Y
printf '%s  # holds no secret value, reviewed\n' "secret.yaml" >"$repo/allow.txt"
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "plain Secret without --allow fails"
run_gate "$gate" --allow allow.txt "$repo"
expect_rc 0 "plain Secret with --allow allow.txt passes"
run_gate "$gate" --allow=allow.txt "$repo"
expect_rc 0 "plain Secret with --allow=allow.txt passes"
run_gate env CHECK_SECRETS_ALLOW=allow.txt "$gate" "$repo"
expect_rc 0 "plain Secret with CHECK_SECRETS_ALLOW passes"
run_gate "$gate" --allow nonexistent.txt "$repo"
expect_rc 1 "missing --allow file fails closed"

# 6. Tracked PEM private-key marker fails; --exempt tests/ passes.
repo=$(mkrepo pem)
write_configmap "$repo"
mkdir -p "$repo/tests"
printf '%s\n' "$pem_marker" >"$repo/tests/key.txt"
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "tracked private-key marker fails"
expect_contains "private key material at" "private-key marker is reported"
run_gate "$gate" --exempt tests/ "$repo"
expect_rc 0 "private-key marker under --exempt tests/ passes"
run_gate "$gate" --exempt=tests/ "$repo"
expect_rc 0 "private-key marker under --exempt=tests/ passes"

# 7. Tracked age secret-key marker fails.
repo=$(mkrepo age)
write_configmap "$repo"
printf '%s\n' "$age_marker" >"$repo/key.txt"
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "tracked age secret-key marker fails"
expect_contains "private key material at" "age marker is reported"

# 7b. So does a post-quantum age identity.
repo=$(mkrepo age-pq)
write_configmap "$repo"
pq_b='KEY-PQ-1FAKEFAKEFAKE'
printf '%s\n' "${age_a}${pq_b}" >"$repo/key.txt"
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 1 "tracked post-quantum age secret key fails"

# 8. .sops.yaml and allowed-signers/* are skipped cleanly.
repo=$(mkrepo skipped)
cat >"$repo/.sops.yaml" <<'Y'
apiVersion: v1
kind: Secret
metadata:
  name: example
stringData:
  password: plaintext
Y
mkdir -p "$repo/allowed-signers"
cat >"$repo/allowed-signers/foo" <<'Y'
apiVersion: v1
kind: Secret
metadata:
  name: example
stringData:
  password: plaintext
Y
commit_all "$repo"
run_gate "$gate" "$repo"
expect_rc 0 ".sops.yaml and allowed-signers/foo are skipped"

# 9. --help exits 0; an unknown flag exits 2.
run_gate "$gate" --help
expect_rc 0 "--help exits 0"
expect_contains "Usage: check-secrets.sh" "--help prints usage"
run_gate "$gate" -h
expect_rc 0 "-h exits 0"
run_gate "$gate" --bogus
expect_rc 2 "unknown flag --bogus exits 2"

# a directory git knows nothing about: nothing was searched, so nothing is "ok"
mkdir "$tmp/no-repo"
GIT_CEILING_DIRECTORIES=$tmp run_gate "$gate" "$tmp/no-repo"
expect_rc 1 "a tree git cannot search is not clean"

[ "$fails" -eq 0 ] || { echo "$fails check-secrets self-test(s) failed" >&2; exit 1; }
echo "check-secrets self-test: all passed"
