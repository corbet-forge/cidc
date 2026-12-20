#!/usr/bin/env bash
# Writes the `inputs` of script tests in checks/script-tests.json from what each test touches.
#
# For every named test (default: all) it builds `lib.scriptTests.traces.<name>`: the test against the WHOLE source,
# in the same sandbox and under the same strace as its check. From that trace:
#   files  every repository path the test opened, stat'ed, executed or probed (a probed path that does not exist is
#          kept: the check includes it the moment it appears), without directories and without what `dirs` covers
#   dirs   every directory the test listed (included whole), and a directory it only stat'ed when no file below it
#          is in `files` (otherwise the reduced source would not have it at all)
# A test that fails against the whole source gets no inputs and is reported: it is not a derivation as it is, and stays
# a run line of its workflow. A test that probes .git is reported for a look: the sandbox is a checkout without .git.
#
# Usage: script-tests-trace.sh [--repo DIR] [--table FILE] [NAME...]     (flakes see tracked files only: `git add` a new test first)
set -euo pipefail
root=${SCRIPT_TESTS_REPO:-$(pwd)}
table=
while [ $# -gt 0 ]; do
  case "$1" in
    --repo)
      [ $# -ge 2 ] || { echo "script-tests-trace: --repo requires a directory" >&2; exit 2; }
      root=$2
      shift 2
      ;;
    --repo=*)
      root=${1#--repo=}
      shift
      ;;
    --table)
      [ $# -ge 2 ] || { echo "script-tests-trace: --table requires a file" >&2; exit 2; }
      table=$2
      shift 2
      ;;
    --table=*)
      table=${1#--table=}
      shift
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "script-tests-trace: unknown option: $1" >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done
root=$(cd "$root" && pwd)
if [ -z "$table" ]; then
  table=$root/checks/script-tests.json
else
  case "$table" in
    /*) ;;
    *) table=$(pwd)/$table ;;
  esac
fi
cd "$root"
if [ $# -eq 0 ]; then mapfile -t names < <(jq -r 'keys_unsorted[] | select(startswith("_") | not)' "$table"); else names=("$@"); fi
for n in "${names[@]}"; do jq -e --arg n "$n" 'has($n)' "$table" >/dev/null || { echo "script-tests-trace: no entry $n in checks/script-tests.json" >&2; exit 2; }; done

work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
installables=(); for n in "${names[@]}"; do installables+=(".#lib.scriptTests.traces.$n"); done
nix build --no-link --keep-going --json "${installables[@]}" > "$work/built.json"
# name<TAB>output, matched by the derivation name script-trace-<name>
jq -r '.[] | [(.drvPath | capture("-script-trace-(?<n>.*)\\.drv$").n), .outputs.out] | @tsv' "$work/built.json" > "$work/pairs"

python3 -I - "$table" "$root" "$work/pairs" <<'EOF'
import json, os, sys
table_path, root, pairs = sys.argv[1:4]
with open(table_path) as fh:
    table = json.load(fh)
bad = []
for line in open(pairs):
    name, out = line.rstrip("\n").split("\t")
    rc = open(os.path.join(out, "rc")).read().strip()
    reads = json.load(open(os.path.join(out, "reads.json")))
    entry = table[name]
    if rc != "0":
        entry.pop("inputs", None)
        bad.append(f"{name}: exits {rc} against the whole source; last lines in {out}/log")
        continue
    if reads["git"]:
        print(f"script-tests-trace: {name}: probes .git (a checkout has one, a flake source never): check that its git calls do not depend on the enclosing repository", file=sys.stderr)
    dirs = sorted(d for d in reads["listed"] if d != ".")
    if "." in reads["listed"]:
        bad.append(f"{name}: lists the repository root; its input is the whole tree")
        dirs = ["."]
    def in_dirs(rel):
        return any(d == "." or rel == d or rel.startswith(d + "/") for d in dirs)
    files, stat_dirs = [], []
    for rel in reads["touched"]:
        if in_dirs(rel):
            continue
        (stat_dirs if os.path.isdir(os.path.join(root, rel)) else files).append(rel)
    for d in stat_dirs:
        if not any(f.startswith(d + "/") for f in files) and not any(x.startswith(d + "/") for x in dirs) and not in_dirs(d):
            print(f"script-tests-trace: {name}: the directory {d} is only stat'ed, no file below it is read: included whole", file=sys.stderr)
            dirs.append(d)
    dirs = sorted(set(dirs))
    dirs = [d for d in dirs if not any(d.startswith(o + "/") for o in dirs if o != ".")]  # a directory inside another is in it
    entry["inputs"] = {"files": sorted(files), "dirs": dirs}
    print(f"script-tests-trace: {name}: {len(files)} file(s), {len(entry["inputs"]["dirs"])} director(y/ies)", file=sys.stderr)
with open(table_path, "w") as fh:
    json.dump(table, fh, indent=2)
    fh.write("\n")
for b in bad:
    print(f"script-tests-trace: NOT A DERIVATION AS IT IS: {b}", file=sys.stderr)
sys.exit(1 if bad else 0)
EOF
