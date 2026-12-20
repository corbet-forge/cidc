"""What a script test read of the repository, from an `strace -f -y` log.

    reads.py trace LOG REPO OUT.json      every repository path the test touched (opened, stat'ed, executed,
                                          probed: with its outcome), every directory it listed, and whether it
                                          probed .git (no flake source has one: the trace tool reports it for a
                                          look at what git did); the input of script-tests-trace.sh
    reads.py guard LOG REPO DECLARED.json exit 1 when the test probed a repository path that is not among its
                                          declared inputs ({"files": [...], "dirs": [...]}) or listed a directory
                                          that is not declared whole: in the reduced source such a path is missing
                                          although the full repository may have it, so the test would pass or fail
                                          for the wrong reason

The strace options this expects: -f -qq -y -o LOG -e trace=%file,%process,getdents64,fchdir. Relative paths of the
non-*at system calls are resolved against the working directory of their process, followed through chdir/fchdir and
inherited at clone/fork.
"""
import json
import os
import re
import sys

LINE = re.compile(r"^(\d+)\s+(.*)$")
RESUMED = re.compile(r"^<\.\.\. (\w+) resumed>(.*)$")
STRING = re.compile(r'"((?:[^"\\]|\\.)*)"')
FD = re.compile(r"^\s*(AT_FDCWD|-?\d+)<((?:[^>\\]|\\.)*)>")

# system calls whose first argument is a directory descriptor and second a path; for the rest the first string is
# the path (execve: the program; the argv strings after it are no paths)
AT_CALLS = {
    "openat", "openat2", "newfstatat", "fstatat64", "faccessat", "faccessat2", "statx", "readlinkat",
    "mkdirat", "mknodat", "unlinkat", "fchmodat", "fchmodat2", "fchownat", "utimensat", "futimesat",
    "execveat", "name_to_handle_at", "renameat", "renameat2", "linkat",
}
PLAIN_CALLS = {
    "open", "creat", "stat", "lstat", "stat64", "lstat64", "access", "execve", "chdir", "readlink", "mkdir",
    "rmdir", "unlink", "rename", "link", "symlink", "truncate", "chmod", "chown", "lchown", "statfs",
    "getxattr", "lgetxattr", "listxattr", "llistxattr", "utime", "utimes", "mknod",
}
FORKS = {"clone", "clone3", "fork", "vfork"}


def unescape(s):
    return s.encode("latin-1", "backslashreplace").decode("unicode_escape").encode("latin-1").decode("utf-8", "replace")


def events(path):
    """(pid, syscall, args, result) for every completed system call of the log, unfinished/resumed halves joined."""
    pending = {}
    with open(path, encoding="utf-8", errors="replace") as fh:
        for raw in fh:
            m = LINE.match(raw.rstrip("\n"))
            if not m:
                continue
            pid, rest = m.groups()
            if rest.endswith("<unfinished ...>"):
                pending[pid] = rest[: -len("<unfinished ...>")]
                continue
            r = RESUMED.match(rest)
            if r:
                rest = pending.pop(pid, r.group(1) + "(") + r.group(2)
            if rest.startswith("+++") or rest.startswith("---"):
                continue
            call = re.match(r"^(\w+)\((.*)$", rest)
            if not call or " = " not in call.group(2):
                continue
            name, tail = call.groups()
            args, result = tail.rsplit(" = ", 1)
            args = args[:-1] if args.endswith(")") else args
            yield pid, name, args, result.strip()


def analyse(log, repo):
    repo = os.path.normpath(repo)
    cwd = {}
    parent = {}
    root_cwd = repo
    touched = {}  # rel -> "ok" | "missing" (missing wins over nothing, ok wins over missing)
    listed = set()
    created = set()  # directories the test made itself (mkdtemp, mkdir): what is below them is no input
    git = False

    def under(p):
        return p == repo or p.startswith(repo + "/")

    def note(abs_path, ok):
        nonlocal git
        p = os.path.normpath(abs_path)
        if not under(p):
            return
        rel = os.path.relpath(p, repo)
        if rel == "." :
            return
        if any(re.fullmatch(r"[A-Za-z][A-Za-z0-9+.-]*:", part) for part in rel.split("/")):
            return  # a URL taken for a relative path (git probes "file:/..." before it parses it): a component "<scheme>:"
        if rel == ".git" or rel.startswith(".git/"):
            git = True
            return
        if ok:
            touched[rel] = "ok"
        else:
            touched.setdefault(rel, "missing")

    def current(pid):
        if pid not in cwd:
            cwd[pid] = cwd.get(parent.get(pid), root_cwd)
        return cwd[pid]

    # Who forked whom, first: a child's first system call can be logged before its parent's clone returns.
    for pid, name, args, result in events(log):
        if name in FORKS and re.match(r"^\d+", result):
            parent[re.match(r"^(\d+)", result).group(1)] = pid

    for pid, name, args, result in events(log):
        ok = not result.startswith("-1")
        missing = re.match(r"^-1 (ENOENT|ENOTDIR)\b", result) is not None
        if name in FORKS:
            if ok and re.match(r"^\d+", result):
                cwd.setdefault(re.match(r"^(\d+)", result).group(1), current(pid))
            continue
        if name == "getdents64" or name == "getdents":
            fd = FD.match(args)
            if fd and ok:
                p = os.path.normpath(unescape(fd.group(2)))
                if under(p):
                    rel = os.path.relpath(p, repo)
                    listed.add("." if rel == "." else rel)
            continue
        if name == "fchdir":
            fd = FD.match(args)
            if fd and ok:
                cwd[pid] = os.path.normpath(unescape(fd.group(2)))
            continue
        strings = STRING.findall(args)
        if not strings:
            continue
        if name in AT_CALLS:
            fd = FD.match(args)
            base = unescape(fd.group(2)) if fd else current(pid)
            if fd and fd.group(1) == "AT_FDCWD":
                cwd[pid] = os.path.normpath(base)
            target = unescape(strings[0])
            full = target if target.startswith("/") else os.path.join(base, target)
            if name in ("renameat", "renameat2", "linkat", "unlinkat"):
                full = None  # writes of the test's own files; no input
        elif name in PLAIN_CALLS:
            base = None
            target = unescape(strings[0])
            full = target if target.startswith("/") else os.path.join(current(pid), target)
            if name in ("rename", "link", "symlink", "rmdir", "unlink", "creat"):
                full = None
        else:
            continue
        if name == "chdir" and ok and full:
            cwd[pid] = os.path.normpath(full)
        if name in ("mkdir", "mkdirat") and ok:
            created.add(os.path.normpath(full))
            continue
        if full is None:
            continue
        if ok or missing:
            note(full, ok)
    made = {os.path.relpath(c, repo) for c in created if under(c) and c != repo}

    def own(rel):
        return any(rel == m or rel.startswith(m + "/") for m in made)

    touched = {rel: state for rel, state in touched.items() if not own(rel)}
    listed = {rel for rel in listed if not own(rel)}
    return touched, listed, git


def main():
    mode, log, repo, path = sys.argv[1:5]
    touched, listed, git = analyse(log, repo)
    if mode == "trace":
        with open(path, "w") as fh:
            json.dump({"touched": dict(sorted(touched.items())), "listed": sorted(listed), "git": git}, fh, indent=1)
        return 0
    if mode != "guard":
        print(f"reads.py: unknown mode {mode}", file=sys.stderr)
        return 2
    with open(path) as fh:
        declared = json.load(fh)
    files = set(declared.get("files", []))
    dirs = set(declared.get("dirs", []))

    def covered(rel):
        return rel in files or any(rel == d or rel.startswith(d + "/") for d in dirs)

    problems = []
    for rel, state in sorted(touched.items()):
        if state == "missing" and not covered(rel):
            problems.append(f"probed {rel}, which is not among its inputs")
    for rel in sorted(listed):
        if rel not in dirs and not any(rel.startswith(d + "/") for d in dirs):
            problems.append(f"listed the directory {rel}, which is not among its inputs as a whole")
    for p in problems:
        print(f"script test guard: the test {p}", file=sys.stderr)
    if problems:
        print("script test guard: refresh its inputs with tools/script-tests-trace.sh <name> (checks/script-tests.json)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
