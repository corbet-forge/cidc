#!/usr/bin/env bash
# check-changed.test.sh: the selection of checks from a diff (--plan prints it, nothing runs). Every case builds a
# throw-away repository with a base commit, changes ONE path, and asserts what the plan (with
# plan-schema.example.json next to this script, or a small custom plan config) selects.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
tool=$here/check-changed
example=$here/plan-schema.example.json
tmp=$(mktemp -d)
trap 'chmod -R u+w -- "$tmp" 2>/dev/null || true; rm -r -- "$tmp"' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@invalid
fail=0

plan() { # plan PATH [CONFIG] -> the plan text for a change of that one path (CONFIG defaults to the example)
  local repo=$tmp/repo cfg=${2:-$example}
  rm -r -- "$repo" 2>/dev/null || :
  mkdir -p "$repo"
  git init -q "$repo"
  mkdir -p "$repo/$(dirname "$1")"
  echo base > "$repo/$1"
  git -C "$repo" add -A; git -C "$repo" commit -q -m base
  echo changed >> "$repo/$1"
  bash "$tool" --repo "$repo" --plan-config "$cfg" --plan --map none --base HEAD 2>/dev/null
}
expect() { # expect PATH WORD...: the plan for PATH contains each WORD (a leading ! means: must not)
  local path=$1; shift
  local out; out=$(plan "$path")
  local w
  for w in "$@"; do
    case $w in
      !*) if grep -qw -- "${w#!}" <<< "$out"; then echo "FAIL: $path selects ${w#!}"; fail=1; fi ;;
      *) if ! grep -qw -- "$w" <<< "$out"; then echo "FAIL: $path does not select $w"; printf '%s\n' "$out" | sed 's/^/    /'; fail=1; fi ;;
    esac
  done
}

# a base whose tree cannot be read: no list of changes, so no "nothing to check"
repo=$tmp/broken; git init -q "$repo"; echo base > "$repo/a"; git -C "$repo" add -A; git -C "$repo" commit -q -m base; echo changed >> "$repo/a"
tree=$(git -C "$repo" rev-parse 'HEAD^{tree}'); rm -f -- "$repo/.git/objects/${tree:0:2}/${tree:2}"
rc=0; out=$(bash "$tool" --repo "$repo" --plan-config "$example" --plan --map none --base HEAD 2>&1) || rc=$?
if [ "$rc" != 2 ] || grep -q 'nothing to check' <<< "$out"; then echo "FAIL: an unreadable change list ended $rc: $out"; fail=1; fi

# --- the neutral example config: host-a / host-b / plane-a, one stop rule -------------------------------
expect hosts/host-a/disks.nix host-eval-host-a '!host-eval-host-b' 'render   : yes' system-plane-plane-a
expect hosts/plane-only/x.nix system-plane-plane-a '!host-eval-host-a' '!host-eval-host-b' 'render   : yes'
expect hosts/host-b/x.nix host-eval-host-a host-eval-host-b system-plane-plane-a
expect flake.nix host-eval-host-a host-eval-host-b 'render   : yes'
expect modules/system-manager/x.nix system-plane-plane-a 'render   : no'
expect docs/guide.md ci-scripts ci-nix 'render   : no' '!system-plane-plane-a'
expect tools/example/env.sh ci-scripts no-home-in-names
expect scripts/timing.test.sh timing.test.sh

# --plan --json: the same plan as one JSON object (the queue's staged ci reads it), nothing else on stdout
planjson() { # planjson PATH JQ-EXPRESSION [CONFIG...]: the expression must hold for the JSON plan of a change of that one path
  local path=$1 expr=$2; shift 2
  local repo=$tmp/repo out
  rm -r -- "$repo" 2>/dev/null || :
  mkdir -p "$repo"
  git init -q "$repo"
  mkdir -p "$repo/$(dirname "$path")"
  echo base > "$repo/$path"
  git -C "$repo" add -A; git -C "$repo" commit -q -m base
  echo changed >> "$repo/$path"
  out=$(bash "$tool" --repo "$repo" --plan-config "${1:-$example}" --plan --json --map none --base HEAD 2>/dev/null)
  if ! printf '%s' "$out" | jq -e "$expr" > /dev/null; then echo "FAIL: --json for $path does not satisfy $expr"; printf '%s\n' "$out" | sed 's/^/    /'; fail=1; fi
}
planjson hosts/host-a/disks.nix '.hosts == ["host-a"] and .render == true and (.checks | index("host-eval-host-a")) != null and .sets == ["ci-scripts", "ci-nix", "ci-workloads"] and .changed == ["hosts/host-a/disks.nix"]'
planjson hosts/plane-only/x.nix '.hosts == [] and .planes == ["plane-a"] and (.checks | index("system-plane-plane-a")) != null and (.checks | index("host-eval-host-a")) == null'
planjson flake.nix '.hosts == ["host-a", "host-b"] and .planes == ["plane-a"] and .render == true and .render_why == "flake.nix"'
planjson docs/guide.md '.docs_only == true and .render == false and .render_why == null and .hosts == [] and .planes == [] and .checks == ["no-home-in-names"]'
planjson scripts/timing.test.sh '.extra == ["scripts/timing.test.sh"]'
planjson hosts/host-a/disks.nix 'keys == ["base", "changed", "checks", "docs_only", "extra", "fleet", "fleet_map", "hosts", "planes", "render", "render_why", "sets"]'

# no change: an empty plan, exit 0
repo=$tmp/nochange; mkdir -p "$repo"; git init -q "$repo"
echo base > "$repo/README.md"; git -C "$repo" add -A; git -C "$repo" commit -q -m base
out=$(bash "$tool" --repo "$repo" --plan-config "$example" --plan --json --map none --base HEAD 2>/dev/null)
printf '%s' "$out" | jq -e '.changed == [] and .hosts == [] and .sets == [] and .fleet_map == null' > /dev/null || { echo "FAIL: a clean tree does not plan empty"; printf '%s\n' "$out"; fail=1; }

# --no-render and --quick shape the plan
repo=$tmp/repo; rm -r -- "$repo" 2>/dev/null || :; mkdir -p "$repo/hosts/host-a"; git init -q "$repo"
echo base > "$repo/hosts/host-a/x.nix"; git -C "$repo" add -A; git -C "$repo" commit -q -m base
echo changed >> "$repo/hosts/host-a/x.nix"
out=$(bash "$tool" --repo "$repo" --plan-config "$example" --plan --json --no-render --map none --base HEAD 2>/dev/null)
printf '%s' "$out" | jq -e '.render == false and .render_why == null and .hosts == ["host-a"]' > /dev/null || { echo "FAIL: --no-render keeps hosts but drops the render"; printf '%s\n' "$out"; fail=1; }
out=$(bash "$tool" --repo "$repo" --plan-config "$example" --plan --json --quick --map none --base HEAD 2>/dev/null)
printf '%s' "$out" | jq -e '.sets == ["ci-scripts"] and .checks == [] and .hosts == [] and .planes == [] and .render == false' > /dev/null || { echo "FAIL: --quick plans only the quick sets"; printf '%s\n' "$out"; fail=1; }

# no plan config at all fails closed (exit 2, nothing on stdout)
mkdir -p "$tmp/emptycfg"
rc=0; out=$(bash "$tool" --repo "$repo" --plan-config "$tmp/emptycfg/nope.json" --plan --json --map none --base HEAD 2>/dev/null) || rc=$?
{ [ "$rc" = 2 ] && [ -z "$out" ]; } || { echo "FAIL: a missing plan config must exit 2 with no stdout (rc=$rc)"; fail=1; }
rc=0; out=$(bash "$tool" --repo "$repo" --plan --json --map none --base HEAD 2>/dev/null) || rc=$?
{ [ "$rc" = 2 ] && [ -z "$out" ]; } || { echo "FAIL: no plan config anywhere must exit 2 (rc=$rc)"; fail=1; }
# the env var supplies the config when the flag does not
out=$(CHECK_CHANGED_PLAN_CONFIG=$example bash "$tool" --repo "$repo" --plan --json --map none --base HEAD 2>/dev/null)
printf '%s' "$out" | jq -e '.hosts == ["host-a"]' > /dev/null || { echo "FAIL: CHECK_CHANGED_PLAN_CONFIG is ignored"; fail=1; }
# configs/ci/check-plan.json under the repository root is found without any flag
mkdir -p "$repo/configs/ci"; cp "$example" "$repo/configs/ci/check-plan.json"
out=$(bash "$tool" --repo "$repo" --plan --json --map none --base HEAD 2>/dev/null)
printf '%s' "$out" | jq -e '.hosts == ["host-a"]' > /dev/null || { echo "FAIL: configs/ci/check-plan.json is not found by default"; fail=1; }
rm -r -- "$repo/configs" 2>/dev/null || :

# --- a custom config: "all" expansions, a stop rule before the catch-all, hosts_select_all_planes off ------------------
cat > "$tmp/custom.json" <<'EOF'
{"schema":1,"all_hosts":["h1","h2"],"all_planes":["p1","p2"],
 "always_sets":["s1"],"quick_sets":["s1"],"always_checks":["c1"],
 "docs_globs":["*.md"],
 "host_rules":[
   {"globs":["hosts/stop/*"],"hosts":[]},
   {"globs":["hosts/*"],"hosts":"all"}],
 "plane_rules":[
   {"globs":["hosts/p1*"],"planes":["p1"]},
   {"globs":["mods/*"],"planes":"all"},
   {"globs":["hosts/stop/*"],"planes":["p2"]}],
 "hosts_select_all_planes":false,
 "render_globs":["hosts/*"],
 "extra_always":[],"trailer_host":"h1","trailer_key":"Host-Allow-Units",
 "fleet_reads_ref":"refs/verdicts/fleet-reads","ccid_repository":"o/r","ccid_owner":"o"}
EOF
planjson hosts/stop/x.nix '.hosts == [] and .planes == ["p2"]' "$tmp/custom.json"
planjson hosts/any/x.nix '.hosts == ["h1", "h2"] and .planes == []' "$tmp/custom.json"
planjson hosts/p1x.nix '.hosts == ["h1", "h2"] and .planes == ["p1"]' "$tmp/custom.json"
planjson mods/x.nix '.planes == ["p1", "p2"] and .hosts == []' "$tmp/custom.json"

# --- the ci-fleet checks a change touches, from a map of traced reads ----------------------------------------------
# The selector is flakereads/check-reads.py from the sibling directory (CHECK_CHANGED_READS_BIN default).
sel=$here/../flakereads/check-reads.py
[ -f "$sel" ] || sel=$here/check-reads.py
map=$tmp/map
mkdir -p "$map"
cat > "$map/example-check.json" <<'EOF'
{"files": ["catalog/registry.toml", "nix/example-tests.nix"], "dirs": [], "absent": []}
EOF
cat > "$map/cert-check.json" <<'EOF'
{"files": ["configs/iam/cert-expiry.toml"], "dirs": ["machines"], "absent": []}
EOF
planmap() { # planmap PATH JQ-EXPRESSION: as planjson, with the map above
  local path=$1 expr=$2
  local repo=$tmp/repo out
  rm -r -- "$repo" 2>/dev/null || :
  mkdir -p "$repo"
  git init -q "$repo"
  mkdir -p "$repo/$(dirname "$path")"
  echo base > "$repo/$path"
  git -C "$repo" add -A; git -C "$repo" commit -q -m base
  echo changed >> "$repo/$path"
  out=$(CHECK_CHANGED_READS_BIN=$sel bash "$tool" --repo "$repo" --plan-config "$example" --plan --json --map "$map" --base HEAD 2>/dev/null)
  if ! printf '%s' "$out" | jq -e "$expr" > /dev/null; then echo "FAIL: --map for $path does not satisfy $expr"; printf '%s\n' "$out" | sed 's/^/    /'; fail=1; fi
}
planmap catalog/registry.toml '.fleet == ["example-check"] and .fleet_map != null'
planmap machines/x/machine.toml '.fleet == ["cert-check"]'
planmap docs/guide.md '.fleet == []'
planjson docs/guide.md '.fleet == [] and .fleet_map == null'

# a change of flake.lock selects the fleet checks per input (the traces say which locked inputs a check touched)
lockmap=$tmp/lockmap
mkdir -p "$lockmap"
lockdoc() { # lockdoc REV-OF-b [EXTRA-NODE]: a flake.lock with the inputs a and b (and c when asked)
  local c=
  [ -z "${2:-}" ] || c=',"c":{"locked":{"narHash":"sha256-cccccccccccccccccccccccccccccccccccccccccccc","rev":"c1"},"original":{"repo":"c","type":"github"}}'
  printf '{"nodes":{"a":{"locked":{"narHash":"sha256-H83yz/do+hjOO0uujHyH8RgtIQP2v7Mw+cLwcZK/xKc=","rev":"a1"},"original":{"repo":"a","type":"github"}},"b":{"locked":{"narHash":"sha256-l0KFg5HjrsfsO/JpG+r7fRrqm12kzFHyUHqHCVpMMbI=","rev":"%s"},"original":{"repo":"b","type":"github"}}%s,"root":{"inputs":{"a":"a","b":"b"}}},"root":"root","version":7}\n' "$1" "$c"
}
lockshape=$(lockdoc b1 > "$tmp/shape.lock"; python3 -B -I -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("cr", sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); print(m.lock_shape(m.read_lock(sys.argv[2])))' "$sel" "$tmp/shape.lock" 2>/dev/null)
echo '{"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": [], "lock": {"inputs": ["a"], "opens": 1, "sensitive": false, "shape": "'"$lockshape"'"}}' > "$lockmap/uses-a.json"
echo '{"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": [], "lock": {"inputs": ["a", "b"], "opens": 1, "sensitive": false, "shape": "'"$lockshape"'"}}' > "$lockmap/uses-b.json"
echo '{"files": ["flake.nix", "flake.lock"], "dirs": [], "absent": []}' > "$lockmap/old-format.json"
locksplan() { # locksplan OLD-LOCK-FILE NEW-LOCK-FILE JQ-EXPRESSION: the plan of a change from the first lock to the second
  local repo=$tmp/lockrepo out
  rm -r -- "$repo" 2>/dev/null || :
  mkdir -p "$repo"
  git init -q "$repo"
  cp "$1" "$repo/flake.lock"
  git -C "$repo" add -A; git -C "$repo" commit -q -m base
  # a new file, not a write into the first copy (ZFS can fail when a copy that shares its blocks is written again)
  rm "$repo/flake.lock"
  cp "$2" "$repo/flake.lock"
  out=$(CHECK_CHANGED_READS_BIN=$sel bash "$tool" --repo "$repo" --plan-config "$example" --plan --json --map "$lockmap" --base HEAD 2>/dev/null)
  if ! printf '%s' "$out" | jq -e "$3" > /dev/null; then echo "FAIL: a change of flake.lock does not satisfy $3"; printf '%s\n' "$out" | sed 's/^/    /'; fail=1; fi
}
lockdoc b1 > "$tmp/lock-base"; lockdoc b2 > "$tmp/lock-bump-b"; lockdoc b1 extra > "$tmp/lock-new-node"
# input b moved: the check that touched a alone stays out; the check whose trace has no lock section (an old map) cannot tell and comes along
locksplan "$tmp/lock-base" "$tmp/lock-bump-b" '.fleet == ["old-format", "uses-b"]'
# a node was added: the structure changed, every check that reads the lock is selected (never fewer by accident)
locksplan "$tmp/lock-base" "$tmp/lock-new-node" '.fleet == ["old-format", "uses-a", "uses-b"]'
# the new lock cannot be read: flake.lock is a plain read again
echo 'x' > "$tmp/lock-garbage"
locksplan "$tmp/lock-base" "$tmp/lock-garbage" '.fleet == ["old-format", "uses-a", "uses-b"]'

# --- the fleet map fetch: --require-map fails closed, credentials ride in the environment ------------------------------
realgit=$(command -v git)
origin=$tmp/origin.git
git init -q --bare "$origin"
seed=$tmp/seed
rm -r -- "$seed" 2>/dev/null || :
mkdir -p "$seed"
git init -q "$seed"
cp "$map"/*.json "$seed/"
git -C "$seed" add -A; git -C "$seed" commit -q -m map
git -C "$seed" push -q "$origin" HEAD:refs/verdicts/fleet-reads
map_sha=$(git -C "$seed" rev-parse HEAD)
mkdir -p "$tmp/shim"
printf '#!/bin/sh\ncase "$1" in fetch) printf "%%s|%%s|%%s|%%s\\n" "$*" "${GIT_CONFIG_COUNT-}" "${GIT_CONFIG_KEY_0-}" "${GIT_CONFIG_VALUE_0-}" >> "$SHIM_LOG" ;; esac\nexec %s "$@"\n' "$realgit" > "$tmp/shim/git"
chmod +x "$tmp/shim/git"

fleetrepo() { # fleetrepo ORIGIN PATH: $tmp/frepo with that origin and a base commit; PATH changed in the working tree
  local repo=$tmp/frepo
  rm -r -- "$repo" 2>/dev/null || :
  mkdir -p "$repo"
  git init -q "$repo"
  mkdir -p "$repo/$(dirname "$2")"
  echo base > "$repo/$2"
  git -C "$repo" add -A; git -C "$repo" commit -q -m base
  git -C "$repo" remote add origin "$1"
  echo changed >> "$repo/$2"
}
fcc() { # fcc ARGS...: check-changed in $tmp/frepo; stdout to $tmp/out, stderr to $tmp/err, the exit status is returned
  CHECK_CHANGED_READS_BIN=$sel CHECK_CHANGED_FETCH_BACKOFF=0 bash "$tool" --repo "$tmp/frepo" --plan-config "$example" "$@" > "$tmp/out" 2> "$tmp/err"
}
check() { # check DESCRIPTION CONDITION...: the condition (a command) must hold
  local what=$1; shift
  if ! "$@" > /dev/null 2>&1; then echo "FAIL: $what"; sed 's/^/    out: /' "$tmp/out"; sed 's/^/    err: /' "$tmp/err"; fail=1; fi
}
has() { grep -q -- "$1" "$2"; }

# the map fetched from origin is used, and --require-map accepts it
fleetrepo "$origin" catalog/registry.toml
rc=0; fcc --plan --json --require-map --base HEAD || rc=$?
check "a fetched map selects example-check under --require-map" test "$rc" = 0
check "the plan names the map commit" jq -e --arg m "$map_sha" '.fleet == ["example-check"] and .fleet_map == $m' "$tmp/out"

# the base stays the revision it names: the fetch of the map overwrites FETCH_HEAD (--base FETCH_HEAD is what the batch ci passes)
fleetrepo "$origin" catalog/registry.toml
base_sha=$(git -C "$tmp/frepo" rev-parse HEAD)
git -C "$tmp/frepo" fetch -q "$origin" "refs/verdicts/fleet-reads"   # FETCH_HEAD is now the map commit
git -C "$tmp/frepo" update-ref refs/heads/other "$base_sha"
git -C "$tmp/frepo" push -q "$origin" "$base_sha:refs/heads/main"
git -C "$tmp/frepo" fetch -q origin main
rc=0; fcc --plan --json --require-map --base FETCH_HEAD || rc=$?
check "--base FETCH_HEAD is accepted" test "$rc" = 0
check "the plan's base is the base commit, not the map commit that the fetch left in FETCH_HEAD" jq -e --arg b "$base_sha" '.base == $b and .fleet == ["example-check"]' "$tmp/out"
git -C "$origin" update-ref -d refs/heads/main

# fail closed: the map cannot be fetched (the git error is shown, nothing is selected, nothing on stdout)
fleetrepo "$tmp/nowhere.git" catalog/registry.toml
rc=0; fcc --plan --json --require-map --base HEAD || rc=$?
check "an unfetchable map is an error under --require-map" test "$rc" = 2
check "no plan on stdout when the map is missing" test ! -s "$tmp/out"
check "the error names the fetch and shows git's own message" has 'could not be fetched in 3 attempt(s)' "$tmp/err"
check "git's message is not swallowed" has 'does not appear to be a git repository\|not found\|No such file' "$tmp/err"
# without --require-map it stays a warning, the plan says there is no map (fleet_map null)
rc=0; fcc --plan --json --base HEAD || rc=$?
check "an unfetchable map is a warning without --require-map" test "$rc" = 0
check "and fleet_map is null" jq -e '.fleet_map == null and .fleet == []' "$tmp/out"
check "and the warning is on stderr" has 'warning: the fleet map' "$tmp/err"

# the fetch is retried, and every git command sees the credentials of the caller's environment (GIT_CONFIG_COUNT/KEY/VALUE: the job's http.extraHeader)
fleetrepo "$tmp/nowhere.git" catalog/registry.toml
: > "$tmp/shim.log"
rc=0; (PATH="$tmp/shim:$PATH" SHIM_LOG="$tmp/shim.log" CHECK_CHANGED_READS_BIN=$sel CHECK_CHANGED_FETCH_BACKOFF=0 CHECK_CHANGED_FETCH_TRIES=2 \
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.extraHeader GIT_CONFIG_VALUE_0='Authorization: token T' \
  bash "$tool" --repo "$tmp/frepo" --plan-config "$example" --plan --json --require-map --base HEAD > "$tmp/out" 2> "$tmp/err") || rc=$?
check "the failed map fetch is retried (2 tries x 2 fetch commands)" test "$(grep -c 'fetch -q origin refs/verdicts/fleet-reads' "$tmp/shim.log")" = 4
check "every fetch carries the caller's credentials" test "$(grep -c '|1|http.extraHeader|Authorization: token T$' "$tmp/shim.log")" = 4

# fail closed: a map without a trace; --require-map with --map none contradicts itself
fleetrepo "$origin" catalog/registry.toml
mkdir -p "$tmp/emptymap"
rc=0; fcc --plan --json --require-map --map "$tmp/emptymap" --base HEAD || rc=$?
check "an empty map directory is an error under --require-map" test "$rc" = 2
check "the error says the map holds no trace" has 'holds no trace' "$tmp/err"
check "no plan on stdout for an empty map" test ! -s "$tmp/out"
rc=0; fcc --plan --json --map "$tmp/emptymap" --base HEAD || rc=$?
check "an empty map directory is a warning without --require-map" test "$rc" = 0
rc=0; fcc --plan --json --require-map --map none --base HEAD || rc=$?
check "--require-map with --map none contradicts itself" test "$rc" = 2
fleetrepo "$origin" docs/guide.md
rc=0; fcc --plan --json --require-map --base HEAD || rc=$?
check "a map that selects nothing is not an error (fleet [] with a map)" jq -e --arg m "$map_sha" '.fleet == [] and .fleet_map == $m' "$tmp/out"

# --- --reads DIR with a stub nix: the set's checks the commits touch --------------------------------------------------
mkdir -p "$tmp/readsbin"
cat > "$tmp/readsbin/nix" <<'EOF'
#!/bin/sh
printf '["example-check","cert-check"]\n'
EOF
chmod +x "$tmp/readsbin/nix"
readsrepo=$tmp/readsrepo
rm -r -- "$readsrepo" 2>/dev/null || :
mkdir -p "$readsrepo/catalog"
git init -q "$readsrepo"
echo base > "$readsrepo/catalog/registry.toml"
git -C "$readsrepo" add -A; git -C "$readsrepo" commit -q -m base
echo changed >> "$readsrepo/catalog/registry.toml"
git -C "$readsrepo" commit -q -am change
out=$(cd "$readsrepo" && PATH="$tmp/readsbin:$PATH" CHECK_CHANGED_READS_BIN=$sel bash "$tool" --reads "$map" --set ci-fleet --base HEAD~1 2>/dev/null)
[ "$out" = example-check ] || { echo "FAIL: --reads selects example-check for a catalog change (got: $out)"; fail=1; }
out=$(cd "$readsrepo" && PATH="$tmp/readsbin:$PATH" CHECK_CHANGED_READS_BIN=$sel bash "$tool" --fleet "$map" --base HEAD~1 2>/dev/null)
[ "$out" = example-check ] || { echo "FAIL: --fleet is --reads with --set ci-fleet (got: $out)"; fail=1; }
rc=0; out=$(cd "$readsrepo" && PATH="$tmp/readsbin:$PATH" CHECK_CHANGED_READS_BIN=$sel bash "$tool" --reads "$map" --set 'bad;name' --base HEAD~1 2>/dev/null) || rc=$?
[ "$rc" = 2 ] || { echo "FAIL: a bad set name must exit 2 (rc=$rc)"; fail=1; }

# --- CHECK_CHANGED_LOCK_CMD: the heavy jobs run through the hook ---------------------------------------------------------
# A legacy quick run over a repo whose snapshot carries tools/queue/regen-generated.sh (the quick generated
# check) and a stub check runner; the lock hook records that it ran. The fleet job is exercised through
# --reads? No: run a full legacy --quick with a map that selects a check, so fleet-quick goes through
# run_locked quick_fleet_job (which calls nix; the stub answers the quick-selected set).
crepo=$tmp/crepo
rm -r -- "$crepo" 2>/dev/null || :
mkdir -p "$crepo/tools/queue" "$crepo/catalog"
git init -q "$crepo"
mkdir -p "$crepo/tools"
printf '#!/bin/sh\nexit 0\n' > "$crepo/tools/queue/regen-generated.sh"
jq -n --arg path "$PATH" '{env: {PATH: $path}, cargo_home_config: ""}' > "$crepo/catalog/ci-job-env.json"
# the legacy nix job runs the configured check runner with the quick sets; the stub reports one green check
cat > "$tmp/runner-stub.sh" <<'EOF'
#!/bin/sh
printf 'passed example\n'
exit 0
EOF
chmod +x "$tmp/runner-stub.sh"
cat > "$tmp/readsbin/nix" <<'EOF'
#!/bin/sh
printf '["cert-check"]\n'
EOF
chmod +x "$tmp/readsbin/nix"
# a catalog change selects example-check from the map, so the quick fleet job goes through the lock hook
mkdir -p "$crepo/catalog"
echo base > "$crepo/README.md"; echo base > "$crepo/catalog/registry.toml"
git -C "$crepo" add -A; git -C "$crepo" commit -q -m base
echo change >> "$crepo/catalog/registry.toml"
locklog=$tmp/lock.log; : > "$locklog"
cat > "$tmp/lockhook.sh" <<EOF
#!/bin/sh
printf 'LOCK %s\n' "\$*" >> "$locklog"
# every locked job has written its script before the first one runs it, as two heavy jobs side by side may
sleep 1
exec "\$@"
EOF
chmod +x "$tmp/lockhook.sh"
rc=0; (cd "$crepo" && PATH="$tmp/readsbin:$PATH" CHECK_CHANGED_READS_BIN=$sel CHECK_CHANGED_CACHED_BIN="$tmp/runner-stub.sh" \
  CHECK_CHANGED_LOCK_CMD="$tmp/lockhook.sh" GIT_TERMINAL_PROMPT=0 \
  bash "$tool" --repo "$crepo" --plan-config "$example" --legacy --quick --base HEAD --map "$map" > "$tmp/lock.out" 2>&1) || rc=$?
[ "$rc" = 0 ] || { echo "FAIL: a legacy --quick run through the lock hook exited $rc"; sed 's/^/    /' "$tmp/lock.out"; fail=1; }
[ "$(sort -u "$locklog" | wc -l)" = "$(wc -l < "$locklog")" ] || { echo "FAIL: two locked jobs ran one script file"; cat "$locklog"; fail=1; }
grep -q '^LOCK ' "$locklog" || { echo "FAIL: CHECK_CHANGED_LOCK_CMD was never invoked"; sed 's/^/    /' "$tmp/lock.out"; fail=1; }
# without the hook the same run is green too (the jobs run directly)
rc=0; (cd "$crepo" && PATH="$tmp/readsbin:$PATH" CHECK_CHANGED_READS_BIN=$sel CHECK_CHANGED_CACHED_BIN="$tmp/runner-stub.sh" \
  GIT_TERMINAL_PROMPT=0 \
  bash "$tool" --repo "$crepo" --plan-config "$example" --legacy --quick --base HEAD --map "$map" > "$tmp/lock2.out" 2>&1) || rc=$?
[ "$rc" = 0 ] || { echo "FAIL: a legacy --quick run without the lock hook exited $rc"; sed 's/^/    /' "$tmp/lock2.out"; fail=1; }

# no lock-hook name may appear in the shipped script, and check the ccid job is never wrapped in it
if grep -qE '^[[:space:]]*spawn job-verify .*locked' "$tool"; then echo "FAIL: check-changed wraps the ccid job in the lock hook (lock-order inversion with the result lock)"; fail=1; fi
old_lock=$(printf 'heavy-%s' lock)
if grep -q "$old_lock\|${old_lock//-/_}" "$tool"; then echo "FAIL: the old lock name appears in check-changed"; fail=1; fi

[ "$fail" = 0 ] && echo "check-changed selection: ok"
exit "$fail"
