#!/usr/bin/env bash
# Pure-stdin offline test of check-dangling-refs.py: feeds YAML documents
# straight to the gate's stdin; no kustomize, no render. Needs python3 + PyYAML.
# Run: k8schecks/dangling-refs-stdin.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gate="$here/check-dangling-refs.py"
command -v python3 >/dev/null 2>&1 || { echo "dangling-refs-stdin self-test: python3 is required" >&2; exit 2; }
python3 -c 'import yaml' >/dev/null 2>&1 || { echo "dangling-refs-stdin self-test: python3 with PyYAML is required" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
fails=0
allow="$tmp/allow.txt"; printf '# test\napp/external  by design\n' >"$allow"
expect() { # expect <ok|fail> <description> <fixture>
  local want=$1 what=$2 rc=0
  python3 -I "$gate" "$3" "$allow" <"$tmp/$3.yaml" >"$tmp/out" 2>&1 || rc=$?
  if { [ "$want" = ok ] && [ "$rc" -eq 0 ]; } || { [ "$want" = fail ] && [ "$rc" -ne 0 ]; }; then echo "ok    $what"
  else echo "FAIL  $what (wanted $want, exit $rc)"; sed 's/^/        /' "$tmp/out"; fails=$((fails + 1)); fi
}
deploy() { # deploy <name> <indent-of-volume-line> <volume-yaml> -- writes a Deployment fixture
  local name=$1 vol=$2
  {
    printf 'apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web, namespace: app}\nspec:\n  template:\n    spec:\n      containers:\n      - name: c\n        image: x\n%s\n' "$vol"
  } >"$tmp/$name.yaml"
}
VOL_CM='      volumes: [{name: v, configMap: {name: tpl}}]'
# 1. missing ConfigMap
deploy missing "$VOL_CM"
expect fail "a mounted ConfigMap that nothing produces is refused" missing
# 2. present ConfigMap
deploy present "$VOL_CM"
cat >>"$tmp/present.yaml" <<'Y'
---
apiVersion: v1
kind: ConfigMap
metadata: {name: tpl, namespace: app}
Y
expect ok   "a mounted ConfigMap of the same render and namespace passes" present
# 3. optional: true
deploy opt '      volumes: [{name: v, configMap: {name: tpl, optional: true}}]'
expect ok   "an optional reference passes" opt
# 4. missing secretKeyRef
cat >"$tmp/missing-secret.yaml" <<'Y'
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      containers:
      - name: c
        image: x
        env: [{name: P, valueFrom: {secretKeyRef: {name: sec, key: k}}}]
Y
expect fail "a secretKeyRef to a missing Secret is refused" missing-secret
# 5. Certificate spec.secretName counts as provided
cat >"$tmp/cert.yaml" <<'Y'
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      containers:
      - name: c
        image: x
        envFrom: [{secretRef: {name: certsec}}]
---
apiVersion: cert-manager.io/v1
kind: Certificate
metadata: {name: c, namespace: app}
spec: {secretName: certsec}
Y
expect ok   "a Secret made by a Certificate spec.secretName counts as provided" cert
# 6. ExternalSecret spec.target.name counts as provided
cat >"$tmp/exttarget.yaml" <<'Y'
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      containers:
      - name: c
        image: x
        envFrom: [{secretRef: {name: extsec}}]
---
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata: {name: ingress, namespace: app}
spec: {target: {name: extsec}}
Y
expect ok   "a Secret made by an ExternalSecret spec.target.name counts as provided" exttarget
# 7. ExternalSecret fallback to its own metadata.name
cat >"$tmp/extname.yaml" <<'Y'
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      containers:
      - name: c
        image: x
        envFrom: [{secretRef: {name: ingress}}]
---
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata: {name: ingress, namespace: app}
spec: {}
Y
expect ok   "an ExternalSecret with no target name provides its own name" extname
# 8. cross-namespace Secret does not count
cat >"$tmp/otherns.yaml" <<'Y'
apiVersion: apps/v1
kind: Deployment
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      imagePullSecrets: [{name: pull}]
      containers:
      - name: c
        image: x
---
apiVersion: v1
kind: Secret
metadata: {name: pull, namespace: elsewhere}
Y
expect fail "a Secret of the same name in another namespace does not count" otherns
# 9. allow-listed namespace/name
deploy allowed '      volumes: [{name: v, projected: {sources: [{secret: {name: external}}]}}]'
expect ok   "an allow-listed name (namespace/name) passes" allowed
# projected ConfigMap missing
deploy proj '      volumes: [{name: v, projected: {sources: [{configMap: {name: nothere}}]}}]'
expect fail "a projected ConfigMap source that nothing produces is refused" proj
# 10. pod-spec extraction for the other workload kinds
for kind in StatefulSet DaemonSet Job Pod; do
  cat >"$tmp/kind-$kind.yaml" <<Y
apiVersion: apps/v1
kind: $kind
metadata: {name: web, namespace: app}
spec:
  template:
    spec:
      volumes: [{name: v, configMap: {name: tpl}}]
      containers:
      - name: c
        image: x
Y
  if [ "$kind" = Pod ]; then
    # A bare Pod carries its pod spec directly under spec (no template).
    cat >"$tmp/kind-$kind.yaml" <<'Y'
apiVersion: v1
kind: Pod
metadata: {name: web, namespace: app}
spec:
  volumes: [{name: v, configMap: {name: tpl}}]
  containers:
  - name: c
    image: x
Y
  fi
  expect fail "$kind pod-spec extraction: a mounted ConfigMap nothing produces is refused" "kind-$kind"
done
cat >"$tmp/kind-CronJob.yaml" <<'Y'
apiVersion: batch/v1
kind: CronJob
metadata: {name: web, namespace: app}
spec:
  jobTemplate:
    spec:
      template:
        spec:
          volumes: [{name: v, configMap: {name: tpl}}]
          containers:
          - name: c
            image: x
Y
expect fail "CronJob pod-spec extraction: a mounted ConfigMap nothing produces is refused" kind-CronJob
[ "$fails" -eq 0 ] || { echo "$fails check-dangling-refs (stdin) self-test(s) failed" >&2; exit 1; }
echo "check-dangling-refs (stdin) self-test: all passed"
