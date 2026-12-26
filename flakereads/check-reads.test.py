#!/usr/bin/env python3
# check-reads.py: the parse of an strace of an evaluation (threads interleaved, descriptors with paths, probes that fail)
# and the selection of checks from a list of changed paths.
import json
import os
import subprocess
import sys
import tempfile

tool = os.environ.get("CHECK_READS_BIN") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "check-reads.py")
fail = 0


def check(cond, what):
    global fail
    if not cond:
        print(f"FAIL: {what}")
        fail = 1


with tempfile.TemporaryDirectory() as t:
    root = os.path.join(t, "export")
    for d in ("nix", "catalog/providers", "machines/a"):
        os.makedirs(os.path.join(root, d))
    for f in ("flake.nix", "nix/a.nix", "nix/b.nix", "catalog/providers/x.toml", "machines/a/machine.toml"):
        open(os.path.join(root, f), "w").close()
    r = root
    trace = os.path.join(t, "st")
    with open(trace, "w") as fh:
        fh.write(f"""\
101 openat(AT_FDCWD, "{r}/flake.nix", O_RDONLY|O_CLOEXEC) = 5</x>
101 openat(7<{r}/nix>, "a.nix", O_RDONLY|O_NOFOLLOW|O_CLOEXEC) = 8<{r}/nix/a.nix>
102 newfstatat(7<{r}/nix>, "b.nix" <unfinished ...>
101 newfstatat(7<{r}/nix>, "missing.nix", 0x7ffd, AT_SYMLINK_NOFOLLOW) = -1 ENOENT (No such file or directory)
102 <... newfstatat resumed>{{st_mode=S_IFREG|0644, st_size=1, ...}}, AT_SYMLINK_NOFOLLOW) = 0
101 getdents64(9<{r}/catalog/providers>, 0x55 /* 3 entries */, 32768) = 80
101 newfstatat(AT_FDCWD, "{r}/catalog", {{st_mode=S_IFDIR|0755, ...}}, 0) = 0
101 access("{r}/hosts/new.nix", F_OK) = -1 ENOENT (No such file or directory)
101 openat(AT_FDCWD, "/nix/store/abc-source/x.nix", O_RDONLY) = 3
101 openat(AT_FDCWD, "eval", O_RDONLY) = -1 ENOENT (No such file or directory)
""")
    reads = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root], check=True, capture_output=True, text=True).stdout)
    check(reads["files"] == ["flake.nix", "nix/a.nix", "nix/b.nix"], f"files (an unfinished stat counts as read, a stat'ed directory does not): {reads['files']}")
    check(reads["dirs"] == ["catalog/providers"], f"dirs: {reads['dirs']}")
    check(reads["absent"] == ["hosts/new.nix", "nix/missing.nix"], f"absent (a relative path is not the export's): {reads['absent']}")

    rd = os.path.join(t, "reads")
    os.makedirs(rd)
    with open(os.path.join(rd, "a.json"), "w") as fh:
        json.dump(reads, fh)
    with open(os.path.join(rd, "b.json"), "w") as fh:
        json.dump({"files": ["nix/b.nix"], "dirs": [], "absent": []}, fh)

    def select(*changed):
        p = subprocess.run([sys.executable, "-I", tool, "select", rd, "a", "b", "c"], input="\n".join(changed) + "\n", check=True, capture_output=True, text=True)
        return p.stdout.split()

    check(select("docs/x.md") == ["c"], "an unrelated change selects only the untraced check")
    check(select("nix/a.nix") == ["a", "c"], "a read file selects its check")
    check(select("nix/b.nix") == ["a", "b", "c"], "a file both read selects both")
    check(select("catalog/providers/new.toml") == ["a", "c"], "a file below a listed directory selects")
    check(select("hosts/new.nix") == ["a", "c"], "the creation of a probed path selects")
    check(select("nix/missing.nix/inner") == ["a", "c"], "a path below a probed one selects")
    check(select("catalog/other.toml") == ["c"], "a stat'ed directory alone selects nothing")
    check(select() == ["c"], "no change: only the untraced check")

# --- the per-input selection of a flake.lock change -------------------------------------------------------------------------------------
# Real pairs (flake.lock narHash -> the store path Nix gave the source tree; the paths were read from an strace of an evaluation).
VECTORS = {
    "sha256-H83yz/do+hjOO0uujHyH8RgtIQP2v7Mw+cLwcZK/xKc=": "/nix/store/2010s04mqpq7q1kch0ddc9b429s2vh9v-source",
    "sha256-l0KFg5HjrsfsO/JpG+r7fRrqm12kzFHyUHqHCVpMMbI=": "/nix/store/01x5k4nlxcpyd85nnr0b9gm89rm8ff4x-source",
    "sha256-eINUtQW48bf9G3EYprthHMll8VDKxaXQP52TZFuwMmE=": "/nix/store/v3yzs42ycmx17dfl5qzn00x6wxw4xrgz-source",
    "sha256-Vy1rq5AaRuLzOxct8nz4T6wlgyUR7zLU309k9mBC768=": "/nix/store/yj1wxm9hh8610iyzqnz75kvs6xl8j3my-source",
}
NIXPKGS, UTILS, DEPLOY, SYSTEMS = list(VECTORS)

sys.dont_write_bytecode = True
import importlib.util  # noqa: E402

spec = importlib.util.spec_from_file_location("check_reads", tool)
cr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cr)

for h, path in VECTORS.items():
    check(cr.source_path(h) == path, f"source_path({h}) is {path}, not {cr.source_path(h)}")
check(cr.source_path("sha1-AAAA") is None, "only a sha256 narHash names a store path")


def lock(**nodes):
    """A flake.lock whose nodes are name=(narHash, rev); `nixpkgs` and the rest follow root's inputs."""
    n = {"root": {"inputs": {k: k for k in nodes}}}
    for k, (h, rev) in nodes.items():
        n[k] = {"locked": {"narHash": h, "rev": rev, "type": "github"}, "original": {"type": "github", "repo": k}}
    return {"nodes": n, "root": "root", "version": 7}


def write(path, doc):
    with open(path, "w") as fh:
        json.dump(doc, fh)


with tempfile.TemporaryDirectory() as t:
    # ---- parse --lock: which inputs, how often the lock was opened, who uses metadata
    root = os.path.join(t, "export")
    os.makedirs(os.path.join(root, "nix"))
    for f, text in {"flake.nix": "{ outputs = { self }: { rev = self.rev or self.dirtyRev; }; }", "flake.lock": "{}",
                    "nix/a.nix": "{ x = 1; }"}.items():
        with open(os.path.join(root, f), "w") as fh:
            fh.write(text)
    lk = os.path.join(t, "flake.lock")
    write(lk, lock(nixpkgs=(NIXPKGS, "r1"), utils=(UTILS, "r2"), deploy=(DEPLOY, "r3"), systems=(SYSTEMS, "r4")))
    trace = os.path.join(t, "st")
    nixpkgs, utils = VECTORS[NIXPKGS], VECTORS[UTILS]
    with open(trace, "w") as fh:
        fh.write(f"""\
101 openat(AT_FDCWD, "{root}/flake.nix", O_RDONLY|O_CLOEXEC) = 5</x>
101 openat2(7<{root}>, "flake.lock", {{flags=O_RDONLY|O_CLOEXEC, resolve=RESOLVE_NO_SYMLINKS|RESOLVE_BENEATH}}, 24) = 8<{root}/flake.lock>
101 newfstatat(7<{root}>, "flake.lock", {{st_mode=S_IFREG|0664, st_size=2, ...}}, AT_SYMLINK_NOFOLLOW) = 0
101 openat(AT_FDCWD, "{nixpkgs}", O_RDONLY|O_NOFOLLOW|O_CLOEXEC) = 9<{nixpkgs}>
101 openat2(9<{nixpkgs}>, "flake.nix", {{flags=O_RDONLY|O_CLOEXEC}}, 24) = 12<{nixpkgs}/flake.nix>
102 openat2(12<{nixpkgs}/lib>, "default.nix" <unfinished ...>
101 newfstatat(AT_FDCWD, "{utils}/flake.nix", {{st_mode=S_IFREG|0444, ...}}, 0) = 0
101 openat(AT_FDCWD, "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-bash-5.3/bin/bash", O_RDONLY) = 3
101 openat(AT_FDCWD, "{root}/nix/a.nix", O_RDONLY) = 3
""")
    reads = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root, "--lock", lk], check=True, capture_output=True, text=True).stdout)
    got = reads["lock"]
    check(got["inputs"] == ["nixpkgs", "utils"], f"inputs are the lock nodes whose source tree was touched (a stat counts, a store path of something else does not): {got['inputs']}")
    check(got["opens"] == 1, f"one open of flake.lock is Nix loading it (a stat is not an open): {got['opens']}")
    check("sensitive" not in got and "meta" not in got, f"without --drv the metadata sensitivity is not measured (absent, so a lock change selects the check): {got}")
    def drv_section(*flags):
        out = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root, "--lock", lk, *flags], check=True, capture_output=True, text=True).stdout)
        return out["lock"].get("sensitive", "absent")
    check(drv_section("--drv", "/nix/store/a.drv", "--drv-perturbed", "/nix/store/a.drv") is False, "the same derivation on the perturbed lock: not sensitive")
    check(drv_section("--drv", "/nix/store/a.drv", "--drv-perturbed", "/nix/store/b.drv") is True, "another derivation on the perturbed lock: sensitive")
    check(drv_section("--drv", "/nix/store/a.drv", "--drv-perturbed", "") is True, "the perturbed evaluation failed: sensitive")
    check(drv_section("--drv", "", "--drv-perturbed", "") is True, "the traced evaluation failed: sensitive")
    check(got["shape"] == cr.lock_shape(json.load(open(lk))), "shape is the fingerprint of the lock")
    check(sorted(got["roles"]) == got["inputs"] and set(got["roles"]) <= set(got["known"]), f"roles of the touched inputs and the known node ids: {got}")
    plain = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root], check=True, capture_output=True, text=True).stdout)
    check("lock" not in plain, "without --lock the trace has no lock section")
    with open(trace, "a") as fh:
        fh.write(f'103 openat(AT_FDCWD, "{root}/flake.lock", O_RDONLY) = 11</x>\n')
    again = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root, "--lock", lk], check=True, capture_output=True, text=True).stdout)
    check(again["lock"]["opens"] == 2, f"a second open is an expression reading the lock: {again['lock']['opens']}")
    broken = os.path.join(t, "broken.lock")
    with open(broken, "w") as fh:
        fh.write("{ not json")
    nolock = json.loads(subprocess.run([sys.executable, "-I", tool, "parse", trace, root, "--lock", broken], check=True, capture_output=True, text=True).stdout)
    check("lock" not in nolock, "an unreadable lock leaves the section out (every check is then touched by a lock change)")

    # ---- select with the two lock files
    old = lock(nixpkgs=(NIXPKGS, "r1"), utils=(UTILS, "r2"), deploy=(DEPLOY, "r3"))
    bump = lock(nixpkgs=(NIXPKGS, "r1"), utils=(UTILS, "r2"), deploy=("sha256-" + "A" * 43 + "=", "r9"))
    shape = cr.lock_shape(old)
    rd = os.path.join(t, "reads2")
    os.makedirs(rd)

    def trace_of(inputs, **over):
        doc = {"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": [],
               "lock": {"inputs": inputs, "opens": 1, "sensitive": False, "shape": shape}}
        doc["lock"].update(over)
        return doc

    write(os.path.join(rd, "uses-deploy.json"), trace_of(["nixpkgs", "deploy"]))
    write(os.path.join(rd, "uses-utils.json"), trace_of(["nixpkgs", "utils"]))
    write(os.path.join(rd, "reads-the-lock.json"), trace_of(["nixpkgs"], opens=2))
    write(os.path.join(rd, "uses-metadata.json"), trace_of(["nixpkgs"], sensitive=True))
    write(os.path.join(rd, "not-measured.json"), {"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": [], "lock": {"inputs": ["nixpkgs"], "opens": 1, "shape": shape}})
    write(os.path.join(rd, "no-input.json"), trace_of([]))
    write(os.path.join(rd, "stale-shape.json"), trace_of(["nixpkgs"], shape="0" * 64))
    write(os.path.join(rd, "old-format.json"), {"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": []})
    write(os.path.join(rd, "whole-repo.json"), {"files": ["catalog/x.toml"], "dirs": ["."], "absent": [], "lock": {"inputs": ["nixpkgs"], "opens": 1, "sensitive": False, "shape": shape}})
    write(os.path.join(rd, "pure.json"), {"files": ["catalog/x.toml"], "dirs": [], "absent": [], "lock": {"inputs": ["nixpkgs"], "opens": 1, "sensitive": False, "shape": shape}})
    names = ["uses-deploy", "uses-utils", "reads-the-lock", "uses-metadata", "not-measured", "no-input", "stale-shape", "old-format", "whole-repo", "pure"]
    lo, ln = os.path.join(t, "old.lock"), os.path.join(t, "new.lock")
    write(lo, old)
    write(ln, bump)

    def lselect(changed, *flags):
        p = subprocess.run([sys.executable, "-I", tool, "select", rd, *names, *flags], input="\n".join(changed) + "\n", check=True, capture_output=True, text=True)
        return p.stdout.split(), p.stderr

    sel, why = lselect(["flake.lock"], "--lock-old", lo, "--lock-new", ln)
    check(sel == ["uses-deploy", "reads-the-lock", "uses-metadata", "not-measured", "no-input", "stale-shape", "old-format", "whole-repo"],
          f"a bump of one input selects the checks that touched it, every check whose trace cannot tell and a check that lists the repository root: {sel}")
    check("touches the changed input deploy" in why and "uses-utils" not in why, "the reason names the changed input; a check on another input is not selected")
    check(cr.lock_delta(old, bump) == {"deploy"}, "lock_delta names the node whose locked source moved")
    # the same file under another node name, or a changed edge, is a structural change: every check is touched
    renamed = lock(nixpkgs=(NIXPKGS, "r1"), utils=(UTILS, "r2"), other=(DEPLOY, "r3"))
    write(ln, renamed)
    check(cr.lock_delta(old, renamed) is None, "a renamed node is a structural change")
    sel, _ = lselect(["flake.lock"], "--lock-old", lo, "--lock-new", ln)
    check(sel == [n for n in names if n != "pure"], f"a structural change selects every check that reads the lock (or lists the root): {sel}")
    follows = json.loads(json.dumps(old))
    follows["nodes"]["root"]["inputs"]["deploy"] = ["utils"]
    check(cr.lock_delta(old, follows) is None, "following another input is a structural change")
    # a lock file that cannot be read, or one missing: flake.lock is a read of every check that has it among its files, as before
    write(ln, bump)
    sel, _ = lselect(["flake.lock"], "--lock-old", lo)
    check(sel == [n for n in names if n != "pure"], f"without both lock files flake.lock selects what reads it: {sel}")
    with open(ln, "w") as fh:
        fh.write("not json")
    sel, _ = lselect(["flake.lock"], "--lock-old", lo, "--lock-new", ln)
    check(sel == [n for n in names if n != "pure"], f"an unreadable lock selects what reads flake.lock: {sel}")
    write(ln, bump)
    # other paths in the same change keep their own rule; flake.nix and nix/checks.nix are read by every evaluation and select them all
    sel, _ = lselect(["flake.nix", "flake.lock"], "--lock-old", lo, "--lock-new", ln)
    check(sel == [n for n in names if n != "pure"], f"flake.nix still selects every check that reads it: {sel}")
    sel, _ = lselect(["catalog/x.toml", "flake.lock"], "--lock-old", lo, "--lock-new", ln)
    check("pure" in sel and "uses-utils" not in sel, f"another changed path selects its own checks next to the lock rule: {sel}")
    sel, _ = lselect(["nix/a.nix"], "--lock-old", lo, "--lock-new", ln)
    check(sel == ["whole-repo"], f"lock files given but flake.lock unchanged: the lock rule does not apply; a check listing the root still sees any change: {sel}")
    # perturb-lock: other metadata, the same sources, the same structure
    pl = json.loads(subprocess.run([sys.executable, "-I", tool, "perturb-lock", lo], check=True, capture_output=True, text=True).stdout)
    check(pl["nodes"]["deploy"]["locked"]["narHash"] == old["nodes"]["deploy"]["locked"]["narHash"], "perturb-lock keeps the narHash (the same store paths)")
    check(pl["nodes"]["deploy"]["locked"]["rev"] != old["nodes"]["deploy"]["locked"]["rev"] and len(pl["nodes"]["deploy"]["locked"]["rev"]) == len(old["nodes"]["deploy"]["locked"]["rev"]),
          "perturb-lock changes every rev (and only its first character)")
    check(cr.lock_shape(pl) == cr.lock_shape(old), "perturb-lock keeps the structure")
    check(pl["nodes"]["root"] == old["nodes"]["root"], "perturb-lock leaves the root node alone")
    # the CLI
    out = subprocess.run([sys.executable, "-I", tool, "lock-delta", lo, ln], check=True, capture_output=True, text=True).stdout
    check(json.loads(out) == ["deploy"], f"lock-delta prints the changed nodes: {out}")
    write(ln, renamed)
    out = subprocess.run([sys.executable, "-I", tool, "lock-delta", lo, ln], check=True, capture_output=True, text=True).stdout
    check(json.loads(out) is None, f"lock-delta prints null for a structural change: {out}")

    # ---- the structure has moved since the trace (the batch itself only bumps): a trace with roles still selects per input
    traced = lock(nixpkgs=(NIXPKGS, "r1"), utils=(UTILS, "r2"), deploy=(DEPLOY, "r3"))

    def moved(edit, bumped):
        """A lock whose structure is `traced` after `edit`, and the same with the nodes `bumped` moved on."""
        a = json.loads(json.dumps(traced))
        edit(a)
        b = json.loads(json.dumps(a))
        for n in bumped:
            b["nodes"][n]["locked"]["rev"] = "r9"
        return a, b

    def add_names(doc):
        doc["nodes"]["root"]["inputs"]["names"] = "names"
        doc["nodes"]["names"] = {"original": {"url": "names"}, "locked": {"rev": "n1", "narHash": "sha256-" + "B" * 43 + "="}}

    roles, ids = cr.lock_roles(traced), cr.lock_ids(traced)

    def with_roles(inputs):
        return trace_of(inputs, shape=cr.lock_shape(traced), roles={ids[n]: roles[ids[n]] for n in inputs}, known=sorted(ids.values()))

    rd2 = os.path.join(t, "reads3")
    os.makedirs(rd2)
    write(os.path.join(rd2, "uses-deploy.json"), with_roles(["nixpkgs", "deploy"]))
    write(os.path.join(rd2, "uses-utils.json"), with_roles(["nixpkgs", "utils"]))
    write(os.path.join(rd2, "no-roles.json"), trace_of(["nixpkgs"], shape=cr.lock_shape(traced)))
    three = ["uses-deploy", "uses-utils", "no-roles"]

    def mselect(edit, bumped):
        a, b = moved(edit, bumped)
        write(lo, a)
        write(ln, b)
        p = subprocess.run([sys.executable, "-I", tool, "select", rd2, *three, "--lock-old", lo, "--lock-new", ln], input="flake.lock\n", check=True, capture_output=True, text=True)
        return p.stdout.split()

    sel = mselect(add_names, ["deploy"])
    check(sel == ["uses-deploy", "no-roles"], f"an input added elsewhere: per input as before, a trace without roles cannot tell: {sel}")
    sel = mselect(add_names, ["names"])
    check(sel == three, f"the changed input is newer than the traces: every check: {sel}")

    def rewire_root(doc):
        add_names(doc)
        doc["nodes"]["root"]["inputs"]["utils"] = "names"

    sel = mselect(rewire_root, ["deploy"])
    check(sel == three, f"an input the root no longer leads to: its readers are selected whatever moved: {sel}")

    def rewire_out(doc):
        add_names(doc)
        doc["nodes"]["deploy"]["inputs"] = {"nixpkgs": "names"}

    sel = mselect(rewire_out, ["utils"])
    check(sel == three, f"a touched input that leads somewhere else now is selected: {sel}")

    def follows_utils(doc):
        doc["nodes"]["deploy"]["inputs"] = {"x": ["utils"]}

    sel = mselect(follows_utils, ["utils"])
    check(sel == three, f"a new follows edge changes what deploy leads to: {sel}")

    def other_original(doc):
        add_names(doc)
        doc["nodes"]["utils"]["original"] = {"url": "elsewhere"}

    sel = mselect(other_original, ["deploy"])
    check(sel == three, f"an input asked for differently is selected: {sel}")

    def gone(doc):
        del doc["nodes"]["utils"]
        del doc["nodes"]["root"]["inputs"]["utils"]

    sel = mselect(gone, ["deploy"])
    check(sel == three, f"a removed input selects its readers: {sel}")

    two = json.loads(json.dumps(traced))
    two["nodes"]["root"]["inputs"]["also"] = "utils"
    split = json.loads(json.dumps(two))
    add_names(split)
    split["nodes"]["root"]["inputs"]["utils"] = "names"
    check(cr.lock_ids(two)["utils"] == "also", "a node two root inputs share has one id")
    shared = {"files": [], "dirs": [], "absent": [], "lock": {"inputs": ["utils"], "shape": "x", "roles": {"also": cr.lock_roles(two)["also"]}, "known": sorted(cr.lock_ids(two).values())}}
    check("wired differently" in (cr.lock_moved(shared["lock"], set(), split) or ""), "one of the two root inputs leads elsewhere now: its readers are selected")

    # Nix renumbers the nodes of one name: the id of an input is its path from the root, so a renamed node is the same input
    def renumber(doc):
        doc["nodes"]["utils_2"] = doc["nodes"].pop("utils")
        doc["nodes"]["root"]["inputs"]["utils"] = "utils_2"

    sel = mselect(renumber, ["deploy"])
    check(sel == ["uses-deploy", "no-roles"], f"a renamed node is the same input: {sel}")
    sel = mselect(renumber, ["utils_2"])
    check(sel == ["uses-utils", "no-roles"], f"and its bump is still seen under the new name: {sel}")
    chain = {"root": "root", "nodes": {"root": {"inputs": {"a": "a", "z": "z"}}, "a": {"inputs": {"p": ["z", "p"]}}, "z": {"inputs": {"p": "p1"}}, "p1": {}, "p2": {}}}
    check(cr.lock_edges(chain)[("a", "p")] == "p1", "a follows path is walked from the root")
    other = {**chain, "nodes": {**chain["nodes"], "z": {"inputs": {"p": "p2"}}}}
    check(cr.lock_ids(chain)["p1"] == cr.lock_ids(other)["p2"] == "a/p", "what a path leads to keeps the path as its id, so a bump there is seen by the reads of that path")
    check(cr.lock_ids(chain) == {"root": "", "a": "a", "z": "z", "p1": "a/p", "p2": "?p2"}, f"the id is the shortest path, the first by name: {cr.lock_ids(chain)}")
    loop = {"root": "root", "nodes": {"root": {"inputs": {"a": "a"}}, "a": {"inputs": {"p": ["a", "p"]}}}}
    check(cr.lock_edges(loop)[("a", "p")] is None, "a follows path that leads to itself resolves to nothing")

# a degenerate map (every trace empty) selects every check, loudly; a sound map still selects by reads
with tempfile.TemporaryDirectory() as t:
    for n in ("a", "b", "c"):
        write(os.path.join(t, f"{n}.json"), {"files": [], "dirs": [], "absent": []})
    r = subprocess.run([sys.executable, "-I", tool, "select", t, "a", "b", "c"], input="hosts/x.nix\n", capture_output=True, text=True)
    check(r.stdout.split() == ["a", "b", "c"] and "DEGENERATE MAP" in r.stderr, f"an all-empty map selects every check: {r.stdout!r} {r.stderr!r}")
    write(os.path.join(t, "a.json"), {"files": ["flake.nix"], "dirs": [], "absent": []})
    write(os.path.join(t, "b.json"), {"files": ["flake.nix"], "dirs": [], "absent": []})
    r = subprocess.run([sys.executable, "-I", tool, "select", t, "a", "b", "c"], input="hosts/x.nix\n", capture_output=True, text=True)
    check(r.stdout.split() == ["a", "b", "c"], f"one empty trace of three is still degenerate: {r.stdout!r}")
    write(os.path.join(t, "c.json"), {"files": ["hosts/x.nix"], "dirs": [], "absent": []})
    r = subprocess.run([sys.executable, "-I", tool, "select", t, "a", "b", "c"], input="hosts/x.nix\n", capture_output=True, text=True)
    check(r.stdout.split() == ["c"] and "DEGENERATE" not in r.stderr, f"a sound map selects by reads: {r.stdout!r}")

print("check-reads: ok" if fail == 0 else "check-reads: FAILED")
sys.exit(fail)
