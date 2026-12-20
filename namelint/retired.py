#!/usr/bin/env python3
"""Retired names stay retired: no file name and no line of a tracked text file may carry a name listed as `token` in the list,
outside the paths listed as `keep` (dated records). A regression guard for completed renames, e.g. the network plan's former
version suffix. usage: retired.py <root> <list>   -- prints the findings, exit 1 when there is one"""
import fnmatch, os, re, sys
root, list_file = sys.argv[1], sys.argv[2]
tokens, keep = [], []
for l in open(list_file):
    l = l.strip()
    if not l or l.startswith("#"): continue
    kind, _, val = l.partition(" ")
    (tokens if kind == "token" else keep).append(val.strip())
if not tokens: sys.exit("retired.py: no token in " + list_file)
pat = re.compile(r"(?i)(?<![a-z0-9])(?:" + "|".join(tokens) + ")")
SKIP = (".git", "node_modules", "target", ".terraform", "__pycache__")
BINARY = (".png", ".jpg", ".gz", ".sops", ".age", ".enc", ".lock")
findings = 0
for dp, dn, fn in os.walk(root):
    dn[:] = [d for d in dn if d not in SKIP]
    for f in fn:
        p = os.path.normpath(os.path.relpath(os.path.join(dp, f), root))
        if any(fnmatch.fnmatch(p, g) for g in keep): continue
        if pat.search(p):
            print(f"{p}: retired name in the path"); findings += 1
        if p.endswith(BINARY): continue
        try: text = open(os.path.join(root, p), encoding="utf-8").read()
        except (UnicodeDecodeError, OSError): continue
        for i, line in enumerate(text.split("\n"), 1):
            if pat.search(line):
                print(f"{p}:{i}: {line.strip()[:120]}"); findings += 1
print("retired names left:", findings)
sys.exit(1 if findings else 0)
