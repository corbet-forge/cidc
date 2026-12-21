#!/bin/sh
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
. "$SCRIPT_DIR/ci-gate.sh"

test_dir=$(mktemp -d "$PWD/.ci-gate-test.XXXXXX")
trap 'rm -r -- "$test_dir"' EXIT
mkdir -p "$test_dir/bin"
# curl stand-in: answer call n of page p with $test_dir/responses/<n>-<p>.json (the last n that exists),
# record argv and stdin, fail when the response is the word FAIL.
cat > "$test_dir/bin/curl" <<'EOF'
#!/bin/sh
d=$(dirname "$0")/..
n=$(cat "$d/calls" 2>/dev/null || echo 0)
url=
for a in "$@"; do url=$a; done
case "$url" in
  */git/commits/*)
    cat > /dev/null
    cat "$d/commits/${url##*/}.json" 2>/dev/null || exit 22
    exit 0
    ;;
  */commits\?sha=*)
    cat > /dev/null
    cat "$d/commitlist.json"
    exit 0
    ;;
  */actions/runs\?head_sha=*)
    sha=${url#*head_sha=}; sha=${sha%%&*}
    cat "$d/runs/$sha.json" 2>/dev/null || echo '{"workflow_runs":[]}'
    exit 0
    ;;
  */statuses/*)
    sha=${url#*/statuses/}; sha=${sha%%\?*}
    if [ -e "$d/bysha/$sha.json" ]; then cat > /dev/null; cat "$d/bysha/$sha.json"; exit 0; fi
    ;;
esac
page=${url##*page=}
[ "$page" = 1 ] && n=$((n + 1)) && echo "$n" > "$d/calls"
printf '%s\n' "$*" >> "$d/argv"
cat >> "$d/stdin"
i=$n
while [ "$i" -gt 0 ] && [ ! -e "$d/responses/$i-$page.json" ]; do i=$((i - 1)); done
[ -e "$d/responses/$i-$page.json" ] || { echo '[]'; exit 0; }
grep -qx FAIL "$d/responses/$i-$page.json" && exit 22
cat "$d/responses/$i-$page.json"
EOF
chmod +x "$test_dir/bin/curl"
PATH="$test_dir/bin:$PATH"
printf '%s\n' secret-token-value > "$test_dir/token"
FORGEJO_TOKEN_FILE="$test_dir/token"
FLEET_CI_GATE_API=https://forge.invalid/api/v1/repos/o/r
FLEET_CI_GATE_INTERVAL=0
FLEET_CI_GATE_TIMEOUT=60 # a cap for the cases that must pass (the timeout cases set 0 themselves)
CI_PIPELINE_NUMBER=42
CI_PIPELINE_EVENT=push
sha=0123456789abcdef0123456789abcdef01234567

reset() {
  rm -r -- "$test_dir/runs" "$test_dir/responses" "$test_dir/bysha" "$test_dir/commits" "$test_dir/calls" "$test_dir/argv" "$test_dir/stdin" 2>/dev/null || :
  mkdir -p "$test_dir/runs" "$test_dir/responses" "$test_dir/bysha" "$test_dir/commits"
}
status() { # id context state pipeline
  printf '{"id":%s,"context":"%s","status":"%s","target_url":"https://crow.invalid/repos/1/pipeline/%s/1"}' "$1" "$2" "$3" "$4"
}
respond() { # call page json
  printf '%s\n' "$3" > "$test_dir/responses/$1-$2.json"
}

# an event that publishes nothing (here: a tag) is not gated and asks nothing
reset
(CI_PIPELINE_EVENT=tag; fleet_ci_gate "$sha") | grep -q CI_GATE_SKIPPED
[ ! -e "$test_dir/calls" ]

# a malformed revision is refused
rc=0; fleet_ci_gate abc >/dev/null 2>&1 || rc=$?
[ "$rc" = 2 ]

# success of this run passes; the token travels on stdin only
reset
respond 1 1 "[$(status 1 ci/crow/push/ci pending 42),$(status 2 ci/crow/push/fleet-build pending 42),$(status 3 ci/crow/push/ci success 42)]"
fleet_ci_gate "$sha" | grep -q 'CI_GATE_PASSED context=ci/crow/push/ci'
grep -q secret-token-value "$test_dir/stdin"
if grep -q secret-token-value "$test_dir/argv"; then echo "ci gate test: token in argv" >&2; exit 1; fi
grep -q "/statuses/$sha?limit=50&page=1" "$test_dir/argv"

# pending, then unreadable, then success: waits and passes
reset
respond 1 1 "[$(status 1 ci/crow/push/ci pending 42)]"
respond 2 1 FAIL
respond 3 1 "[$(status 1 ci/crow/push/ci pending 42),$(status 2 ci/crow/push/ci success 42)]"
out=$(fleet_ci_gate "$sha")
printf '%s\n' "$out" | grep -q 'is pending; waiting'
printf '%s\n' "$out" | grep -q 'is unreadable; waiting'
printf '%s\n' "$out" | grep -q CI_GATE_PASSED
[ "$(cat "$test_dir/calls")" = 3 ]

# a failure of this run fails at once, even though an older run of the same commit succeeded
reset
respond 1 1 "[$(status 1 ci/crow/push/ci success 41),$(status 2 ci/crow/push/ci pending 42),$(status 3 ci/crow/push/ci failure 42)]"
rc=0; fleet_ci_gate "$sha" >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ]
grep -q 'CI_GATE_FAILED .*state=failure' "$test_dir/err"

# only an older run's success: this run is still pending, so the gate times out
reset
respond 1 1 "[$(status 1 ci/crow/push/ci success 41),$(status 2 ci/crow/push/ci pending 42)]"
rc=0; (FLEET_CI_GATE_TIMEOUT=0; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ]
grep -q 'CI_GATE_TIMEOUT .*state=pending' "$test_dir/err"

# no status at all yet: wait, never pass
reset
respond 1 1 '[]'
rc=0; (FLEET_CI_GATE_TIMEOUT=0; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ]
grep -q 'state=none' "$test_dir/err"

# the newest status of this run may be on the second page
reset
page1=$(i=1; sep=; printf '['; while [ "$i" -le 50 ]; do printf '%s%s' "$sep" "$(status "$i" ci/crow/push/fleet-build pending 42)"; sep=,; i=$((i + 1)); done; printf ']')
respond 1 1 "$page1"
respond 1 2 "[$(status 51 ci/crow/push/ci pending 42),$(status 52 ci/crow/push/ci success 42)]"
fleet_ci_gate "$sha" | grep -q CI_GATE_PASSED

# another engine: its own context and no run URL
reset
respond 1 1 '[{"id":7,"context":"ci / checks (push)","status":"success","target_url":"https://forge.invalid/o/r/actions/runs/9"}]'
(FLEET_CI_GATE_CONTEXT='ci / checks (push)'; FLEET_CI_GATE_URL=; CI_PIPELINE_NUMBER=; fleet_ci_gate "$sha") | grep -q CI_GATE_PASSED

# the queue's batch verdict is a DISPATCHED run, which posts no status: a green run of the workflow of the context on exactly this sha satisfies the gate; a red status still blocks
reset
respond 1 1 '[]'
printf '{"workflow_runs":[{"workflow_id":"ci.yml","status":"success"}]}\n' > "$test_dir/runs/$sha.json"
(FLEET_CI_GATE_CONTEXT='ci / ci-verdict (push)'; FLEET_CI_GATE_URL=; CI_PIPELINE_NUMBER=; fleet_ci_gate "$sha") | grep -q CI_GATE_PASSED
reset
respond 1 1 '[{"id":8,"context":"ci / ci-verdict (push)","status":"failure","target_url":""}]'
printf '{"workflow_runs":[{"workflow_id":"ci.yml","status":"success"}]}\n' > "$test_dir/runs/$sha.json"
rc=0; (FLEET_CI_GATE_CONTEXT='ci / ci-verdict (push)'; FLEET_CI_GATE_URL=; CI_PIPELINE_NUMBER=; fleet_ci_gate "$sha") >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ]
reset
respond 1 1 '[]'
printf '{"workflow_runs":[{"workflow_id":"render-fresh.yml","status":"success"},{"workflow_id":"ci.yml","status":"failure"}]}\n' > "$test_dir/runs/$sha.json"
rc=0; (FLEET_CI_GATE_CONTEXT='ci / ci-verdict (push)'; FLEET_CI_GATE_URL=; CI_PIPELINE_NUMBER=; FLEET_CI_GATE_TIMEOUT=0; fleet_ci_gate "$sha") >/dev/null 2>&1 || rc=$?
[ "$rc" = 1 ]

# cron waits for the push run of the commit (any run number), through commits CI skips
parent=89abcdef0123456789abcdef0123456789abcdef
grand=fedcba9876543210fedcba9876543210fedcba98
reset
printf '[%s]\n' "$(status 1 ci/crow/push/ci pending 40),$(status 2 ci/crow/push/ci success 40),$(status 3 ci/crow/cron/ci success 43)" > "$test_dir/bysha/$sha.json"
(CI_PIPELINE_EVENT=cron; fleet_ci_gate "$sha") | grep -q "CI_GATE_PASSED context=ci/crow/push/ci sha=$sha checked=$sha"
reset
printf '[%s]\n' "$(status 1 ci/crow/push/ci pending 40),$(status 2 ci/crow/cron/ci success 43)" > "$test_dir/bysha/$sha.json"
rc=0; (CI_PIPELINE_EVENT=cron; FLEET_CI_GATE_TIMEOUT=0; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ] && grep -q 'CI_GATE_TIMEOUT .*state=pending' "$test_dir/err"
reset
printf '[]\n' > "$test_dir/bysha/$sha.json"
printf '{"commit":{"message":"render: regenerate [skip ci]\\n"},"parents":[{"sha":"%s"}]}\n' "$parent" > "$test_dir/commits/$sha.json"
printf '[%s]\n' "$(status 1 ci/crow/push/ci success 39)" > "$test_dir/bysha/$parent.json"
out=$(CI_PIPELINE_EVENT=cron; fleet_ci_gate "$sha")
printf '%s\n' "$out" | grep -q "CI skips $sha; checking its parent $parent"
printf '%s\n' "$out" | grep -q "CI_GATE_PASSED .*checked=$parent"
reset
printf '[]\n' > "$test_dir/bysha/$sha.json"
printf '{"commit":{"message":"render [ci skip]"},"parents":[{"sha":"%s"}]}\n' "$parent" > "$test_dir/commits/$sha.json"
printf '[%s]\n' "$(status 1 ci/crow/push/ci failure 39)" > "$test_dir/bysha/$parent.json"
rc=0; (CI_PIPELINE_EVENT=cron; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ] && grep -q "CI_GATE_FAILED .*checked=$parent state=failure" "$test_dir/err"
# a tip without a run that CI does not skip: wait for its run, never pass
reset
printf '[]\n' > "$test_dir/bysha/$sha.json"
printf '{"commit":{"message":"a source change"},"parents":[{"sha":"%s"}]}\n' "$grand" > "$test_dir/commits/$sha.json"
rc=0; (CI_PIPELINE_EVENT=cron; FLEET_CI_GATE_TIMEOUT=0; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 1 ] && grep -q "CI_GATE_TIMEOUT .*checked=$sha state=none" "$test_dir/err"

# both publishers are gated, and fleet-build gates before the shared cache writer
if [ -f "$SCRIPT_DIR/fleet-build.sh" ] && [ -f "$SCRIPT_DIR/fleet-render.sh" ]; then
grep -Fq '. "$(dirname "$0")/ci-gate.sh"' "$SCRIPT_DIR/fleet-build.sh"
grep -Fq '. "$(dirname "$0")/ci-gate.sh"' "$SCRIPT_DIR/fleet-render.sh"
gate_line=$(grep -n '^fleet_ci_gate "\$SOURCE_REVISION"' "$SCRIPT_DIR/fleet-build.sh" | cut -d: -f1)
writer_line=$(grep -n '^fleet_phase_begin cache-writer-wait$' "$SCRIPT_DIR/fleet-build.sh" | cut -d: -f1)
[ -n "$gate_line" ] && [ -n "$writer_line" ] && [ "$gate_line" -lt "$writer_line" ]
render_gate=$(grep -n '^fleet_ci_gate ' "$SCRIPT_DIR/fleet-render.sh" | cut -d: -f1)
render_lock=$(grep -n '^acquire_fleet_cache_lock$' "$SCRIPT_DIR/fleet-render.sh" | head -1 | cut -d: -f1)
[ -n "$render_gate" ] && [ -n "$render_lock" ] && [ "$render_gate" -lt "$render_lock" ]
# fleet-build no longer waits for the whole ci workflow
[ "$(yq -r '.jobs.publish.needs // [] | length' "$SCRIPT_DIR/../../../.forgejo/workflows/fleet-publish.yml")" = 0 ]

# the dry mode of the Forgejo publication unit stops before anything is cached, signed, pinned or queued, and after the writer lease and the gate
dry_line=$(grep -n '^if \[ "\${FLEET_PUBLISH_DRY_RUN:-0}" = 1 \]' "$SCRIPT_DIR/fleet-build.sh" | head -1 | cut -d: -f1)
queue_call=$(grep -n '^  queue_publication || {' "$SCRIPT_DIR/fleet-build.sh" | head -1 | cut -d: -f1)
[ -n "$dry_line" ] && [ -n "$queue_call" ] && [ "$dry_line" -gt "$writer_line" ] && [ "$dry_line" -lt "$queue_call" ]
fi
# Forgejo Actions: the context of a workflow comes from FLEET_CI_GATE_CONTEXT_MAP, a workflow without an entry keeps the default (pipeline) name
[ "$(FLEET_CI_GATE_EVENT=push FLEET_CI_GATE_CONTEXT_MAP='ci=ci / ci-verdict (push);render-fresh=render-fresh / render-fresh (push)' fleet_ci_gate_workflow_context render-fresh)" = 'render-fresh / render-fresh (push)' ]
[ "$(FLEET_CI_GATE_EVENT=push FLEET_CI_GATE_CONTEXT_MAP='ci=ci / ci-verdict (push)' fleet_ci_gate_workflow_context ci)" = 'ci / ci-verdict (push)' ]
[ "$(FLEET_CI_GATE_EVENT=push FLEET_CI_GATE_CONTEXT_MAP='ci=ci / ci-verdict (push)' fleet_ci_gate_workflow_context other)" = 'ci/crow/push/other' ]
[ "$(FLEET_CI_GATE_EVENT=cron fleet_ci_gate_workflow_context ci)" = 'ci/crow/push/ci' ]

# the per-host release: a host that does not evaluate is left out; the outside hosts need every host to evaluate; the local hosts alone may publish under a red host evaluation
mkdir -p "$test_dir/hostbin"
cat > "$test_dir/hostbin/nix" <<'EOF2'
#!/bin/sh
printf '%s\n' '{"hosts":["host-a","outside-1","outside-2"],"outside":["outside-1","outside-2"]}'
EOF2
chmod +x "$test_dir/hostbin/nix"
cat > "$test_dir/hostbin/checks" <<'EOF2'
#!/bin/sh
# fake tools/checks-cached.sh: --summary FILE gets $HOST_RESULTS ("name:true name:false ...")
while [ $# -gt 0 ]; do [ "$1" = --summary ] && out=$2; shift; done
[ -n "${HOST_RESULTS:-}" ] || exit 2
{ printf '{"system":"x","pass":false,"checks":['; sep=; for r in $HOST_RESULTS; do printf '%s{"name":"host-eval-%s","status":"x","pass":%s,"drv":null,"out":null}' "$sep" "${r%%:*}" "${r##*:}"; sep=,; done; printf ']}\n'; } > "$out"
exit 1
EOF2
chmod +x "$test_dir/hostbin/checks"
host_setup() { # prints the NIXDEPLOY_HOSTS the setup leaves ("-" none set), the status on the last line
  PATH="$test_dir/hostbin:$PATH" CHECKS_CACHED="$test_dir/hostbin/checks" HOST_RESULTS="$1" sh -c ". '$SCRIPT_DIR/ci-gate.sh'; unset NIXDEPLOY_HOSTS; fleet_ci_host_gate_setup flake >/dev/null; rc=\$?; echo \"\${NIXDEPLOY_HOSTS:--}\"; exit \$rc"
}
[ "$(host_setup 'host-a:true outside-1:true outside-2:true')" = - ]                 # every host evaluates: nothing changes
[ "$(host_setup 'host-a:true outside-1:false outside-2:true')" = host-a ]           # an outside host does not evaluate: only the local hosts publish
if host_setup 'host-a:false outside-1:true outside-2:true' >/dev/null; then exit 1; fi
[ "$(HOST_RESULTS= host_setup '')" = - ]                                    # no answer from the runner: nothing changes (the plan evaluation decides, as before)
[ "$(FLEET_CI_HOST_GATE=0 host_setup 'host-a:true outside-1:false outside-2:true')" = - ]

# a unit that takes the checkout lock late stands down for a newer GREEN commit (never for a newer head that is not green)
reset
c1=1111111111111111111111111111111111111111; c2=2222222222222222222222222222222222222222; c3=3333333333333333333333333333333333333333
green() { printf '[{"id":1,"context":"ci / ci-verdict (push)","status":"success","target_url":""},{"id":2,"context":"render-fresh / render-fresh (push)","status":"success","target_url":""}]\n'; }
red() { printf '[{"id":1,"context":"ci / ci-verdict (push)","status":"pending","target_url":""}]\n'; }
printf '[{"sha":"%s"},{"sha":"%s"},{"sha":"%s"}]\n' $c3 $c2 $c1 > "$test_dir/commitlist.json"
green > "$test_dir/bysha/$c2.json"; red > "$test_dir/bysha/$c3.json"; green > "$test_dir/bysha/$c1.json"
[ "$(fleet_ci_newer_green $c1)" = "$c2" ]                 # c3 is the head but not green: the newest GREEN one is c2
if fleet_ci_newer_green $c2 >/dev/null; then exit 1; fi    # c2 is the newest green itself
red > "$test_dir/bysha/$c2.json"
if fleet_ci_newer_green $c1 >/dev/null; then exit 1; fi    # nothing newer is green

# a head whose only verdicts are the batch's dispatched runs is the newest green commit
reset
printf '[{"sha":"%s"},{"sha":"%s"}]\n' $c3 $c2 > "$test_dir/commitlist.json"
green > "$test_dir/bysha/$c2.json"; printf '[]\n' > "$test_dir/bysha/$c3.json"
printf '{"workflow_runs":[{"workflow_id":"ci.yml","status":"success"},{"workflow_id":"render-fresh.yml","status":"success"}]}\n' > "$test_dir/runs/$c3.json"
[ "$(fleet_ci_newer_green $c2)" = "$c3" ]

# a multi-workflow gate: verify, history and render, each its own context; a dispatched run of the workflow file counts when the push status is not there
reset
multi_map='verify=verify / verify (push);history=history / history (push);render=render / render (push)'
multi_green() { printf '[{"id":1,"context":"verify / verify (push)","status":"success","target_url":""},{"id":2,"context":"history / history (push)","status":"success","target_url":""},{"id":3,"context":"render / render (push)","status":"success","target_url":""}]\n'; }
printf '[{"sha":"%s"},{"sha":"%s"}]\n' $c3 $c2 > "$test_dir/commitlist.json"
multi_green > "$test_dir/bysha/$c2.json"
# c3 has verify and history green and no render at all (neither a status nor a run): not green; c2 is
printf '[{"id":1,"context":"verify / verify (push)","status":"success","target_url":""},{"id":2,"context":"history / history (push)","status":"success","target_url":""}]\n' > "$test_dir/bysha/$c3.json"
[ "$(FLEET_CI_GATE_WORKFLOWS='verify history render' FLEET_CI_GATE_CONTEXT_MAP=$multi_map fleet_ci_newer_green $c1)" = "$c2" ]
# the batch's three dispatched runs on c3 make it green without a status
printf '[]\n' > "$test_dir/bysha/$c3.json"
printf '{"workflow_runs":[{"workflow_id":"verify.yml","status":"success"},{"workflow_id":"history.yml","status":"success"},{"workflow_id":"render.yml","status":"success"}]}\n' > "$test_dir/runs/$c3.json"
[ "$(FLEET_CI_GATE_WORKFLOWS='verify history render' FLEET_CI_GATE_CONTEXT_MAP=$multi_map fleet_ci_newer_green $c1)" = "$c3" ]
# a red history run is no green: the old hand pair's runs on c3 do not stand in for it
printf '{"workflow_runs":[{"workflow_id":"verify.yml","status":"success"},{"workflow_id":"history.yml","status":"failure"},{"workflow_id":"render.yml","status":"success"},{"workflow_id":"ci.yml","status":"success"},{"workflow_id":"render-fresh.yml","status":"success"}]}\n' > "$test_dir/runs/$c3.json"
[ "$(FLEET_CI_GATE_WORKFLOWS='verify history render' FLEET_CI_GATE_CONTEXT_MAP=$multi_map fleet_ci_newer_green $c1)" = "$c2" ]

# with no API configured the gate fails closed (exit 2) instead of falling back to a built-in forge
rc=0; (FLEET_CI_GATE_API=; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 2 ] && grep -q 'FLEET_CI_GATE_API is required' "$test_dir/err"
rc=0; (unset FLEET_CI_GATE_API; fleet_ci_gate "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 2 ] && grep -q 'FLEET_CI_GATE_API is required' "$test_dir/err"
rc=0; (FLEET_CI_GATE_API=; fleet_ci_gate_render_state "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 2 ] && grep -q 'FLEET_CI_GATE_API is required' "$test_dir/err"
rc=0; (FLEET_CI_GATE_API=; fleet_ci_newer_green "$sha") >/dev/null 2>"$test_dir/err" || rc=$?
[ "$rc" = 2 ] && grep -q 'FLEET_CI_GATE_API is required' "$test_dir/err"

echo "CI_GATE_TEST_OK"
