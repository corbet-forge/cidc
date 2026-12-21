#!/usr/bin/env -S python3 -I
# One kustomize render in (stdin), one verdict out: every ConfigMap and Secret that a workload mounts or reads by name must be an object of
# the same render and namespace, be `optional: true`, or be listed in ci/dangling-refs-allow.txt. Covers Deployment, StatefulSet, DaemonSet,
# Job, CronJob, ReplicaSet and Pod: volumes (configMap, secret, projected sources), envFrom, env valueFrom configMapKeyRef/secretKeyRef,
# imagePullSecrets. A Certificate's spec.secretName and an ExternalSecret's target (spec.target.name, else its name) count as provided. kustomize rewrites references to generated objects (hash suffix) itself,
# so a reference that is not an object of the render is a real dangler (a generated ConfigMap that nothing produces leaves the pod hung).
# ci/dangling-refs-allow.txt: one `<namespace>/<name> <why it is external>` per line (a bare name matches in every namespace; keep that for nothing).
# Usage: kustomize build DIR | ci/check-dangling-refs.py DIR [allow-list-file]
import os
import sys

import yaml

label = sys.argv[1] if len(sys.argv) > 1 else "(stdin)"
allow_file = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "dangling-refs-allow.txt")
allow = set()
if os.path.exists(allow_file):
    for line in open(allow_file, encoding="utf-8"):
        line = line.strip()
        if line and not line.startswith("#"):
            allow.add(line.split()[0])

docs = [d for d in yaml.safe_load_all(sys.stdin) if isinstance(d, dict)]
have = set()
for d in docs:
    k, md = d.get("kind"), d.get("metadata") or {}
    ns = md.get("namespace") or "default"
    if k in ("ConfigMap", "Secret") and md.get("name"):
        have.add((k, ns, md["name"]))
    if k == "Certificate" and (d.get("spec") or {}).get("secretName"):
        have.add(("Secret", ns, d["spec"]["secretName"]))
    # an ExternalSecret (secrets plan step 8) makes the Secret spec.target.name, or its own name when the target names none
    if k == "ExternalSecret" and md.get("name"):
        have.add(("Secret", ns, ((d.get("spec") or {}).get("target") or {}).get("name") or md["name"]))

def podspec(d):
    k, s = d.get("kind"), d.get("spec") or {}
    if k == "Pod":
        return s
    if k == "CronJob":
        s = ((s.get("jobTemplate") or {}).get("spec") or {})
    return (s.get("template") or {}).get("spec")

bad = 0
for d in docs:
    if d.get("kind") not in ("Deployment", "StatefulSet", "DaemonSet", "Job", "CronJob", "ReplicaSet", "Pod"):
        continue
    ps = podspec(d)
    if not isinstance(ps, dict):
        continue
    md = d.get("metadata") or {}
    ns, who = md.get("namespace") or "default", f"{d['kind']}/{md.get('name')}"
    refs = []  # (kind, name, optional, where)
    def add(kind, ref, where):
        if isinstance(ref, dict) and ref.get("name"):
            refs.append((kind, ref["name"], bool(ref.get("optional")), where))
    for v in ps.get("volumes") or []:
        if "configMap" in v: add("ConfigMap", v["configMap"], f"volume {v.get('name')}")
        if "secret" in v: add("Secret", {"name": v["secret"].get("secretName"), "optional": v["secret"].get("optional")}, f"volume {v.get('name')}")
        for p in ((v.get("projected") or {}).get("sources") or []):
            if "configMap" in p: add("ConfigMap", p["configMap"], f"projected {v.get('name')}")
            if "secret" in p: add("Secret", p["secret"], f"projected {v.get('name')}")
    for key in ("containers", "initContainers", "ephemeralContainers"):
        for c in ps.get(key) or []:
            for ef in c.get("envFrom") or []:
                if "configMapRef" in ef: add("ConfigMap", ef["configMapRef"], f"envFrom of {c.get('name')}")
                if "secretRef" in ef: add("Secret", ef["secretRef"], f"envFrom of {c.get('name')}")
            for e in c.get("env") or []:
                vf = e.get("valueFrom") or {}
                if "configMapKeyRef" in vf: add("ConfigMap", vf["configMapKeyRef"], f"env {e.get('name')}")
                if "secretKeyRef" in vf: add("Secret", vf["secretKeyRef"], f"env {e.get('name')}")
    for ip in ps.get("imagePullSecrets") or []:
        add("Secret", ip, "imagePullSecrets")
    for kind, name, optional, where in refs:
        if optional or (kind, ns, name) in have or name in allow or f"{ns}/{name}" in allow:
            continue
        print(f"check-dangling-refs: {label}: {who} ({ns}) uses {kind} {name!r} ({where}), which this render does not produce", file=sys.stderr)
        bad += 1
sys.exit(1 if bad else 0)
