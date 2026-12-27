# Every read over the network of this step goes through ccid_get: an HTTP answer 408, 429 or 5xx is tried again with a growing pause, up to 5 times, another 4xx never. OUR forge being away is not an answer: its hosts (the job's forge, CCID_FORGE_HOSTS, the fleet's forge_hosts) are waited for, without a total limit, when they say nothing or their edge says 502, 503 or 504 and /api/healthz gives no proper answer either; unless the caller has something else to go on (`ccid_fallback`). The last line names the address, never a header. `-q` first: curl reads no ~/.curlrc, a file every job of the runner can write.
exec 3>&2 # the waiting line goes here: a caller that silences the errors of one request must not silence a wait without end
ccid_host() { printf '%s' "$1" | sed -n -e 's#^https\{0,1\}://\([^/?#]*\).*#\1#p' | sed -e 's#.*@##' -e 's#:[0-9]*$##'; }
ccid_ours() { # <address>: whether it names our own forge
  ccid_h=$(ccid_host "$1")
  [ -n "$ccid_h" ] || return 1
  { ccid_host "${GITHUB_SERVER_URL:-}"; echo
    printf '%s\n' "${CCID_FORGE_HOSTS:-}" | tr -d ' ' | tr ',' '\n'
    printf '%s' "${chan:-}" | jq -r '.fleet.forge_hosts[]?' 2>/dev/null || true
    jq -r '.fleet.forge_hosts[]?' "${XDG_CACHE_HOME:-${HOME:-/tmp}/.cache}/ccid-channel/last-good.json" 2>/dev/null || true
  } | grep -xF -- "$ccid_h" >/dev/null
}
ccid_answers() { # <address>: whether its forge answers for itself
  ccid_version=$(curl -q --silent --fail --location --connect-timeout 30 --max-time 60 "$(printf '%s' "$1" | sed -e 's#^\([^/]*//[^/?#]*\).*#\1#' -e 's#//[^/]*@#//#')/api/healthz" </dev/null 2>/dev/null) || return 1
  case "$ccid_version" in *'"status"'*) return 0 ;; esac
  return 1
}
ccid_get() { # <output file> <address> [curl options]; a token in ccid_token goes to curl on stdin, never as an argument
  ccid_out=$1; ccid_url=$2; shift 2
  ccid_try=1
  ccid_waited=0
  ccid_shown=$(printf '%s' "$ccid_url" | sed -e 's/[?#].*//' -e 's#//[^/@]*@#//#')
  while :; do
    ccid_code=$(printf '%s' "${ccid_token:+Authorization: token $ccid_token}" | curl -q --silent --show-error --fail --location --connect-timeout 30 --speed-limit 1 --speed-time 60 --output "$ccid_out" --write-out '%{http_code}' --header @- "$@" "$ccid_url") && return 0
    ccid_rc=$?
    ccid_unanswered=
    # a server which will not continue a broken file (`--continue-at -`, only where a checksum follows): from the start
    case "$ccid_rc:$ccid_code" in
      33:*|*:416) [ "$ccid_try" -lt 5 ] || break; rm -f "$ccid_out"; ccid_try=$((ccid_try + 1)); continue ;;
    esac
    case "$ccid_code" in
      502|503|504) ccid_unanswered=1 ;;
      408|429|5??) ;;
      4??) break ;;
      *) case "$ccid_rc" in 6|7|18|28|35|52|55|56) ccid_unanswered=1 ;; esac ;;
    esac
    if [ -n "$ccid_unanswered" ] && [ -z "${ccid_fallback:-}" ] && ccid_ours "$ccid_url" && ! ccid_answers "$ccid_url"; then
      [ "$ccid_waited" -ge 30 ] || ccid_waited=$((ccid_waited + 1))
      echo "no answer from $ccid_shown (HTTP $ccid_code, curl exit $ccid_rc): waiting" >&3
      sleep $((ccid_waited * ${CCID_RETRY_PAUSE:-2}))
      continue
    fi
    [ "$ccid_try" -lt 5 ] || break
    sleep $((ccid_try * ${CCID_RETRY_PAUSE:-2}))
    ccid_try=$((ccid_try + 1))
  done
  echo "download of $ccid_shown failed after $ccid_try attempt(s): HTTP $ccid_code" >&2
  return 1
}
ccid_token_get() { # <token> <output file> <address> [curl options]
  ccid_token=$1; shift
  if ccid_get "$@"; then ccid_token=; else ccid_token=; return 1; fi
}
