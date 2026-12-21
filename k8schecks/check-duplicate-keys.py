#!/usr/bin/env -S python3 -I
# Fails on a duplicate mapping key in any tracked YAML file. YAML parsers keep the LAST of two equal keys without a word, so a second
# top-level `configMapGenerator:` in a kustomization.yaml silently drops the first, while the render stays green. Multi-document files
# work; sops-encrypted files are skipped (their `sops:` block is not ours and carries no keys kustomize reads). Generated trees are
# skipped with a repeatable --skip-prefix PREFIX (see below).
# Usage: check-duplicate-keys.py [--skip-prefix PREFIX]... [repository-root | file...]     (needs python3 with PyYAML)
# --skip-prefix takes a repository-relative path prefix to skip in directory mode; repeat it per prefix. When no flag is given,
# CHECK_DUPLICATE_KEYS_SKIP_PREFIX (colon-separated prefixes) is used instead; when neither is set, nothing is skipped.
import os
import subprocess
import sys

import yaml

ENV_SKIP_PREFIX = "CHECK_DUPLICATE_KEYS_SKIP_PREFIX"


class Loader(yaml.SafeLoader):
    pass


def construct_mapping(loader, node, deep=False):
    seen = {}
    for knode, _ in node.value:
        if knode.tag == "tag:yaml.org,2002:merge":
            continue
        try:
            key = loader.construct_object(knode, deep=True)
            hash(key)
        except Exception:
            continue
        if key in seen:
            loader.dup.append((key, seen[key], knode.start_mark.line + 1))
        else:
            seen[key] = knode.start_mark.line + 1
    return yaml.SafeLoader.construct_mapping(loader, node, deep)


Loader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, construct_mapping)


def check(path):
    with open(path, encoding="utf-8") as fh:
        text = fh.read()
    if "\nsops:" in text and ("ENC[AES256_GCM" in text):
        return []
    found = []
    try:
        loader = Loader(text)
        loader.dup = []
        try:
            while loader.check_data():
                loader.get_data()
        finally:
            found = loader.dup
            loader.dispose()
    except yaml.YAMLError as e:
        print(f"check-duplicate-keys: note: {path}: not parsed ({str(e).splitlines()[0]})", file=sys.stderr)
        return found
    return [(path, k, a, b) for k, a, b in found]


def parse_args(argv):
    skip = []
    pos = []
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--skip-prefix":
            i += 1
            if i >= len(argv):
                print("check-duplicate-keys: --skip-prefix needs a PREFIX argument", file=sys.stderr)
                sys.exit(2)
            skip.append(argv[i])
        elif a.startswith("--skip-prefix="):
            skip.append(a[len("--skip-prefix="):])
        elif a == "--":
            pos.extend(argv[i + 1:])
            break
        elif a.startswith("--"):
            print(f"check-duplicate-keys: unknown option {a!r}", file=sys.stderr)
            sys.exit(2)
        else:
            pos.append(a)
        i += 1
    if not skip:
        env = os.environ.get(ENV_SKIP_PREFIX, "")
        if env:
            skip = [p for p in env.split(":") if p]
    return pos, tuple(skip)


def main():
    args, skip_prefix = parse_args(sys.argv[1:])
    if len(args) == 1 and os.path.isdir(args[0]):
        root = args[0]
        out = subprocess.run(["git", "-C", root, "ls-files", "-z", "*.yaml", "*.yml"], check=True, capture_output=True).stdout
        files = [os.path.join(root, f) for f in out.decode().split("\0") if f and not f.startswith(skip_prefix)]
    elif args:
        files = args
    else:
        top = subprocess.run(["git", "rev-parse", "--show-toplevel"], check=True, capture_output=True, text=True).stdout.strip()
        root = top
        out = subprocess.run(["git", "-C", root, "ls-files", "-z", "*.yaml", "*.yml"], check=True, capture_output=True).stdout
        files = [os.path.join(root, f) for f in out.decode().split("\0") if f and not f.startswith(skip_prefix)]
    bad = 0
    for f in files:
        if not os.path.isfile(f):
            continue
        for path, key, first, second in check(f):
            print(f"check-duplicate-keys: {path}: key {key!r} at line {second} repeats line {first} (the first value is silently dropped)", file=sys.stderr)
            bad += 1
    if bad:
        sys.exit(1)
    print(f"check-duplicate-keys: ok ({len(files)} files)")


main()
