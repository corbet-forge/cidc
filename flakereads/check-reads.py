#!/usr/bin/env python3
"""What a flake check reads, and which checks a change selects.

A check's evaluation is a function of the repository files it reads and of the locked inputs (flake.lock, which every
evaluation reads). Evaluating a check in a process of its own under strace records what that process touched:

  parse STRACE ROOT [--lock FILE [--drv A --drv-perturbed B]]
                                 the reads of one evaluation as JSON: {"files": [...], "dirs": [...], "absent": [...]}
                                   files   repository paths it opened, stat'ed or read a link of (a call whose result the trace
                                           does not show, an interleaved thread's `<unfinished ...>`, counts as read)
                                   dirs    directories it listed (readDir, a file set): any change below them counts
                                   absent  paths it probed that did not exist: their creation counts
                                 With --lock (the flake.lock the evaluation ran on) it adds "lock": {"inputs", "opens", "sensitive", "shape"}:
                                   inputs  the lock nodes whose source tree the evaluation touched (its store path follows from the node's
                                           narHash: source_path), by node name
                                   opens   how often flake.lock was opened: 1 is Nix loading it, more is a Nix expression reading it
                                   sensitive  whether the derivation moves with the metadata of the inputs (rev, lastModified, revCount),
                                           which an evaluation can read without opening a file: true when --drv (the derivation of the
                                           traced evaluation) and --drv-perturbed (the same check evaluated on a lock with other
                                           metadata, perturb-lock) differ or the latter is empty (the evaluation failed); absent when not measured
                                   shape   the structure of the lock (node names, input edges, original references)
                                   roles   for each of "inputs", by its id (lock_ids): what it asks for, where it leads, which root inputs lead to it
                                   known   the ids of all nodes of the lock; roles and known decide when the structure has changed since
  select READS_DIR NAME... [--lock-old FILE --lock-new FILE]
                                 of the named checks, those a change touches, one per line; the change is the list of changed
                                 paths on stdin (git diff --name-only --no-renames). A check without READS_DIR/NAME.json (never
                                 traced, or new) is selected. The reason for each selection goes to stderr.
                                 flake.lock is read by every evaluation, so a change of it used to select every check. With both lock
                                 files given, it selects (by lock_touches) the checks that touched a changed input, and every check whose
                                 trace cannot tell (no "lock" section, a changed structure, an expression that reads the lock or the
                                 metadata of an input, no input identified). A change of the structure itself selects every check.
                                 A trace older than the lock's present structure still selects per input, by the inputs' paths
                                 from the root (lock_moved): node names are numbered anew when an input comes or goes.
  perturb-lock FILE              FILE with other rev, lastModified and revCount in every locked node (the narHash stays, so the sources
                                 are the same store paths): the lock the metadata measurement evaluates on
  lock-delta OLD NEW             the lock nodes whose locked source differs, as JSON, or null when the structure differs (debugging)

Why that is enough: evaluation is pure, so an evaluation whose read files, listed directories and probed paths are all as they
were takes the same path and reads the same files again, and yields the same derivation. Not covered, by design: the time of
the commit (self.lastModified, cert-expiry); a periodic full run covers it.

The same holds for the inputs: an evaluation that never touched the source tree of a locked input, never read the lock itself
and whose derivation does not move when the metadata of the inputs does (measured with a perturbed lock) yields the same
derivation when only that input moves. Not covered, by design: an input's narHash used as a bare string without touching its tree
(the perturbation keeps it, or the source would not be found); the daily full run covers that, too.
"""
import base64
import hashlib
import json
import os
import re
import sys

STORE = "/nix/store"
NIX32 = "0123456789abcdfghijklmnpqrsvwxyz"

CALL = re.compile(r"^(?:\[pid\s+)?(\d+)\]? ([a-z0-9_]+)\((.*)$")
QUOTED = re.compile(r'"((?:[^"\\]|\\.)*)"')
FD = re.compile(r"^(AT_FDCWD|-?\d+)(?:<([^>]*)>)?")


def unescape(s):
    return re.sub(r"\\(.)", lambda m: m.group(1), s)


def nix32(raw):
    """Nix's base-32 text of a byte string (the characters of a store path's hash part)."""
    out = []
    for i in range((len(raw) * 8 + 4) // 5 - 1, -1, -1):
        j, k = divmod(i * 5, 8)
        c = (raw[j] >> k) | ((raw[j + 1] << (8 - k)) if j + 1 < len(raw) else 0)
        out.append(NIX32[c & 0x1F])
    return "".join(out)


def lock_edges(lock):
    """{(node, input name): the node it resolves to}: a "follows" path is walked from the root; an edge that cannot be resolved maps to None."""
    nodes = lock.get("nodes", {})

    def resolve(value, seen):
        if isinstance(value, str):
            return value if value in nodes else None
        node = lock.get("root")
        for i, step in enumerate(value):
            key = (node, step, i)
            if key in seen:
                return None
            node = resolve(nodes.get(node, {}).get("inputs", {}).get(step, []), seen | {key}) if node in nodes else None
        return node if value else None

    return {(n, k): resolve(v, frozenset()) for n, node in nodes.items() for k, v in node.get("inputs", {}).items()}


def lock_ids(lock):
    """{node name: the shortest input path from the root that leads to it, the first by name among equals}. Nix numbers nodes of one
    name (nixpkgs_11) anew when another input comes or goes, so a name does not say which input a node is across two structures; this does."""
    edges = lock_edges(lock)
    ids = {lock.get("root"): ""}
    level = [lock.get("root")]
    while level:
        found = {}
        for (p, k), t in edges.items():
            if p in level and t is not None and t not in ids:
                path = f"{ids[p]}/{k}".lstrip("/")
                found[t] = min(path, found.get(t, path))
        ids.update(found)
        level = list(found)
    return {n: ids.get(n, f"?{n}") for n in lock.get("nodes", {})}


def lock_roles(lock):
    """{node id (lock_ids): {"is": fingerprint of what it asks for and where its inputs lead, "root": the root's input names that lead to it}}."""
    edges, ids = lock_edges(lock), lock_ids(lock)
    roles = {}
    for n, node in lock.get("nodes", {}).items():
        own = {"original": node.get("original"), "flake": node.get("flake", True), "out": sorted((k, ids.get(t)) for (p, k), t in edges.items() if p == n)}
        roles[ids[n]] = {"is": hashlib.sha256(json.dumps(own, sort_keys=True).encode()).hexdigest()[:16],
                         "root": sorted(k for (p, k), t in edges.items() if t == n and p == lock.get("root"))}
    return roles


def source_path(nar_hash, name="source", store=STORE):
    """The store path Nix gives the source tree of a locked input: a fixed-output path of its NAR hash (sha256-<base64>)."""
    algo, _, b64 = nar_hash.partition("-")
    if algo != "sha256":
        return None
    fingerprint = f"source:sha256:{base64.b64decode(b64).hex()}:{store}:{name}".encode()
    folded = bytearray(20)
    for i, b in enumerate(hashlib.sha256(fingerprint).digest()):
        folded[i % 20] ^= b
    return f"{store}/{nix32(bytes(folded))}-{name}"


def lock_shape(lock):
    """A fingerprint of the structure of a flake.lock: which nodes exist, how they are wired, what the flake asked for. A bump of an
    input changes none of it; adding, removing or renaming an input, or following another one, does."""
    nodes = lock.get("nodes", {})
    shape = {
        "root": lock.get("root"),
        "version": lock.get("version"),
        "nodes": {n: {"inputs": v.get("inputs", {}), "original": v.get("original"), "flake": v.get("flake", True)} for n, v in nodes.items()},
    }
    return hashlib.sha256(json.dumps(shape, sort_keys=True).encode()).hexdigest()


def lock_delta(old, new):
    """The names of the lock nodes whose locked source differs, or None when the structure differs (every check is then touched)."""
    if lock_shape(old) != lock_shape(new):
        return None
    return {n for n, v in old["nodes"].items() if v.get("locked") != new["nodes"][n].get("locked")}


def read_lock(path):
    try:
        with open(path) as fh:
            lock = json.load(fh)
        return lock if isinstance(lock.get("nodes"), dict) else None
    except (OSError, ValueError, AttributeError):
        return None


def perturb_lock(lock):
    """The same lock with other metadata in every locked node: another rev, lastModified and revCount. The narHash stays, so Nix finds
    the same source trees (store paths) and an evaluation sees nothing but the other metadata."""
    out = json.loads(json.dumps(lock))
    for node in out["nodes"].values():
        locked = node.get("locked")
        if not locked:
            continue
        if isinstance(locked.get("rev"), str) and locked["rev"]:
            locked["rev"] = ("e" if locked["rev"][0] == "f" else "f") + locked["rev"][1:]
        for key in ("lastModified", "revCount"):
            if isinstance(locked.get(key), int):
                locked[key] += 7
    return out


def lock_reads(store_roots, lock_opens, lock, drv=None, drv_perturbed=None):
    """The "lock" section of a trace (see the docstring): store_roots are the store paths the evaluation touched."""
    by_path = {}
    for name, node in lock["nodes"].items():
        h = (node.get("locked") or {}).get("narHash")
        path = source_path(h) if h else None
        if path:
            by_path.setdefault(path, []).append(name)
    section = {"inputs": sorted({n for r in store_roots for n in by_path.get(r, [])}), "opens": lock_opens, "shape": lock_shape(lock)}
    # what select needs when the structure of the lock has moved on since this trace (lock_moved)
    roles, ids = lock_roles(lock), lock_ids(lock)
    section["roles"] = {ids[n]: roles[ids[n]] for n in section["inputs"]}
    section["known"] = sorted(ids.values())
    if drv is not None and drv_perturbed is not None:
        section["sensitive"] = not drv or not drv_perturbed or drv != drv_perturbed
    return section


def parse(trace, root, lock=None, drv=None, drv_perturbed=None):
    root = os.path.realpath(root)
    files, dirs, absent = set(), set(), set()
    store_roots, lock_opens = set(), 0
    for line in open(trace, errors="replace"):
        m = CALL.match(line)
        if not m:
            continue  # "<... resumed>" halves, signals, exits: the path was on the call's own line
        call, args = m.group(2), m.group(3)
        path = None
        if call == "getdents64":
            fd = FD.match(args)
            path = fd.group(2) if fd else None
        elif args.startswith('"'):  # open, stat, access, readlink, execve: the path first
            q = QUOTED.match(args)
            path = unescape(q.group(1)) if q else None
        else:  # the *at calls: a directory descriptor, then the path
            fd = FD.match(args)
            q = QUOTED.search(args, fd.end()) if fd else None
            if fd and q:
                rel = unescape(q.group(1))
                if rel.startswith("/"):
                    path = rel
                elif fd.group(2):
                    path = os.path.join(fd.group(2), rel) if rel else fd.group(2)
                elif fd.group(1) == "AT_FDCWD":
                    path = None  # relative to the process's directory: not the flake's (the evaluation names absolute paths)
            elif fd and fd.group(2):
                path = fd.group(2)  # fstat-like: the descriptor itself
        if not path:
            continue
        path = os.path.normpath(path)
        if path.startswith(STORE + "/"):
            store_roots.add("/".join(path.split("/")[:4]))  # the source tree of an input is a store path of its own
            continue
        if path == root:
            rel = "."
        elif path.startswith(root + "/"):
            rel = path[len(root) + 1:]
        else:
            continue
        if rel == "flake.lock" and call in ("open", "openat", "openat2") and ") = -1 " not in line:
            lock_opens += 1  # an unfinished call counts, too
        if call == "getdents64":
            dirs.add(rel)
        elif "<unfinished ...>" not in line and re.search(r"\) = -1 ENOENT", line):
            absent.add(rel)
        else:
            files.add(rel)
    absent -= files
    # a directory that was only stat'ed or opened (to list it, or on the way to a file) is not an input by itself
    files = {f for f in files if not os.path.isdir(os.path.join(root, f))}
    reads = {"files": sorted(files), "dirs": sorted(dirs), "absent": sorted(absent)}
    if lock is not None:
        reads["lock"] = lock_reads(store_roots, lock_opens, lock, drv, drv_perturbed)
    return reads


def touches(reads, path, files=True):
    """The reason a changed path touches these reads, or None. files=False leaves out the rule "it opened that very file" (flake.lock,
    whose reads lock_touches judges per input); a listed directory or a probed path still counts."""
    if files and path in reads["files"]:
        return f"reads {path}"
    for d in reads["dirs"]:
        if d == "." or path.startswith(d + "/"):
            return f"lists {d}/"
    parts = path.split("/")
    for i in range(1, len(parts) + 1):
        if "/".join(parts[:i]) in reads["absent"]:
            return f"probed {'/'.join(parts[:i])}, which {path} creates"
    return None


def lock_moved(lock, delta, new):
    """For a lock whose structure differs from the one of the trace `lock`, where node names mean nothing: why the change of the nodes
    `delta` of the lock `new` may touch these reads, or None. It cannot when every input the trace touched is still there (by its id),
    asks for the same, leads to the same nodes and is still reached by every input of the root that led to it (such an input now leads
    somewhere the trace never saw; any other parent the check went through is itself a touched input), when none of them is among the
    changed nodes and no changed node is one the trace did not know."""
    then, known = lock.get("roles"), lock.get("known")
    if new is None or then is None or known is None:
        return "the structure of flake.lock differs from the one it was traced with"
    ids, roles = lock_ids(new), lock_roles(new)
    changed = {ids[n] for n in delta}
    for n, was in then.items():
        now = roles.get(n)
        if now is None or now["is"] != was["is"] or not set(was["root"]) <= set(now["root"]):
            return f"the input {n} it touched is wired differently than when it was traced"
    hit = sorted(set(then) & changed)
    if hit:
        return f"touches the changed input {hit[0]}"
    unknown = sorted(changed - set(known))
    return f"the changed input {unknown[0]} is newer than its trace" if unknown else None


def lock_touches(reads, delta, shape, new=None):
    """The reason a change of flake.lock (the nodes in `delta`, the structure `shape` of the new lock) touches these reads, or None.
    Every doubt answers with a reason: a check is left out only when its trace says it touched no changed input."""
    lock = reads.get("lock")
    if not lock:
        return "its trace has no lock section (traced before the per-input selection)"
    if lock.get("opens") != 1:
        return f"a Nix expression reads flake.lock itself ({lock.get('opens')} opens)"
    if lock.get("sensitive") is not False:
        return "its derivation moves with the metadata of the inputs (or that was not measured)"
    if not lock.get("inputs"):
        return "no input it touched could be identified"
    if lock.get("shape") != shape:
        return lock_moved(lock, delta, new)
    hit = sorted(set(lock["inputs"]) & delta)
    return f"touches the changed input {hit[0]}" if hit else None


EMPTY_FRACTION = 0.1  # more than this share of empty traces makes the map degenerate


def degenerate_map(reads_dir, names):
    """Why the traces cannot be trusted (a description), or None. A trace of a real evaluation names at least flake.nix; one with no file, no directory and no
    probed path is an evaluation the tracer did not see. More than EMPTY_FRACTION of the traced checks empty means the producer is broken."""
    traced = empty = 0
    for name in names:
        f = os.path.join(reads_dir, f"{name}.json")
        try:
            with open(f) as fh:
                reads = json.load(fh)
        except (OSError, ValueError):
            continue
        traced += 1
        if not (reads.get("files") or reads.get("dirs") or reads.get("absent")):
            empty += 1
    if traced and empty > traced * EMPTY_FRACTION:
        return f"{empty} of {traced} traces read nothing"
    return None


def select(reads_dir, names, changed, lock_old=None, lock_new=None):
    # The per-input rule for flake.lock needs both versions of it; with either one missing or unreadable, or when the structure
    # differs, flake.lock is a read of every check (touches), as it was.
    delta = shape = new_lock = None
    if "flake.lock" in changed and lock_old and lock_new:
        old, new = read_lock(lock_old), read_lock(lock_new)
        if old is not None and new is not None:
            delta = lock_delta(old, new)
            shape = lock_shape(new)
            new_lock = new
    degenerate = degenerate_map(reads_dir, names)
    if degenerate:
        # A map whose traces are empty selects nothing for a path change, which would silently skip checks
        # if the tracer could not observe evaluations. Select them all, loudly.
        print(f"check-reads: DEGENERATE MAP: {degenerate}; selecting EVERY check ({len(names)}) instead of trusting it", file=sys.stderr)
        for name in names:
            print(name)
        return
    for name in names:
        f = os.path.join(reads_dir, f"{name}.json")
        if not os.path.exists(f):
            print(f"{name}: not traced yet", file=sys.stderr)
            print(name)
            continue
        with open(f) as fh:
            reads = json.load(fh)
        for p in changed:
            if p == "flake.lock" and delta is not None:
                # opening the file is judged per input; listing the directory that holds it (a check over the whole repository) still counts
                why = touches(reads, p, files=False) or lock_touches(reads, delta, shape, new_lock)
            else:
                why = touches(reads, p)
            if why:
                print(f"{name}: {why}", file=sys.stderr)
                print(name)
                break


def flag(argv, name):
    """Remove `name VALUE` from argv and return the value (None when absent)."""
    if name not in argv:
        return None
    i = argv.index(name)
    if i + 1 >= len(argv):
        raise SystemExit(f"check-reads: {name} needs a value")
    value = argv[i + 1]
    del argv[i:i + 2]
    return value


def main(argv):
    if argv and argv[0] == "parse":
        argv = list(argv)
        lock_file = flag(argv, "--lock")
        drv, drv_perturbed = flag(argv, "--drv"), flag(argv, "--drv-perturbed")
        lock = read_lock(lock_file) if lock_file else None  # an unreadable lock leaves the section out: every check is then touched by it
        if len(argv) != 3:
            print(__doc__, file=sys.stderr)
            return 2
        json.dump(parse(argv[1], argv[2], lock, drv, drv_perturbed), sys.stdout)
        print()
        return 0
    if len(argv) >= 2 and argv[0] == "select":
        argv = list(argv)
        lock_old, lock_new = flag(argv, "--lock-old"), flag(argv, "--lock-new")
        changed = [l.strip() for l in sys.stdin if l.strip()]
        select(argv[1], argv[2:], changed, lock_old, lock_new)
        return 0
    if len(argv) == 2 and argv[0] == "perturb-lock":
        lock = read_lock(argv[1])
        if lock is None:
            print("check-reads: the lock file could not be read", file=sys.stderr)
            return 2
        json.dump(perturb_lock(lock), sys.stdout, indent=2)
        print()
        return 0
    if len(argv) == 3 and argv[0] == "lock-delta":
        old, new = read_lock(argv[1]), read_lock(argv[2])
        if old is None or new is None:
            print("check-reads: a lock file could not be read", file=sys.stderr)
            return 2
        delta = lock_delta(old, new)
        json.dump(None if delta is None else sorted(delta), sys.stdout)
        print()
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
