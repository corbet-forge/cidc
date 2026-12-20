"""Unit test of reads.py on hand-written strace logs: *at calls against their directory descriptor,
relative paths of plain calls against the working directory followed through chdir and inherited at clone, joined
unfinished/resumed halves, directories the test made itself, URL probes, .git, and the guard's two refusals."""
import json
import os
import subprocess
import sys
import tempfile
import unittest

READS = os.environ.get("READS_PY") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "reads.py")
R = "/build/repo"
LOG = f"""\
10 openat(AT_FDCWD<{R}>, "a/one.sh", O_RDONLY) = 3<{R}/a/one.sh>
10 newfstatat(AT_FDCWD<{R}>, "a/missing", 0x7ffc, 0) = -1 ENOENT (No such file or directory)
10 openat(AT_FDCWD<{R}>, "/nix/store/x-glibc/lib/libc.so.6", O_RDONLY) = 3</nix/store/x-glibc/lib/libc.so.6>
10 chdir("b") = 0
10 access("rel-in-b", R_OK) = -1 ENOENT (No such file or directory)
10 clone(child_stack=NULL, flags=CLONE_CHILD_SETTID|SIGCHLD <unfinished ...>
11 stat("child-sees-b", 0x7ffc) = -1 ENOENT (No such file or directory)
10 <... clone resumed>) = 11
11 openat(5<{R}/c>, "via-dirfd", O_RDONLY) = 4<{R}/c/via-dirfd>
11 getdents64(4<{R}/d>, 0x5f9d /* 3 entries */, 32768) = 72
10 mkdir("{R}/.tmp-own", 0700) = 0
10 openat(AT_FDCWD<{R}/b>, "{R}/.tmp-own/x", O_RDONLY) = -1 ENOENT (No such file or directory)
10 getdents64(6<{R}/.tmp-own>, 0x5f9d /* 2 entries */, 32768) = 48
10 newfstatat(AT_FDCWD<{R}/b>, "file:/build/tmp.abc/upstream", 0x7ffc, 0) = -1 ENOENT (No such file or directory)
10 newfstatat(AT_FDCWD<{R}>, ".git", 0x7ffc, 0) = -1 ENOENT (No such file or directory)
10 openat(AT_FDCWD<{R}/b>, "{R}/r/Role-x:leaderelection.yaml", O_RDONLY) = 3<{R}/r/Role-x:leaderelection.yaml>
10 execve("{R}/a/two.sh", ["{R}/a/two.sh", "not/a/path"], 0x7ffc /* 3 vars */) = 0
10 +++ exited with 0 +++
"""


def run(*args):
    return subprocess.run([sys.executable, "-I", READS, *args], capture_output=True, text=True)


class Reads(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.log = os.path.join(self.dir, "strace.log")
        with open(self.log, "w") as fh:
            fh.write(LOG)

    def trace(self):
        out = os.path.join(self.dir, "reads.json")
        r = run("trace", self.log, R, out)
        self.assertEqual(r.returncode, 0, r.stderr)
        return json.load(open(out))

    def guard(self, declared):
        path = os.path.join(self.dir, "declared.json")
        json.dump(declared, open(path, "w"))
        return run("guard", self.log, R, path)

    def test_trace(self):
        t = self.trace()
        self.assertEqual(t["touched"], {
            "a/missing": "missing",
            "a/one.sh": "ok",
            "a/two.sh": "ok",
            "b": "ok",
            "b/child-sees-b": "missing",
            "b/rel-in-b": "missing",
            "c/via-dirfd": "ok",
            "r/Role-x:leaderelection.yaml": "ok",
        })
        self.assertEqual(t["listed"], ["d"])
        self.assertTrue(t["git"])

    def test_guard_accepts_the_declared_set(self):
        r = self.guard({"files": ["a/missing", "b/child-sees-b", "b/rel-in-b"], "dirs": ["d"]})
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_guard_refuses_an_undeclared_probe(self):
        r = self.guard({"files": ["a/missing", "b/child-sees-b"], "dirs": ["d"]})
        self.assertEqual(r.returncode, 1)
        self.assertIn("probed b/rel-in-b", r.stderr)

    def test_guard_refuses_an_undeclared_listing(self):
        r = self.guard({"files": ["a/missing", "b/child-sees-b", "b/rel-in-b", "d/x"], "dirs": []})
        self.assertEqual(r.returncode, 1)
        self.assertIn("listed the directory d", r.stderr)

    def test_a_declared_parent_directory_covers(self):
        r = self.guard({"files": [], "dirs": ["a", "b", "d"]})
        self.assertEqual(r.returncode, 0, r.stderr)


if __name__ == "__main__":
    unittest.main()
