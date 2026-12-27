set -eu
# Upstream sync, step 3: runs only after the merge was clean and every check was green. Pushes the merge to the branch, gives the
# downstream the upstream's release tags on the first of its commits that contains them, and records each upstream release as a
# release of the downstream that carries no build of its own.
# Inputs: SYNC_SERVER, SYNC_REPOSITORY, SYNC_TOKEN, SYNC_UPSTREAM_URL, SYNC_BRANCH, and from step 1: SYNC_REPO, SYNC_MERGE, SYNC_PUSH.
say() { printf 'upstream-sync: %s\n' "$*" >&2; }
fail() { say "$*"; exit 1; }
cd "$SYNC_REPO"
gitauth() { ccid_authorized "$SYNC_TOKEN" git "$@"; }
direct() { GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_COUNT=0 "$@"; } # without the runner's route to a local copy that can lag
server=${SYNC_SERVER%/}
up_slug=${SYNC_UPSTREAM_URL#https://*/}
up_slug=${up_slug%.git}
down_api="$server/api/v1/repos/$SYNC_REPOSITORY"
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
# A token reaches git in the environment of that one command, never as an argument: every process of the machine can read arguments. The header is added to the configuration the environment already carries; curl and git do not send it on to another host.
ccid_authorized() { # <token> <command...>
  (
    ccid_n=${GIT_CONFIG_COUNT:-0}
    export "GIT_CONFIG_KEY_$ccid_n=http.extraHeader" "GIT_CONFIG_VALUE_$ccid_n=Authorization: token $1" "GIT_CONFIG_COUNT=$((ccid_n + 1))"
    shift
    "$@"
  )
}
ccid_read() { # <token or ""> url [curl options]: the body of a successful answer on stdout, whole or not at all
  read_token=$1; shift
  body_file=$(mktemp)
  if ccid_token_get "$read_token" "$body_file" "$@" --max-time 60; then cat "$body_file"; rm -f "$body_file"; else rm -f "$body_file"; return 1; fi
}
# A request that changes something is sent once: it may have arrived although no answer did.
send_once() { printf 'Authorization: token %s\n' "$SYNC_TOKEN" | curl -q --silent --show-error --location --connect-timeout 30 --max-time 60 --header @- "$@"; }
theirs() { # url: the upstream is another repository: anonymously first (a public upstream), then with the job token
  ccid_read "" "$1" 2>/dev/null || ccid_read "$SYNC_TOKEN" "$1"
}

# 1. The merge. A plain push: if the branch moved meanwhile the forge refuses and the run is red; the next sync merges again.
if [ "${SYNC_PUSH:-0}" = 1 ]; then
  gitauth push --quiet origin "$SYNC_MERGE:refs/heads/$SYNC_BRANCH" || fail "the push of $SYNC_MERGE to $SYNC_BRANCH was refused (the branch moved or the forge denies the job token)"
  say "pushed $SYNC_MERGE to $SYNC_BRANCH"
fi

# 2. Release tags. The tag of the upstream commit X goes on the first first-parent commit of the downstream branch that contains X.
chain=$(mktemp)
trap 'find "$chain" -delete' EXIT
git rev-list --first-parent --reverse "$SYNC_MERGE" > "$chain"
total=$(wc -l < "$chain")
first_containing() { # X: the oldest commit of the chain that contains X (binary search: containment never turns off along the chain)
  low=1; high=$total
  while [ "$low" -lt "$high" ]; do
    mid=$(( (low + high) / 2 ))
    candidate=$(sed -n "${mid}p" "$chain")
    if git merge-base --is-ancestor "$1" "$candidate"; then high=$mid; else low=$((mid + 1)); fi
  done
  sed -n "${low}p" "$chain"
}
git for-each-ref --format='%(refname:strip=2) %(objectname)' 'refs/upstream-tags/v*' | while read -r tag object; do
  printf '%s\n' "$tag" | grep -Eq '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$' || { say "$tag is not a release tag: skipped"; continue; }
  target=$(git rev-parse --verify --quiet "$object^{commit}") || { say "$tag has no commit: skipped"; continue; }
  if ! git merge-base --is-ancestor "$target" "$SYNC_MERGE"; then say "$tag is not part of the downstream yet: the sync that merges it will carry it"; continue; fi
  existing=$(direct gitauth ls-remote --tags origin "refs/tags/$tag" | cut -f1)
  if [ -n "$existing" ]; then say "$tag exists in the downstream ($existing): never replaced"
  else
    place=$(first_containing "$target")
    git tag "$tag" "$place" 2>/dev/null || true
    gitauth push --quiet origin "refs/tags/$tag:refs/tags/$tag" || fail "the push of the tag $tag was refused"
    say "tag $tag -> $place"
  fi
  # 3. The release of that tag: pointing at the upstream's assets, no build and no copy of its own.
  if ccid_token_get "$SYNC_TOKEN" /dev/null "$down_api/releases/tags/$tag" --max-time 60 2>/dev/null; then say "release $tag exists in the downstream"; continue; fi
  [ "$ccid_code" = 404 ] || fail "asking for the release $tag answered HTTP $ccid_code"
  release=$(theirs "$server/api/v1/repos/$up_slug/releases/tags/$tag" 2>/dev/null) || { say "the upstream has no release for $tag yet: a later sync carries it"; continue; }
  [ "$(printf '%s' "$release" | jq -r '.draft')" = false ] || { say "the upstream release $tag is still a draft"; continue; }
  version=${tag#v}
  body=$(printf '%s' "$release" | jq -r --arg tag "$tag" '
    "This release has no build of its own: the program is the upstream release " + $tag + ", published at " + .html_url + ".\n\nAssets of the upstream release:\n" +
    ((.assets // []) | map("- [" + .name + "](" + .browser_download_url + ")") | join("\n"))')
  payload=$(printf '%s' "$release" | jq -n --arg tag "$tag" --arg name "$version" --arg body "$body" --argjson pre "$(printf '%s' "$release" | jq '.prerelease')" \
    '{tag_name: $tag, name: $name, body: $body, draft: false, prerelease: $pre}')
  request=$(mktemp) # standard input carries the header
  printf '%s' "$payload" > "$request"
  code=$(send_once -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' --data-binary @"$request" "$down_api/releases") || code="$code (no answer)"
  rm -f "$request"
  [ "$code" = 201 ] || fail "creating the release $tag answered HTTP $code"
  say "release $tag created (notes point to the upstream assets)"
done
