#!/usr/bin/env bash
# CI check: no secret leaves the developer's machine in the clear. Reads tracked
# files only; never decrypts anything (CI holds no key).
#
#   * a Secret manifest must be SOPS-encrypted: a `sops:` block, and every value
#     below `data:` / `stringData:` is SOPS ciphertext;
#   * a file named *.sops.yaml / *.sops.yml must hold ciphertext;
#   * no private key material anywhere in tracked files;
#   * exception: the paths in the allow-list file given with --allow (or
#     CHECK_SECRETS_ALLOW), one `<path> <reason>` per line, `#` comments and
#     blank lines ignored. With no allow-list, no plain Secret is exempt.
#
# Usage: check-secrets.sh [--allow FILE] [--exempt PATHSPEC]... [REPO_ROOT]
# --exempt PATHSPEC (repeatable) excludes a pathspec from the private-key scan
# only, for files that legitimately name the markers being scanned for.
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: check-secrets.sh [--allow FILE] [--exempt PATHSPEC]... [--help|-h] [REPO_ROOT]

Checks tracked files in REPO_ROOT (default: the git top-level directory):
every kind: Secret manifest and every *.sops.yaml / *.sops.yml file must be
SOPS-encrypted (a sops: block, and ciphertext on every leaf below data: /
stringData:), and no tracked file may contain private key material.

Options:
  --allow FILE      Plain-Secret allow-list file (<path> <reason> per line,
                    relative to REPO_ROOT or absolute). Fallback environment:
                    CHECK_SECRETS_ALLOW. If omitted or empty, no plain
                    Secret is exempt. If given but missing/unreadable, fail.
  --exempt PATHSPEC Exclude PATHSPEC from the private-key scan (repeatable).
  --help, -h        Print this usage and exit 0.
  REPO_ROOT         Repository root (default: git rev-parse --show-toplevel).

Exit codes: 0 clean, 1 findings (or an unreadable allow-list), 2 bad usage.
EOF
}

allow_file=${CHECK_SECRETS_ALLOW:-}
allow_set=0
[ -z "$allow_file" ] || allow_set=1
exempts=()
repo=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --allow)
      [ "$#" -ge 2 ] || { echo "check-secrets: --allow requires a FILE argument" >&2; exit 2; }
      allow_file=$2
      allow_set=1
      shift 2
      continue
      ;;
    --allow=*)
      allow_file=${1#--allow=}
      allow_set=1
      ;;
    --exempt)
      [ "$#" -ge 2 ] || { echo "check-secrets: --exempt requires a PATHSPEC argument" >&2; exit 2; }
      exempts+=("$2")
      shift 2
      continue
      ;;
    --exempt=*)
      exempts+=("${1#--exempt=}")
      ;;
    --help | -h)
      usage
      exit 0
      ;;
    --)
      shift
      if [ "$#" -gt 0 ]; then
        [ -z "$repo" ] || { echo "check-secrets: unexpected argument: $1" >&2; exit 2; }
        repo=$1
        shift
      fi
      [ "$#" -eq 0 ] || { echo "check-secrets: unexpected argument: $1" >&2; exit 2; }
      break
      ;;
    -*)
      echo "check-secrets: unknown option: $1" >&2
      exit 2
      ;;
    *)
      [ -z "$repo" ] || { echo "check-secrets: unexpected argument: $1" >&2; exit 2; }
      repo=$1
      ;;
  esac
  shift
done

if [ -n "$repo" ]; then
  [ -d "$repo" ] || { echo "check-secrets: repository root not found: $repo" >&2; exit 1; }
  cd "$repo"
else
  cd "$(git rev-parse --show-toplevel)"
fi

# Fail closed on an explicitly configured allow-list that cannot be read.
if [ "$allow_set" -eq 1 ] && [ -n "$allow_file" ]; then
  [ -r "$allow_file" ] || { echo "check-secrets: allow-list not found or unreadable: $allow_file" >&2; exit 1; }
fi

bad=0
fail() { echo "check-secrets: $*" >&2; bad=1; }

# Private key material anywhere in tracked files. The search patterns are
# assembled at run time from pieces on separate lines, so this script never
# carries a complete key-shaped literal on any single source line.
pem_a='-----BEGIN '
pem_b='[A-Z ]*PRIVATE KEY'
pem_pattern="${pem_a}${pem_b}"
age_a='AGE-SECRET-'
age_b='KEY-(PQ-)?1' # post-quantum identities carry PQ-
age_pattern="${age_a}${age_b}"

exempt_args=()
for p in ${exempts[@]+"${exempts[@]}"}; do
  case "$p" in
    ':!'*) exempt_args+=("$p") ;;
    *) exempt_args+=(":!$p") ;;
  esac
done

# git grep ends 1 for "no match"; anything above is a search that did not happen.
found=0
git grep -nIE -e "$pem_pattern" -e "$age_pattern" -- . ${exempt_args[@]+"${exempt_args[@]}"} >/dev/null || found=$?
case $found in
  0)
    git grep -nIE -e "$pem_pattern" -e "$age_pattern" -- . ${exempt_args[@]+"${exempt_args[@]}"} | cut -d: -f1,2 | sed 's/^/check-secrets: private key material at /' >&2
    bad=1
    ;;
  1) ;;
  *) echo "check-secrets: git could not search the tracked files" >&2; exit 1 ;;
esac

# Listed first: a list git cannot give is not an empty one.
manifests=$(git ls-files -- '*.yaml' '*.yml' '*.json') || { echo "check-secrets: git could not list the tracked files" >&2; exit 1; }

while IFS= read -r f; do
  [ -n "$f" ] || continue
  case "$f" in .sops.yaml | allowed-signers/*) continue ;; esac
  # Plain Secret manifests that hold no secret value, reviewed one by one.
  if [ -n "$allow_file" ]; then
    if grep -qxF "$f" <(sed -e 's/[[:space:]]*#.*//' -e '/^$/d' -e 's/[[:space:]].*//' "$allow_file"); then continue; fi
  fi
  is_secret=0
  if grep -qE '^kind:[[:space:]]*"?Secret"?[[:space:]]*$' "$f"; then is_secret=1; fi
  case "$f" in *.sops.yaml | *.sops.yml) named=1 ;; *) named=0 ;; esac
  [ "$is_secret" -eq 1 ] || [ "$named" -eq 1 ] || continue

  grep -q 'ENC\[AES256_GCM,' "$f" || { fail "$f: a Secret or *.sops.yaml file without SOPS ciphertext"; continue; }
  grep -qE '^sops:' "$f" || { fail "$f: no sops metadata block"; continue; }
  # every leaf below data: / stringData: must be ciphertext
  awk -v file="$f" '
    /^(data|stringData):[[:space:]]*$/ { in_data = 1; next }
    in_data && /^[^[:space:]#]/ { in_data = 0 }
    in_data && /^[[:space:]]+[^[:space:]#][^:]*:[[:space:]]*[^[:space:]]/ {
      v = $0; sub(/^[^:]*:[[:space:]]*/, "", v)
      if (v !~ /^"?ENC\[/) { printf "check-secrets: %s:%d: plaintext value below data/stringData\n", file, NR > "/dev/stderr"; bad = 1 }
    }
    END { exit bad }
  ' "$f" || bad=1
done <<< "$manifests"

[ "$bad" -eq 0 ] || exit 1
echo "check-secrets: ok"
