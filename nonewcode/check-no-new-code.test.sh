#!/usr/bin/env bash
# Self-test of check-no-new-code.sh on a throwaway repository.
# Run: bash check-no-new-code.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
t=$(mktemp -d); trap 'chmod -R u+w -- "$t" 2>/dev/null || true; rm -r -- "$t"' EXIT
mkdir -p "$t/r/scripts" "$t/r/tools" "$t/r/gitops/rendered" "$t/r/pkgs/x/tests"
cp "$here/check-no-new-code.sh" "$t/r/scripts/"
cd "$t/r"; git init -q .
fail() { echo "check-no-new-code.test: FAIL: $1" >&2; exit 1; }
run() { local rc=0; bash scripts/check-no-new-code.sh > "$t/out" 2>&1 || rc=$?; echo "$rc"; }
runargs() { local rc=0; bash "$here/check-no-new-code.sh" "$@" > "$t/out" 2>&1 || rc=$?; echo "$rc"; }
tab=$'\t'
echo 'echo a' > tools/a.sh
printf '#\n%s\n%s\n' "scripts/check-no-new-code.sh${tab}the check" "tools/a.sh${tab}there before" > scripts/code-files-allowed.txt
git add -A

# 1: every code file listed with a reason: ok
[ "$(run)" = 0 ] || fail "a listed tree was refused: $(cat "$t/out")"
# 2: what is not counted is not looked at: the rendered tree, tests, Nix and text
echo x > gitops/rendered/r.py; echo x > pkgs/x/tests/t.rs; echo x > tools/b.test.sh; echo x > tools/c.nix; echo x > tools/d.md; git add -A
[ "$(run)" = 0 ] || fail "an uncounted file was refused: $(cat "$t/out")"
# 3: a new code file is refused, by name
echo 'print(1)' > tools/new.py; git add tools/new.py
[ "$(run)" = 1 ] || fail "a new code file passed"
grep -q 'tools/new.py: new program code (' "$t/out" || fail "the refusal does not name the file: $(cat "$t/out")"
# 4: listed with a reason it passes; listed without one it is refused
printf '%s\n' "tools/new.py${tab}a stated exception" >> scripts/code-files-allowed.txt
[ "$(run)" = 0 ] || fail "a listed exception was refused: $(cat "$t/out")"
sed -i 's|^tools/new.py\t.*|tools/new.py|' scripts/code-files-allowed.txt
[ "$(run)" = 1 ] || fail "a line without a reason passed"
grep -q "'tools/new.py' has no reason" "$t/out" || fail "no-reason message: $(cat "$t/out")"
sed -i "s|^tools/new.py\$|tools/new.py${tab}a stated exception|" scripts/code-files-allowed.txt
# 5: a removed file whose line stays is refused (the list only shrinks with the code)
rm tools/a.sh; git add -A
[ "$(run)" = 1 ] || fail "a stale line passed"
grep -q 'tools/a.sh is in scripts/code-files-allowed.txt but is no longer a code file here' "$t/out" || fail "stale-line message: $(cat "$t/out")"
# 6: a program without a code extension counts: mode 100755 in the index, or a #! first line
sed -i '/^tools\/a.sh\t/d' scripts/code-files-allowed.txt
git add -A
[ "$(run)" = 0 ] || fail "the tree before the extensionless cases was refused: $(cat "$t/out")"
printf 'echo x\n' > tools/exe; chmod +x tools/exe; git add tools/exe
[ "$(run)" = 1 ] || fail "a new extensionless executable passed"
grep -q 'tools/exe: new program code (' "$t/out" || fail "the refusal does not name the executable: $(cat "$t/out")"
printf '%s\n' "tools/exe${tab}a stated exception" >> scripts/code-files-allowed.txt
[ "$(run)" = 0 ] || fail "a listed extensionless executable was refused: $(cat "$t/out")"
sed -i '/^tools\/exe\t/d' scripts/code-files-allowed.txt; git rm -q -f tools/exe
printf '#!/bin/sh\necho x\n' > tools/shebang; git add tools/shebang
[ "$(run)" = 1 ] || fail "a new #! file without the executable bit passed"
grep -q 'tools/shebang: new program code (' "$t/out" || fail "the refusal does not name the #! file: $(cat "$t/out")"
printf '%s\n' "tools/shebang${tab}a stated exception" >> scripts/code-files-allowed.txt
[ "$(run)" = 0 ] || fail "a listed #! file was refused: $(cat "$t/out")"
sed -i '/^tools\/shebang\t/d' scripts/code-files-allowed.txt; git rm -q -f tools/shebang
# 7: a code file renamed to drop its extension is refused (the executable under its new name is unlisted); losing the program marks too leaves a stale line, also refused
printf '#!/bin/sh\necho a\n' > tools/a.sh; chmod +x tools/a.sh; printf '%s\n' "tools/a.sh${tab}there before" >> scripts/code-files-allowed.txt; git add -A
[ "$(run)" = 0 ] || fail "the tree before the rename was refused: $(cat "$t/out")"
git mv tools/a.sh tools/a
[ "$(run)" = 1 ] || fail "a code file with its extension dropped passed"
grep -q 'tools/a: new program code (' "$t/out" || fail "the renamed program is not named: $(cat "$t/out")"
printf 'echo a\n' > tools/a; git update-index --chmod=-x tools/a; git add tools/a; chmod -x tools/a
[ "$(run)" = 1 ] || fail "a stale line of a file that stopped being a program passed"
grep -q 'tools/a.sh is in scripts/code-files-allowed.txt but is no longer a code file here' "$t/out" || fail "the stale line of the renamed file is not named: $(cat "$t/out")"
git rm -q -f tools/a; sed -i '/^tools\/a.sh\t/d' scripts/code-files-allowed.txt
# 8: what is not a program is not looked at: text that starts with #, a binary, a symlink, an empty file, a one-byte file, and the excluded paths
printf '# a note\n' > tools/note; head -c 4096 /dev/urandom > tools/blob; : > tools/empty; printf '#' > tools/one
ln -s note tools/link; ln -s /nonexistent tools/dangling
mkdir -p gitops/rendered/x pkgs/x/tests; printf '#!/bin/sh\n' > gitops/rendered/x/run; chmod +x gitops/rendered/x/run; printf '#!/bin/sh\n' > pkgs/x/tests/prog; chmod +x pkgs/x/tests/prog
git add -A
[ "$(run)" = 0 ] || fail "a non-program, a symlink or an excluded path was refused or crashed the check: $(cat "$t/out")"
# 9: a #! file in a subdirectory is found by its content; a tracked file missing from the work tree does not crash the check
mkdir -p tools/sub; printf '#!/usr/bin/env python3\n' > tools/sub/tool; git add tools/sub/tool
[ "$(run)" = 1 ] || fail "a #! file in a subdirectory passed"
git rm -q -f tools/sub/tool
rm tools/note
[ "$(run)" = 0 ] || fail "a tracked file missing from the work tree broke the check: $(cat "$t/out")"
# 10: only files NAMED as tests are not counted; a path that merely contains "test" is a program like any other
mkdir -p tools/contest tools/sub2 tools/tests
for f in tools/real.test.sh tools/real.test.py tools/fetch-guard-test tools/sync-test.sh tools/test-real.sh tools/sub2/test_real.py tools/sub2/test.py tools/tests/helper; do
  printf '#!/bin/sh\n' > "$f"; chmod +x "$f"
done
git add -A
[ "$(run)" = 0 ] || fail "a file named as a test was counted: $(cat "$t/out")"
printf '#!/bin/sh\n' > tools/latest-prog; chmod +x tools/latest-prog; git add tools/latest-prog
[ "$(run)" = 1 ] || fail "tools/latest-prog passed as a test"
grep -q 'tools/latest-prog: new program code (' "$t/out" || fail "latest-prog not named: $(cat "$t/out")"
git rm -q -f tools/latest-prog
printf 'print(1)\n' > tools/attestation.py; git add tools/attestation.py
[ "$(run)" = 1 ] || fail "tools/attestation.py passed as a test"
grep -q 'tools/attestation.py: new program code (' "$t/out" || fail "attestation.py not named: $(cat "$t/out")"
git rm -q -f tools/attestation.py
printf '#!/bin/sh\n' > tools/contest/run; chmod +x tools/contest/run; git add tools/contest/run
[ "$(run)" = 1 ] || fail "tools/contest/run passed as a test"
grep -q 'tools/contest/run: new program code (' "$t/out" || fail "contest/run not named: $(cat "$t/out")"
git rm -q -f tools/contest/run
# 11: --list names a non-default allow-list; a missing list fails closed with exit 2
cp scripts/code-files-allowed.txt custom-allow.txt; git add custom-allow.txt
[ "$(runargs --list custom-allow.txt "$t/r")" = 0 ] || fail "a custom --list was refused: $(cat "$t/out")"
[ "$(runargs --list=custom-allow.txt "$t/r")" = 0 ] || fail "a custom --list= was refused: $(cat "$t/out")"
[ "$(runargs --list no-such-list.txt "$t/r")" = 2 ] || fail "a missing --list did not exit 2: $(cat "$t/out")"
grep -q 'check-no-new-code: the list no-such-list.txt is missing' "$t/out" || fail "missing-list message: $(cat "$t/out")"
# 11b: the list may come from CHECK_NO_NEW_CODE_LIST
[ "$(CHECK_NO_NEW_CODE_LIST=custom-allow.txt runargs "$t/r")" = 0 ] || fail "CHECK_NO_NEW_CODE_LIST env fallback was refused: $(cat "$t/out")"
# 12: --exclude drops a pathspec; by default gitops/ is excluded, with --no-default-excludes it is not
mkdir -p generated; printf 'print(1)\n' > generated/gen.py; git add generated/gen.py
[ "$(run)" = 1 ] || fail "a generated code file passed without --exclude"
[ "$(runargs --exclude generated/ --exclude gitops/ "$t/r")" = 0 ] || fail "--exclude generated/ was refused: $(cat "$t/out")"
[ "$(runargs --exclude=generated/ --exclude=gitops/ "$t/r")" = 0 ] || fail "--exclude=generated/ was refused: $(cat "$t/out")"
[ "$(runargs --exclude :!generated/ --exclude gitops/ "$t/r")" = 0 ] || fail "--exclude with a leading :! was refused: $(cat "$t/out")"
[ "$(runargs --exclude=:!generated/ --exclude=gitops/ "$t/r")" = 0 ] || fail "--exclude=:! was refused: $(cat "$t/out")"
git rm -q -f generated/gen.py; git add -A
[ "$(runargs --no-default-excludes "$t/r")" = 1 ] || fail "gitops/rendered/r.py passed with --no-default-excludes"
grep -q 'gitops/rendered/r.py: new program code (' "$t/out" || fail "gitops file not named with --no-default-excludes: $(cat "$t/out")"
[ "$(runargs "$t/r")" = 0 ] || fail "gitops/rendered/r.py was refused by default: $(cat "$t/out")"
# 13: an explicit REPO_ROOT works from outside the repo
[ "$(cd "$t" && runargs "$t/r")" = 0 ] || fail "an explicit REPO_ROOT from outside the repo was refused: $(cat "$t/out")"
# 14: --help exits 0 and an unknown flag exits 2
[ "$(runargs --help)" = 0 ] || fail "--help did not exit 0"
grep -q 'Usage: check-no-new-code.sh' "$t/out" || fail "--help printed no usage: $(cat "$t/out")"
[ "$(runargs -h)" = 0 ] || fail "-h did not exit 0"
[ "$(runargs --bogus)" = 2 ] || fail "an unknown flag did not exit 2"
# 15: the refusal wording stays neutral (no repository-specific wording)
printf 'print(1)\n' > tools/neutral.py; git add tools/neutral.py
[ "$(run)" = 1 ] || fail "a neutral-wording probe file passed"
grep -q ': new program code (' "$t/out" || fail "neutral refusal message absent: $(cat "$t/out")"
_nw_a=inf
_nw_b=ra
if grep -qi "${_nw_a}${_nw_b}" "$t/out"; then fail "refusal names a specific repository: $(cat "$t/out")"; fi
git rm -q -f tools/neutral.py
# 16: a listing git cannot give is not an empty one
mkdir "$t/bin"
printf '#!/bin/sh\nif [ "$1 $2" = "ls-files -s" ]; then exit 128; fi\nexec "%s" "$@"\n' "$(command -v git)" > "$t/bin/git"; chmod 755 "$t/bin/git"
rc=0; PATH="$t/bin:$PATH" bash scripts/check-no-new-code.sh > "$t/out" 2>&1 || rc=$?
[ "$rc" != 0 ] || fail "passed although git could not list the files: $(cat "$t/out")"
echo "check-no-new-code.test: ok"
