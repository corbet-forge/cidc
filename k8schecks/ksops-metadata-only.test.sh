#!/usr/bin/env bash
# Offline test of ksops-metadata-only: a synthetic KSOPS generator file (with a
# dummy, non-secret sops block) is fed through the KRM exec stand-in, and the
# output must carry metadata with every data/stringData value blanked and no
# sops block at all. Nothing resembling a real key or token is used.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/ksops-metadata-only"
command -v python3 >/dev/null 2>&1 || { echo "ksops-metadata-only self-test: python3 is required" >&2; exit 2; }
python3 -c 'import yaml' >/dev/null 2>&1 || { echo "ksops-metadata-only self-test: python3 with PyYAML is required" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
fails=0
# Assemble the dummy cipher markers from pieces so no key-shaped literal ever
# sits on one source line; the values are obvious placeholders, not secrets.
c1='ENC[AES256_GCM,data:'
c2='0123456789abcdef]'
cat >"$tmp/secret.yaml" <<Y
apiVersion: v1
kind: Secret
metadata:
  name: demo
  namespace: app
stringData:
  password: plain-not-a-secret-placeholder
data:
  token: ${c1}deadbeef${c2}
  other: ${c1}feedface${c2}
sops:
  version: 3.9.0
  dummy_marker: ${c1}placeholder${c2}
Y
cat >"$tmp/input.yaml" <<Y
apiVersion: config.kubernetes.io/v1
kind: ResourceList
functionConfig:
  files:
  - $tmp/secret.yaml
items: []
Y
rc=0
"$gate" <"$tmp/input.yaml" >"$tmp/out.yaml" 2>"$tmp/err" || rc=$?
if [ "$rc" -eq 0 ]; then echo "ok    ksops-metadata-only runs clean on the synthetic ResourceList"
else echo "FAIL  ksops-metadata-only exited $rc"; sed 's/^/        /' "$tmp/err"; fails=$((fails + 1)); fi
# no sops block, no cipher marker, no placeholder value may reach the output
for bad in 'sops:' 'ENC[' 'plain-not-a-secret-placeholder' 'deadbeef' 'feedface'; do
  if grep -Fq -- "$bad" "$tmp/out.yaml"; then echo "FAIL  output still contains [$bad]"; fails=$((fails + 1)); else echo "ok    output carries no [$bad]"; fi
done
# every data/stringData value is blank and metadata is preserved
python3 -I - "$tmp/out.yaml" <<'PY' || fails=$((fails + 1))
import sys
import yaml
docs = list(yaml.safe_load_all(open(sys.argv[1], encoding="utf-8")))
rl = docs[0]
items = rl.get("items") or []
assert len(items) == 1, f"expected one item, got {len(items)}"
doc = items[0]
assert "sops" not in doc, "sops block survived"
assert doc.get("metadata") == {"name": "demo", "namespace": "app"}, f"metadata changed: {doc.get('metadata')}"
assert doc.get("data") == {"token": "", "other": ""}, f"data not blanked: {doc.get('data')}"
assert doc.get("stringData") == {"password": ""}, f"stringData not blanked: {doc.get('stringData')}"
print("ok    metadata preserved, data/stringData blanked, sops removed")
PY
[ "$fails" -eq 0 ] || { echo "$fails ksops-metadata-only self-test(s) failed" >&2; exit 1; }
echo "ksops-metadata-only self-test: all passed"
