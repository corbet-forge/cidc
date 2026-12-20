#!/usr/bin/env python3
"""No `home` in the names of our own sites. A regression guard for the renamed families, not a ban on the word:
`home` also means the UNIX home directory, home-manager, other people's products and the household category, which are out of scope.
A finding is `home` JOINED to a site word (nas, cluster, lan, s3, forge, probe, tenant, site, k8s, move, render, context, store ...) in a
tracked file name or in a non-comment line of a code file. Comments, markdown, dated archives and rendered trees are not checked.
usage: name-lint.py [--exclude PREFIX]... <root> <allowlist>   -- prints the findings, exit 1 when there is one"""
import argparse, os, re, sys
ap = argparse.ArgumentParser(description=__doc__)
ap.add_argument('--exclude', action='append', default=[], metavar='PREFIX',
                help='path prefix relative to root to exclude (repeatable)')
ap.add_argument('root')
ap.add_argument('allowlist')
args = ap.parse_args()
root, allow_file = args.root, args.allowlist
excludes = tuple(e for e in args.exclude if e)
allow = []
for l in open(allow_file):
    l = l.rstrip('\n')
    if not l.strip() or l.lstrip().startswith('#'): continue
    allow.append(re.compile(l.split('  # ')[0].strip()))
W = r'(?:nas|cluster|lan|s3|forge|probe|tenant|site|k8s|move|render|context|store|ns|tun|g0|g1|planes|ingress|devices|profile|specials|routes|vm|gw|gateway|provider|label|kube|kubeconfig|bao|openbao|tier)'
JOINED = re.compile(r'(?i)(?<![a-z])home[-_.]?' + W + r'(?![a-z])|(?<![a-z])' + W + r'[-_.]?home(?![a-z])')
CODE = re.compile(r'\.(nix|toml|tf|hcl|rs|py|sh|lua|yaml|yml|json|cfg|conf)$')
def ok(s): return any(r.search(s) for r in allow)
SKIP = ('.git', 'node_modules', 'target', '.terraform', '__pycache__')
files = []
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in SKIP]
    files += [os.path.normpath(os.path.relpath(os.path.join(dp, f), root)) for f in fn]
findings = []
for p in files:
    if not p or (excludes and p.startswith(excludes)): continue
    for m in JOINED.finditer(p):
        if not ok(p) and not ok(m.group(0)): findings.append((p, '-', m.group(0)))
    if not CODE.search(p): continue
    try: lines = open(os.path.join(root, p), errors='ignore').read().split('\n')
    except Exception: continue
    for i, l in enumerate(lines, 1):
        if 'home' not in l.lower(): continue
        if l.lstrip().startswith(('#', '//', '--', '*', '/*')): continue
        code = re.split(r'\s#\s|\s//\s', l)[0]
        for m in JOINED.finditer(code):
            if ok(m.group(0)) or ok(code.strip()) or ok(p): continue
            findings.append((p, str(i), m.group(0)))
by = {}
for a, b, c in findings: by.setdefault(c, []).append((a, b))
for tok, locs in sorted(by.items(), key=lambda kv: -len(kv[1])):
    print(f"{len(locs):4d} {tok}   e.g. {locs[0][0]}:{locs[0][1]}")
print("findings:", len(findings), "distinct:", len(by))
sys.exit(1 if findings else 0)
