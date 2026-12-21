#!/bin/sh
# The gate with several required workflows (fleet-build: "ci render-fresh") and the decision of fleet-render about [CI SKIP] on its render commit.
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/ci-gate.sh"

test_dir=$(mktemp -d "$PWD/.ci-gate-render-test.XXXXXX")
trap 'rm -r -- "$test_dir"' EXIT
mkdir -p "$test_dir/bin" "$test_dir/bysha"
# curl stand-in: statuses of a commit come from $test_dir/bysha/<sha>.json
cat > "$test_dir/bin/curl" <<'EOS'
#!/bin/sh
d=$(dirname "$0")/..
url=
for a in "$@"; do url=$a; done
cat > /dev/null
case "$url" in
  */statuses/*)
    sha=${url#*/statuses/}; sha=${sha%%\?*}
    page=${url##*page=}
    if [ "$page" = 1 ] && [ -e "$d/bysha/$sha.json" ]; then cat "$d/bysha/$sha.json"; else echo '[]'; fi
    ;;
  *) echo '[]' ;;
esac
EOS
chmod +x "$test_dir/bin/curl"
PATH="$test_dir/bin:$PATH"
printf '%s\n' secret-token-value > "$test_dir/token"
FORGEJO_TOKEN_FILE="$test_dir/token"
FLEET_CI_GATE_API=https://forge.invalid/api/v1/repos/o/r
FLEET_CI_GATE_INTERVAL=0
FLEET_CI_GATE_TIMEOUT=30
CI_PIPELINE_NUMBER=42
CI_PIPELINE_EVENT=push
sha=0123456789abcdef0123456789abcdef01234567

status() { # id workflow state
  printf '{"id":%s,"context":"ci/crow/push/%s","status":"%s","target_url":"https://crow.invalid/repos/1/pipeline/42/1"}' "$1" "$2" "$3"
}
statuses() { # ci state, render-fresh state ("-" for none)
  { printf '['; status 1 ci "$1"; [ "$2" = - ] || { printf ','; status 2 render-fresh "$2"; }; printf ']\n'; } > "$test_dir/bysha/$sha.json"
}
fails() { echo "ci gate render test: $*" >&2; exit 1; }

# 1. both green: fleet-build's gate passes
statuses success success
FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" >/dev/null || fails "ci and render-fresh green did not pass"

# 2. ci green, render stale: fleet-build's gate refuses and names render-fresh; fleet-render's gate (ci only) passes
statuses success failure
rc=0; out=$(FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" 2>&1) || rc=$?
[ "$rc" = 1 ] || fails "a stale render did not stop the publication gate (rc=$rc)"
printf '%s\n' "$out" | grep -q 'CI_GATE_FAILED context=ci/crow/push/render-fresh' || fails "the refusal does not name render-fresh: $out"
fleet_ci_gate "$sha" >/dev/null || fails "fleet-render's gate (ci only) refused a commit whose only red is the stale render"
fleet_ci_gate_all "$sha" >/dev/null || fails "the default gate (ci only) refused a stale render"

# 3. ci red: everything refuses, whatever render-fresh says (the rest is gated as before)
statuses failure success
rc=0; FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a red ci passed the publication gate"
rc=0; fleet_ci_gate "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a red ci passed fleet-render's gate"
statuses failure failure
rc=0; fleet_ci_gate "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "red ci and stale render passed fleet-render's gate"

# 4. render-fresh without any status (a commit older than the workflow, or skipped by CI): absent after the grace, not a verdict
statuses success -
out=$(FLEET_CI_GATE_NONE_GRACE=0 FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" 2>&1) || fails "an absent render-fresh stopped the gate: $out"
printf '%s\n' "$out" | grep -q 'CI_GATE_ABSENT' || fails "no CI_GATE_ABSENT note: $out"
# ... but it is waited for while the grace has not run out
rc=0; FLEET_CI_GATE_TIMEOUT=0 FLEET_CI_GATE_NONE_GRACE=3600 FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "render-fresh without a status passed before its grace ran out (rc=$rc)"
# ... and a pending render-fresh is waited for, never skipped
statuses success pending
rc=0; FLEET_CI_GATE_TIMEOUT=0 FLEET_CI_GATE_NONE_GRACE=0 FLEET_CI_GATE_WORKFLOWS="ci render-fresh" fleet_ci_gate_all "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a pending render-fresh passed the gate (rc=$rc)"

# 5. fleet-render's decision about [CI SKIP] on its render commit
export FLEET_RENDER_FRESH_WAIT=0
statuses success success
fleet_render_commit_skips_ci "$sha" || fails "a fresh render must be committed with [CI SKIP]"
statuses success failure
if fleet_render_commit_skips_ci "$sha"; then fails "the commit that heals a stale render must run CI"; fi
statuses success pending
if fleet_render_commit_skips_ci "$sha"; then fails "an undecided render-fresh must not be treated as fresh"; fi
statuses success -
fleet_render_commit_skips_ci "$sha" || fails "a commit without a render-fresh status (old, or skipped by CI) is committed with [CI SKIP] as before"

# 6. the render workflow named by FLEET_CI_GATE_RENDER_WORKFLOW (the default stays render-fresh): the same decision, read from its statuses
render_status() { { printf '['; status 1 ci success; printf ','; status 2 render "$1"; printf ']\n'; } > "$test_dir/bysha/$sha.json"; }
render_status success
FLEET_CI_GATE_RENDER_WORKFLOW=render fleet_render_commit_skips_ci "$sha" || fails "a fresh render of the named render workflow must be committed with [CI SKIP]"
render_status failure
if FLEET_CI_GATE_RENDER_WORKFLOW=render fleet_render_commit_skips_ci "$sha"; then fails "the commit that heals a render the named render workflow found stale must run CI"; fi

# 7. a workflow that is neither the first nor the render workflow (for example the history workflow) is a verdict: waited for, and a missing status never passes
{ printf '['; status 1 ci success; printf ']\n'; } > "$test_dir/bysha/$sha.json"
rc=0; FLEET_CI_GATE_WORKFLOWS="ci history" FLEET_CI_GATE_TIMEOUT=0 fleet_ci_gate_all "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a missing history status passed the gate (rc=$rc)"
{ printf '['; status 1 ci success; printf ','; status 2 history success; printf ']\n'; } > "$test_dir/bysha/$sha.json"
FLEET_CI_GATE_WORKFLOWS="ci history" fleet_ci_gate_all "$sha" >/dev/null || fails "ci and history green did not pass"
{ printf '['; status 1 ci success; printf ','; status 2 history failure; printf ']\n'; } > "$test_dir/bysha/$sha.json"
rc=0; FLEET_CI_GATE_WORKFLOWS="ci history" fleet_ci_gate_all "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a red history passed the gate (rc=$rc)"

# 8. fleet-render's further contexts (FLEET_CI_GATE_ALSO): none set = nothing more; a red or missing one stops the render
unset FLEET_CI_GATE_ALSO
fleet_ci_gate_extra "$sha" || fails "no extra context must pass"
rc=0; FLEET_CI_GATE_ALSO='ci/crow/push/history' fleet_ci_gate_extra "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a red extra context passed (rc=$rc)"
{ printf '['; status 1 ci success; printf ','; status 2 history success; printf ']\n'; } > "$test_dir/bysha/$sha.json"
FLEET_CI_GATE_ALSO='ci/crow/push/history' fleet_ci_gate_extra "$sha" >/dev/null || fails "a green extra context stopped the render"
rc=0; FLEET_CI_GATE_ALSO='ci/crow/push/history;ci/crow/push/other' FLEET_CI_GATE_TIMEOUT=0 fleet_ci_gate_extra "$sha" >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ] || fails "a missing second extra context passed (rc=$rc)"

echo "ci gate render test: ok"
