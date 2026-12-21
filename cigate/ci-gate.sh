#!/bin/sh
# The publication gate: nothing unchecked is ever published. fleet-build realizes in parallel with the
# `ci` workflow of the same commit; only what publishes (fleet-build's signed cache, pins and nixdeploy
# queue, and fleet-render) waits here until ci passed that commit. Engine-agnostic: the verdict is read
# from the forge's commit statuses (one posted per workflow, or per job by Forgejo Actions), never
# from a CI engine's own API.
#
#   FLEET_CI_GATE_CONTEXT   status context to wait for (default: ci/crow/<event>/ci; on cron
#                           ci/crow/push/ci, the push run of the same commit)
#   FLEET_CI_GATE_URL       substring of the status target URL that names this very run, so that an
#                           older run of the same commit cannot count (default: /pipeline/<n>/;
#                           none on cron)
#   FLEET_CI_GATE_API       the repository's API base (required; no default: the gate fails closed)
#   FLEET_CI_GATE_EVENT     the event (default: CI_PIPELINE_EVENT)
#   FLEET_CI_GATE_TIMEOUT   seconds to wait in all (default 2700), FLEET_CI_GATE_INTERVAL poll seconds (15)
#   FLEET_CI_GATE_WORKFLOWS (fleet_ci_gate_all only) the workflows whose verdicts are all required, default "ci". fleet-build requires "ci render-fresh": render-fresh
#                           (.forgejo/workflows/render-fresh.yml) is the staleness of the committed render, a workflow of its own so that fleet-render, which does NOT require it, can still
#                           render a commit whose only red is that staleness (rendering is what heals it). A secondary workflow with no status for the commit at all (it did
#                           not exist yet, or CI skipped the commit) counts as absent after FLEET_CI_GATE_NONE_GRACE seconds (default 180) once the primary one has passed.
# The forge token is read from FORGEJO_TOKEN_FILE (or CI_CREDENTIALS_DIR/forgejo-token) and handed to
# curl on stdin, never in argv.
#
# Cron: ci runs no checks on cron (its anchor step only), so the hourly reconciliation of main's tip
# waits for the verdict of that commit's PUSH run instead (a cron that starts while the push run's ci
# still runs would otherwise publish it unchecked). A tip that CI skips (`[CI SKIP]`, the render
# commits) has no run; the gate then checks its first parent, up to 20 commits back.

fleet_ci_gate_get() (
  # fleet_ci_gate_get <api path>: GET from the repository API, token on stdin
  gate_token_file=${FORGEJO_TOKEN_FILE:-${CI_CREDENTIALS_DIR:-$PWD/.ci-credentials}/forgejo-token}
  {
    if [ -r "$gate_token_file" ]; then
      printf 'header = "Authorization: token %s"\n' "$(cat "$gate_token_file")"
    fi
  } | curl -fsS --max-time 20 -K - "$gate_api/$1"
)

fleet_ci_gate_state() (
  # Prints the newest state of the gate context for $1 (this run when a URL pin is set): success,
  # pending, none, failure, error, ...
  gate_tmp=$(mktemp) || exit 1
  trap 'rm -f -- "$gate_tmp" "$gate_tmp.all"' EXIT
  : > "$gate_tmp.all"
  gate_page=1
  while [ "$gate_page" -le 20 ]; do
    fleet_ci_gate_get "statuses/$1?limit=50&page=$gate_page" > "$gate_tmp" || exit 1
    gate_count=$(jq 'length' "$gate_tmp") || exit 1
    cat "$gate_tmp" >> "$gate_tmp.all"
    [ "$gate_count" -ge 50 ] || break
    gate_page=$((gate_page + 1))
  done
  gate_res=$(jq -rs --arg c "$gate_context" --arg u "$gate_url" '
    [ .[][] | select(.context == $c and ($u == "" or ((.target_url // "") | contains($u)))) ]
    | if length == 0 then "none" else (max_by(.id) | .status) end' "$gate_tmp.all") || exit 1
  # The queue's batch verdict is a run of the same workflow DISPATCHED on the batch ref: a dispatched run posts no commit status and the landing is a
  # fast-forward, so that run is on exactly this sha. A green run of the workflow of the context ("<workflow> / <job> (<event>)" -> <workflow>.yml) on this very commit satisfies a gate
  # that has no success yet; it never overrides a failure, so a red push run still blocks. Publication then starts at the landing, not after main re-ran its ci.
  if [ "$gate_res" != success ] && [ "$gate_res" != failure ] && [ "$gate_res" != error ] && fleet_ci_gate_run_green "$1" "${gate_context%% / *}.yml"; then gate_res=success; fi
  printf '%s\n' "$gate_res"
)

fleet_ci_gate_run_green() (
  # fleet_ci_gate_run_green <sha> <workflow file>: success when an Actions run of that workflow on exactly <sha> is success (the Actions API, not statuses). Fails on anything else.
  case "$2" in *[!A-Za-z0-9._-]*|'') exit 1 ;; esac
  fleet_ci_gate_get "actions/runs?head_sha=$1&limit=50" | jq -e --arg w "$2" '[.workflow_runs[]? | select(.workflow_id == $w and .status == "success")] | length > 0' >/dev/null
)

fleet_ci_gate_skip_parent() (
  # Prints the first parent of $1 when CI skips $1 by its message; fails otherwise.
  fleet_ci_gate_get "git/commits/$1" | jq -er '
    select(.commit.message | test("\\[(ci skip|skip ci)\\]"; "i")) | .parents[0].sha
    | select(test("^[0-9a-f]{40}$"))'
)

fleet_ci_gate() {
  gate_sha=$1
  gate_event=${FLEET_CI_GATE_EVENT:-${CI_PIPELINE_EVENT:-}}
  case "$gate_event" in
    push|manual|cron) ;;
    *)
      echo "CI_GATE_SKIPPED event=${gate_event:-none}"
      return 0
      ;;
  esac
  case "$gate_sha" in
    ''|*[!0-9a-f]*)
      echo "ci gate: not a commit id: '$gate_sha'" >&2
      return 2
      ;;
  esac
  [ "${#gate_sha}" -eq 40 ] || {
    echo "ci gate: not a full commit id: $gate_sha" >&2
    return 2
  }
  if [ "$gate_event" = cron ]; then
    gate_context=${FLEET_CI_GATE_CONTEXT:-ci/crow/push/ci}
    gate_url=${FLEET_CI_GATE_URL-}
  else
    gate_context=${FLEET_CI_GATE_CONTEXT:-ci/crow/$gate_event/ci}
    if [ -n "${FLEET_CI_GATE_URL+set}" ]; then
      gate_url=$FLEET_CI_GATE_URL
    elif [ -n "${CI_PIPELINE_NUMBER:-}" ]; then
      gate_url="/pipeline/$CI_PIPELINE_NUMBER/"
    else
      gate_url=
    fi
  fi
  gate_api=${FLEET_CI_GATE_API:-}
  [ -n "$gate_api" ] || { echo "ci gate: FLEET_CI_GATE_API is required" >&2; return 2; }
  gate_timeout=${FLEET_CI_GATE_TIMEOUT:-2700}
  gate_interval=${FLEET_CI_GATE_INTERVAL:-15}
  gate_started=$(date +%s)
  gate_last=
  gate_checked=$gate_sha
  gate_hops=0
  while :; do
    gate_state=$(fleet_ci_gate_state "$gate_checked") || gate_state=unreadable
    if [ "$gate_state" = none ] && [ "$gate_event" = cron ] && [ "$gate_hops" -lt 20 ] \
      && gate_parent=$(fleet_ci_gate_skip_parent "$gate_checked"); then
      echo "ci gate: CI skips ${gate_checked}; checking its parent $gate_parent"
      gate_checked=$gate_parent
      gate_hops=$((gate_hops + 1))
      continue
    fi
    gate_waited=$(($(date +%s) - gate_started))
    case "$gate_state" in
      success)
        echo "CI_GATE_PASSED context=$gate_context sha=$gate_sha checked=$gate_checked waited=${gate_waited}s"
        return 0
        ;;
      pending|none|unreadable)
        if [ "$gate_state" = none ] && [ -n "${FLEET_CI_GATE_NONE_GRACE:-}" ] && [ "$gate_waited" -ge "$FLEET_CI_GATE_NONE_GRACE" ]; then
          echo "CI_GATE_ABSENT context=$gate_context sha=$gate_sha checked=$gate_checked: the workflow has no status for this commit; not required"
          return 0
        fi
        ;;
      *)
        echo "CI_GATE_FAILED context=$gate_context sha=$gate_sha checked=$gate_checked state=$gate_state: nothing is published" >&2
        return 1
        ;;
    esac
    if [ "$gate_state" != "$gate_last" ]; then
      echo "ci gate: $gate_context${gate_url:+ ($gate_url)} of $gate_checked is $gate_state; waiting"
      gate_last=$gate_state
    fi
    if [ "$gate_waited" -ge "$gate_timeout" ]; then
      echo "CI_GATE_TIMEOUT context=$gate_context sha=$gate_sha checked=$gate_checked state=$gate_state after ${gate_waited}s: nothing is published" >&2
      return 1
    fi
    sleep "$gate_interval"
  done
}

# fleet_ci_gate_workflow_context <workflow>: the status context of a workflow of the gate's event (cron reads the push run of the commit)
fleet_ci_gate_workflow_context() {
  gate_ctx_event=${FLEET_CI_GATE_EVENT:-${CI_PIPELINE_EVENT:-}}
  [ "$gate_ctx_event" = cron ] && gate_ctx_event=push
  # Forgejo Actions: FLEET_CI_GATE_CONTEXT_MAP="<workflow>=<status context>;<workflow>=..." names the context of each workflow (Actions post one per job:
  # "<workflow> / <job> (<event>)"; the verdict job of a workflow is the one that stands for it). A workflow without an entry keeps the default (pipeline) name.
  if [ -n "${FLEET_CI_GATE_CONTEXT_MAP:-}" ]; then
    gate_ctx_mapped=$(printf '%s\n' "$FLEET_CI_GATE_CONTEXT_MAP" | tr ';' '\n' | sed -n "s/^$1=//p" | head -n 1)
    if [ -n "$gate_ctx_mapped" ]; then
      printf '%s' "$gate_ctx_mapped"
      return 0
    fi
  fi
  printf 'ci/crow/%s/%s' "$gate_ctx_event" "$1"
}

# fleet_ci_gate_all <sha> [workflow ...]: every workflow of FLEET_CI_GATE_WORKFLOWS (default "ci") must have passed the commit. The first is waited for with the full timeout; the render workflow
# (FLEET_CI_GATE_RENDER_WORKFLOW, default render-fresh) only until the first has passed (its status is posted when it starts), and a status that never appears counts as absent
# (FLEET_CI_GATE_NONE_GRACE). Every other workflow (for example the history workflow: signatures, push range) is a verdict like the first: waited for in full, a missing status never passes.
fleet_ci_gate_all() {
  gate_all_sha=$1
  gate_all_first=1
  for gate_all_workflow in ${FLEET_CI_GATE_WORKFLOWS:-ci}; do
    if [ "$gate_all_first" = 1 ]; then
      gate_all_first=0
      FLEET_CI_GATE_CONTEXT=$(fleet_ci_gate_workflow_context "$gate_all_workflow") fleet_ci_gate "$gate_all_sha" || return $?
    elif [ "$gate_all_workflow" = "${FLEET_CI_GATE_RENDER_WORKFLOW:-render-fresh}" ]; then
      FLEET_CI_GATE_CONTEXT=$(fleet_ci_gate_workflow_context "$gate_all_workflow") \
        FLEET_CI_GATE_NONE_GRACE=${FLEET_CI_GATE_NONE_GRACE:-180} fleet_ci_gate "$gate_all_sha" || return $?
    else
      FLEET_CI_GATE_CONTEXT=$(fleet_ci_gate_workflow_context "$gate_all_workflow") fleet_ci_gate "$gate_all_sha" || return $?
    fi
  done
}

# fleet_ci_gate_extra <sha>: the further contexts a render requires beside its one context (FLEET_CI_GATE_CONTEXT): FLEET_CI_GATE_ALSO, contexts separated by ";", each waited for in full.
# Unset: nothing more is required (the old gate). fleet-render.sh calls it after fleet_ci_gate.
fleet_ci_gate_extra() {
  gate_extra_list=$(printf '%s' "${FLEET_CI_GATE_ALSO:-}" | tr ';' '\n')
  [ -n "$gate_extra_list" ] || return 0
  gate_extra_ifs=$IFS
  IFS='
'
  for gate_extra_context in $gate_extra_list; do
    IFS=$gate_extra_ifs
    FLEET_CI_GATE_CONTEXT=$gate_extra_context fleet_ci_gate "$1" || return $?
    IFS='
'
  done
  IFS=$gate_extra_ifs
}

# fleet_ci_gate_render_state <sha>: the state of the render workflow of this commit (FLEET_CI_GATE_RENDER_WORKFLOW, default render-fresh) (this run's pipeline when it has a number), waiting up to FLEET_RENDER_FRESH_WAIT seconds
# (default 300) while it is pending or has no status yet. Prints success, failure (or error), or absent (no status after the wait: the workflow did not run for this commit).
fleet_ci_gate_render_state() (
  gate_api=${FLEET_CI_GATE_API:-}
  [ -n "$gate_api" ] || { echo "ci gate: FLEET_CI_GATE_API is required" >&2; exit 2; }
  gate_context=$(fleet_ci_gate_workflow_context "${FLEET_CI_GATE_RENDER_WORKFLOW:-render-fresh}")
  gate_url=
  if [ -n "${FLEET_CI_GATE_URL+set}" ]; then gate_url=$FLEET_CI_GATE_URL
  elif [ "${FLEET_CI_GATE_EVENT:-${CI_PIPELINE_EVENT:-}}" != cron ] && [ -n "${CI_PIPELINE_NUMBER:-}" ]; then gate_url="/pipeline/$CI_PIPELINE_NUMBER/"
  fi
  render_wait=${FLEET_RENDER_FRESH_WAIT:-300}
  render_started=$(date +%s)
  while :; do
    render_state=$(fleet_ci_gate_state "$1") || render_state=unreadable
    case "$render_state" in
      success) echo success; exit 0 ;;
      pending|none|unreadable) ;;
      *) echo failure; exit 0 ;;
    esac
    if [ $(($(date +%s) - render_started)) -ge "$render_wait" ]; then
      case "$render_state" in none) echo absent ;; *) echo "$render_state" ;; esac
      exit 0
    fi
    sleep "${FLEET_CI_GATE_INTERVAL:-15}"
  done
)

# fleet_render_commit_skips_ci <sha>: success when the render commit may carry [CI SKIP] (the render-fresh verdict of its source commit is success, or the workflow did not run).
# When the render of that commit was STALE (failure, or no verdict in time) the commit is the healing one and must NOT skip CI: it gets its own ci, render-fresh and fleet-build.
fleet_render_commit_skips_ci() {
  case "$(fleet_ci_gate_render_state "$1")" in
    success|absent) return 0 ;;
    *) return 1 ;;
  esac
}

# ── the per-host release (stage 2) ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────
# fleet_ci_host_gate_setup <flake ref>: ci-verdict is the COMMON verdict (a host that does not evaluate does not make it red). Each host's own evaluation is the flake check
# host-eval-<name>; tools/checks-cached.sh answers per host (a pass is a presence query in the configured CI cache, otherwise the evaluation itself). When every host evaluates nothing changes. When some do not:
#   * the hosts of the `outside` group (the `outside` list of lib.hostChecks) need the FULL aggregate, so they are left out;
#   * the others (the local hosts) publish when they evaluate: NIXDEPLOY_HOSTS is set to them (unless the caller restricted the hosts already).
# Returns 1 when no host may publish. An unanswerable question (no summary: the evaluation itself failed) changes nothing: the plan evaluation fails the publication as before.
# FLEET_CI_HOST_GATE=0 switches it off; CHECKS_CACHED names the runner (tests).
fleet_ci_host_gate_setup() {
  [ "${FLEET_CI_HOST_GATE:-1}" = 1 ] || return 0
  [ -z "${NIXDEPLOY_HOSTS:-}" ] || return 0
  hg_info=$(nix eval --json "$1#lib.hostChecks" 2>/dev/null) || return 0
  hg_sum=$(mktemp) || return 0
  ${CHECKS_CACHED:-bash tools/checks-cached.sh} --set host-evals --summary "$hg_sum" >/dev/null 2>&1 || true
  if ! [ -s "$hg_sum" ]; then rm -f "$hg_sum"; return 0; fi
  hg_bad=$(jq -r '[.checks[] | select(.pass | not) | .name | ltrimstr("host-eval-")] | join(" ")' "$hg_sum")
  hg_ok=$(jq -r '[.checks[] | select(.pass) | .name | ltrimstr("host-eval-")] | join(" ")' "$hg_sum")
  rm -f "$hg_sum"
  [ -n "$hg_bad" ] || return 0
  hg_outside=$(printf '%s' "$hg_info" | jq -r '.outside | join(" ")')
  hg_pub=
  for hg_host in $hg_ok; do
    case " $hg_outside " in *" $hg_host "*) continue ;; esac
    hg_pub="$hg_pub $hg_host"
  done
  hg_pub=${hg_pub# }
  if [ -z "$hg_pub" ]; then
    echo "per-host release: [$hg_bad] do not evaluate and the outside hosts need every host to evaluate: nothing may publish" >&2
    return 1
  fi
  echo "per-host release: [$hg_bad] do not evaluate; the outside hosts ($hg_outside) wait for the full aggregate; publishing only [$hg_pub]"
  NIXDEPLOY_HOSTS=$hg_pub
  export NIXDEPLOY_HOSTS
  return 0
}

# fleet_ci_newer_green <sha>: prints the newest GREEN commit of main (every workflow of FLEET_CI_GATE_WORKFLOWS, default "ci render-fresh", succeeded) when it is newer than <sha> (or <sha> is out of
# the last 60 commits), and succeeds; fails (prints nothing) when <sha> is itself the newest green one, or the question cannot be answered. Coalescing to newer GREEN only: never to the head, so a head that
# is still being checked cannot starve the publication. The units queue on one checkout lock, so a unit that takes the lock late asks this before it builds anything. The context of each
# workflow is the one fleet_ci_gate_all reads (FLEET_CI_GATE_CONTEXT_MAP); a workflow <w> is the file <w>.yml.
fleet_ci_newer_green() (
  nv_sha=$1
  gate_api=${FLEET_CI_GATE_API:-}
  [ -n "$gate_api" ] || { echo "ci gate: FLEET_CI_GATE_API is required" >&2; exit 2; }
  nv_workflows=${FLEET_CI_GATE_WORKFLOWS:-ci render-fresh}
  # the old default: with no map the contexts are the two of the hand pair (the default pipeline names are no longer posted)
  [ -n "${FLEET_CI_GATE_CONTEXT_MAP:-}" ] || FLEET_CI_GATE_CONTEXT_MAP="ci=ci / ci-verdict (push);render-fresh=render-fresh / render-fresh (push)"
  FLEET_CI_GATE_EVENT=push
  nv_list=$(fleet_ci_gate_get "commits?sha=main&limit=60&stat=false&verification=false&files=false" | jq -r '.[].sha') || exit 1
  for nv_c in $nv_list; do
    [ "$nv_c" != "$nv_sha" ] || exit 1
    nv_st=$(fleet_ci_gate_get "statuses/$nv_c?limit=50") || continue
    nv_all=1
    for nv_w in $nv_workflows; do
      nv_state=$(printf '%s' "$nv_st" | jq -r --arg c "$(fleet_ci_gate_workflow_context "$nv_w")" '[.[] | select(.context == $c)] | sort_by(.id) | last | .status // "none"')
      # the batch verdict: a dispatched run posts no status
      if [ "$nv_state" = success ] || fleet_ci_gate_run_green "$nv_c" "$nv_w.yml"; then :; else nv_all=0; break; fi
    done
    if [ "$nv_all" = 1 ]; then
      printf '%s\n' "$nv_c"
      exit 0
    fi
  done
  exit 1
)
