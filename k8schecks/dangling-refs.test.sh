#!/usr/bin/env bash
# Self-test of check-dangling-refs.py on fixture kustomizations rendered by kustomize. Run: k8schecks/dangling-refs.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/check-dangling-refs.py"
command -v kustomize >/dev/null 2>&1 || { echo "dangling-refs self-test: kustomize is required" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "dangling-refs self-test: python3 is required" >&2; exit 2; }
python3 -c 'import yaml' >/dev/null 2>&1 || { echo "dangling-refs self-test: python3 with PyYAML is required" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
fails=0
allow="$tmp/allow.txt"; printf '# test\napp/external  by design\n' >"$allow"
# fixture <name> <volumes-and-env yaml for the container/pod spec> [extra kustomization lines] [extra resource yaml]
fixture() {
  local d="$tmp/$1"; mkdir -p "$d"
  cat >"$d/deploy.yaml" <<Y
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      containers:
      - name: c
        image: x
$2
Y
  { echo "apiVersion: kustomize.config.k8s.io/v1beta1"; echo "kind: Kustomization"; echo "resources: [deploy.yaml, extra.yaml]"; echo "$3"; } >"$d/kustomization.yaml"
  local extra=${4:-}
  [ -n "$extra" ] || extra='{apiVersion: v1, kind: ConfigMap, metadata: {name: unrelated, namespace: app}}'
  printf '%s\n' "$extra" >"$d/extra.yaml"
  echo x >"$d/a.txt"
}
expect() { # expect <ok|fail> <description> <fixture>
  local want=$1 what=$2 rc=0
  kustomize build "$tmp/$3" 2>"$tmp/kerr" | python3 -I "$gate" "$3" "$allow" >"$tmp/out" 2>&1 || rc=$?
  if { [ "$want" = ok ] && [ "$rc" -eq 0 ]; } || { [ "$want" = fail ] && [ "$rc" -ne 0 ]; }; then echo "ok    $what"
  else echo "FAIL  $what (wanted $want, exit $rc)"; sed 's/^/        /' "$tmp/out" "$tmp/kerr"; fails=$((fails + 1)); fi
}
VOL='      volumes: [{name: v, configMap: {name: tpl}}]'
fixture missing "$VOL" ""
expect fail "a mounted ConfigMap that nothing generates" missing
fixture gen "$VOL" $'namespace: app\nconfigMapGenerator:\n- name: tpl\n  files: [a.txt]'
expect ok   "a generated ConfigMap, hash suffix rewritten by kustomize" gen
fixture gen-nohash "$VOL" $'namespace: app\nconfigMapGenerator:\n- name: tpl\n  files: [a.txt]\n  options: {disableNameSuffixHash: true}'
expect ok   "a generated ConfigMap without hash suffix" gen-nohash
fixture opt $'      volumes: [{name: v, configMap: {name: tpl, optional: true}}]' ""
expect ok   "an optional reference" opt
fixture secret-env $'        env: [{name: P, valueFrom: {secretKeyRef: {name: sec, key: k}}}]' ""
expect fail "a secretKeyRef to a missing Secret" secret-env
fixture secret-cert $'        envFrom: [{secretRef: {name: certsec}}]' "" $'apiVersion: cert-manager.io/v1\nkind: Certificate\nmetadata: {name: c, namespace: app}\nspec: {secretName: certsec}'
expect ok   "a Secret made by a Certificate of the render" secret-cert
fixture other-ns $'      imagePullSecrets: [{name: pull}]' "" $'apiVersion: v1\nkind: Secret\nmetadata: {name: pull, namespace: elsewhere}'
expect fail "a Secret of the same name in another namespace does not count" other-ns
fixture allowed $'      volumes: [{name: v, projected: {sources: [{secret: {name: external}}]}}]' ""
expect ok   "an allow-listed name (namespace/name)" allowed
fixture proj $'      volumes: [{name: v, projected: {sources: [{configMap: {name: nothere}}]}}]' ""
expect fail "a projected source is looked at" proj
[ "$fails" -eq 0 ] || { echo "$fails check-dangling-refs self-test(s) failed" >&2; exit 1; }
echo "check-dangling-refs self-test: all passed"
