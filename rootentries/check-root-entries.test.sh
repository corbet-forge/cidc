#!/usr/bin/env bash
# Self-test of check-root-entries.sh in a throwaway repository: a new root entry fails, a grandfathered one passes, a stale grandfather line fails.
# Run: bash check-root-entries.test.sh
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
t=$(mktemp -d); trap 'chmod -R u+w -- "$t" 2>/dev/null || true; rm -r -- "$t"' EXIT
mkdir -p "$t/r/scripts" "$t/r/hosts"
cp "$here/check-root-entries.sh" "$t/r/scripts/"
cd "$t/r"; git init -q .
printf 'var\nhome\ndata\n' > scripts/root-entries.allowed
: > scripts/root-entries-grandfathered.txt
git add -A
tab=$'\t'
fail() { echo "check-root-entries.test: FAIL: $1" >&2; exit 1; }
run() { local rc=0; bash scripts/check-root-entries.sh > "$t/out" 2>&1 || rc=$?; echo "$rc"; }
runargs() { local rc=0; bash "$here/check-root-entries.sh" "$@" > "$t/out" 2>&1 || rc=$?; echo "$rc"; }

# 1: allowed system and synthetic volume entries pass
cat > hosts/a.nix <<'N'
{ systemd.tmpfiles.rules = [ "d /var/lib/x 0755 root root -" ]; fileSystems."/home" = { }; }
N
cat > hosts/a2.nix <<'N'
{ systemd.tmpfiles.rules = [ "d /data/apps 0755 root root -" ]; }
N
git add -A
[ "$(run)" = 0 ] || fail "allowed system and synthetic volume entries were refused: $(cat "$t/out")"
grep -q 'check-root-entries: ok' "$t/out" || fail "clean run did not print ok: $(cat "$t/out")"
# 2: a new unlisted tmpfiles rule fails
cat > hosts/b.nix <<'N'
{ systemd.tmpfiles.rules = [ "d /newthing 0755 root root -" ]; }
N
git add -A
[ "$(run)" = 1 ] || fail "a new root entry was accepted"
grep -q 'hosts/b.nix declares an entry in the root directory: /newthing' "$t/out" || fail "unlisted-entry message: $(cat "$t/out")"
grep -q 'list a stated exception in scripts/root-entries.allowed' "$t/out" || fail "unlisted-entry message lacks configured allowed path: $(cat "$t/out")"
# 3: a grandfathered entry passes
printf 'newthing%shosts/b.nix%stest\n' "$tab" "$tab" > scripts/root-entries-grandfathered.txt; git add -A
[ "$(run)" = 0 ] || fail "a grandfathered entry was refused: $(cat "$t/out")"
# 4: a BindPaths target fails (unlisted target AND stale grandfather line)
cat > hosts/b.nix <<'N'
{ serviceConfig.BindPaths = [ "/data/apps/cache/x:/workspaces" ]; }
N
git add -A
[ "$(run)" = 1 ] || fail "a BindPaths target and a stale grandfather line were accepted"
grep -q 'declares an entry in the root directory: /workspaces' "$t/out" || fail "BindPaths message: $(cat "$t/out")"
grep -q 'scripts/root-entries-grandfathered.txt lists /newthing but nothing declares it any more' "$t/out" || fail "stale-grandfather message: $(cat "$t/out")"
# 5: a grandfathered bind target passes
printf 'workspaces%shosts/b.nix%stest\n' "$tab" "$tab" > scripts/root-entries-grandfathered.txt; git add -A
[ "$(run)" = 0 ] || fail "a grandfathered bind target was refused: $(cat "$t/out")"
# 6: a commented tmpfiles line is ignored
printf '# "d /commented 0755 root root -"\n' > hosts/c.nix; git add -A
[ "$(run)" = 0 ] || fail "a comment counted: $(cat "$t/out")"
# 7: lxc.mount.entry target detection: allowed target passes, unlisted target fails
cat > hosts/d.nix <<'N'
{ lxc.mount.entry = "/srv/def var/lib/x"; }
N
git add -A
[ "$(run)" = 0 ] || fail "an lxc.mount.entry under an allowed folder was refused: $(cat "$t/out")"
cat > hosts/d.nix <<'N'
{ lxc.mount.entry = "/srv/def stray/dir"; }
N
git add -A
[ "$(run)" = 1 ] || fail "an unlisted lxc.mount.entry target was accepted"
grep -q 'declares an entry in the root directory: /stray' "$t/out" || fail "lxc.mount.entry message: $(cat "$t/out")"
# 8: --list prints sorted <name><TAB><file> entries and exits 0
printf 'workspaces%shosts/b.nix%stest\nstray%shosts/d.nix%stest\n' "$tab" "$tab" "$tab" "$tab" > scripts/root-entries-grandfathered.txt
printf 'stray%shosts/d.nix%stest\n' "$tab" "$tab" >> scripts/root-entries-grandfathered.txt
git add -A
# fix grandfathered list to exactly the declared unlisted entries
printf 'workspaces%shosts/b.nix%stest\nstray%shosts/d.nix%stest\n' "$tab" "$tab" "$tab" "$tab" > scripts/root-entries-grandfathered.txt
git add -A
[ "$(run)" = 0 ] || fail "tree before --list was refused: $(cat "$t/out")"
[ "$(runargs --list "$t/r")" = 0 ] || fail "--list did not exit 0: $(cat "$t/out")"
grep -q "^data${tab}hosts/a2.nix$" "$t/out" || fail "--list missing data entry: $(cat "$t/out")"
grep -q "^workspaces${tab}hosts/b.nix$" "$t/out" || fail "--list missing workspaces entry: $(cat "$t/out")"
grep -q "^stray${tab}hosts/d.nix$" "$t/out" || fail "--list missing stray entry: $(cat "$t/out")"
# --list does not require the allowed/grandfathered files to exist
mkdir -p "$t/empty"; git init -q "$t/empty"; mkdir -p "$t/empty/hosts"
printf '{ systemd.tmpfiles.rules = [ "d /var/lib/x 0755 root root -" ]; }\n' > "$t/empty/hosts/e.nix"; git -C "$t/empty" add -A
[ "$(runargs --list "$t/empty")" = 0 ] || fail "--list without lists did not exit 0: $(cat "$t/out")"
grep -q "^var${tab}hosts/e.nix$" "$t/out" || fail "--list without lists output: $(cat "$t/out")"
# 9: custom --allowed/--grandfathered, env fallback, and missing files exit 2
cp scripts/root-entries.allowed custom.allowed; cp scripts/root-entries-grandfathered.txt custom.grand; git add custom.allowed custom.grand
[ "$(runargs --allowed custom.allowed --grandfathered custom.grand "$t/r")" = 0 ] || fail "custom --allowed/--grandfathered were refused: $(cat "$t/out")"
[ "$(runargs --allowed=custom.allowed --grandfathered=custom.grand "$t/r")" = 0 ] || fail "custom --allowed=/--grandfathered= were refused: $(cat "$t/out")"
[ "$(CHECK_ROOT_ENTRIES_ALLOWED=custom.allowed CHECK_ROOT_ENTRIES_GRANDFATHERED=custom.grand runargs "$t/r")" = 0 ] || fail "env fallback was refused: $(cat "$t/out")"
[ "$(runargs --allowed no-such-allowed.txt "$t/r")" = 2 ] || fail "a missing --allowed did not exit 2"
[ "$(runargs --grandfathered no-such-grand.txt "$t/r")" = 2 ] || fail "a missing --grandfathered did not exit 2"
# 10: --help exits 0; an unknown flag exits 2
[ "$(runargs --help)" = 0 ] || fail "--help did not exit 0"
grep -q 'Usage: check-root-entries.sh' "$t/out" || fail "--help printed no usage: $(cat "$t/out")"
[ "$(runargs -h)" = 0 ] || fail "-h did not exit 0"
[ "$(runargs --bogus)" = 2 ] || fail "an unknown flag did not exit 2"
echo "check-root-entries.test: ok"
