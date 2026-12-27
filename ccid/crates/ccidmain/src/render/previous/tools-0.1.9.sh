set -eu
# Our tools are chosen centrally, as the check shim chooses ccid (CCID_CHANNEL_URL, CCID_TOOL_ROOT): `ccid` is the channel's own release, every other tool a member (`tools.<name>`).
# A tool is fetched by the digest the channel names and checked on EVERY run. CIDR_* and CIDD_* names win over the CCID_* ones (read for one release cycle more).
triple="${CCID_TOOL_TRIPLE:-$(uname -m)-unknown-linux-gnu}"
# The aarch64 Linux releases are static musl binaries, and the channel names their digests under `systems`, never in `sha256`.
[ "$triple" != aarch64-unknown-linux-gnu ] || triple=aarch64-unknown-linux-musl
class='CCID_CLASS'
# The sha256 of a file, with the tool the runner has: GNU sha256sum, or shasum on a BSD userland. An unreadable file gives an empty answer, which equals no digest.
sha256_of() { if command -v sha256sum >/dev/null 2>&1; then sha256sum 2>/dev/null <"$1"; else shasum -a 256 2>/dev/null <"$1"; fi | cut -d' ' -f1; }
state="${XDG_CACHE_HOME:-${HOME:-/tmp}/.cache}/ccid-channel"
mkdir -p "$state" 2>/dev/null || true
chan=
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
channel_url="${CIDR_CHANNEL_URL:-${CCID_CHANNEL_URL:-}}"
if [ -n "$channel_url" ]; then
  answer=$(mktemp "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ccid-channel.XXXXXX")
  # With a channel seen before, or a release named by the runner, a silent forge is not waited for.
  if [ -r "$state/last-good.json" ] || [ -n "${CCID_TOOL_REVISION:-}" ]; then ccid_fallback=1; fi
  if ccid_token_get "$CCID_FORGE_TOKEN" "$answer" "$channel_url" --max-time 30; then chan=$(cat "$answer"); fi
  ccid_fallback=
  rm -f "$answer"
  if [ -n "$chan" ] && part=$(mktemp "$state/last-good.json.XXXXXX" 2>/dev/null); then if printf '%s' "$chan" > "$part" 2>/dev/null; then mv -f "$part" "$state/last-good.json" 2>/dev/null || rm -f "$part" || true; else rm -f "$part" || true; fi; fi
fi
# A forge that does not answer must not stop a job: the last channel this runner saw is used.
if [ -z "$chan" ] && [ -r "$state/last-good.json" ]; then chan=$(cat "$state/last-good.json"); echo "ccid channel: using the last known channel file" >&2; fi
if [ -n "$chan" ]; then
  channel_file="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ccid-channel.json"
  printf '%s' "$chan" > "$channel_file"
  echo "CIDR_CHANNEL_FILE=$channel_file" >> "${GITHUB_ENV:-/dev/null}"
fi
fetch_tool() {
  name=$1
  case "$name" in
    ccid) root="${CCID_TOOL_ROOT:-}"; base="${CCID_TOOL_URL:-}"; pinned_revision="${CCID_TOOL_REVISION:-}"; pinned_sha="${CCID_TOOL_SHA256:-}" ;;
    cidr) root="${CIDR_TOOL_ROOT:-${CCID_TOOL_ROOT:-}}"; base="${CIDR_TOOL_URL:-}"; pinned_revision="${CIDR_TOOL_REVISION:-}"; pinned_sha="${CIDR_TOOL_SHA256:-}" ;;
    cidd) root="${CIDD_TOOL_ROOT:-${CCID_TOOL_ROOT:-}}"; base="${CIDD_TOOL_URL:-}"; pinned_revision="${CIDD_TOOL_REVISION:-}"; pinned_sha="${CIDD_TOOL_SHA256:-}" ;;
    *) echo "unknown tool $name" >&2; exit 2 ;;
  esac
  [ -n "$root" ] || { echo "the runner must provide the tool root (CCID_TOOL_ROOT)" >&2; exit 2; }
  if [ -n "$chan" ]; then
    if [ "$name" = ccid ]; then
      revision=$(printf '%s' "$chan" | jq -r --arg c "$class" '(.classes[$c] // .default).revision')
      sha256=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg s "$triple" '(.classes[$c] // .default) | if ($s | startswith("aarch64-")) then .systems[$s] else .sha256 end')
    else
      revision=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg t "$name" '(.tools[$t].classes[$c] // .tools[$t].default // {}).revision // empty')
      sha256=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg t "$name" --arg s "$triple" '(.tools[$t].classes[$c] // .tools[$t].default // {}) | if ($s | startswith("aarch64-")) then .systems[$s] // empty else .sha256 // empty end')
    fi
  else
    revision=$pinned_revision; sha256=$pinned_sha
  fi
  { [ -n "$revision" ] && [ "$revision" != null ]; } || { echo "no $name release is selected (channel unreachable or without a $name entry, and no pinned revision)" >&2; exit 2; }
  { [ -n "$sha256" ] && [ "$sha256" != null ]; } || { echo "the channel names no sha256 for $name $revision on the system $triple: refusing to run an unverified binary" >&2; exit 2; }
  tool="$root/$name/$revision/$triple/$name"
  # A cached copy whose digest has moved on (the release re-published under the same revision) is fetched again, not fatal: the download is verified as usual and renamed over it atomically below, so a fresh mismatch still refuses. Without a package base the check further down refuses it as before.
  if [ ! -x "$tool" ] || { [ "$(sha256_of "$tool")" != "$sha256" ] && [ -n "$base" ]; }; then
    # Not provisioned: fetch by hash into the tool root, or into the runner's own cache when the root is read-only.
    mkdir -p "$root/$name/$revision/$triple" 2>/dev/null && [ -w "$root/$name/$revision/$triple" ] || tool="$state/tools/$name/$revision/$triple/$name"
    tool_dir=$(dirname "$tool"); mkdir -p "$tool_dir"
    if [ ! -x "$tool" ] || { [ "$(sha256_of "$tool")" != "$sha256" ] && [ -n "$base" ]; }; then
      [ -n "$base" ] || { echo "$name $revision is not provisioned and the runner names no package base to fetch it from" >&2; exit 2; }
      # mv -f below replaces even a 0555 stale copy atomically; removing it first would open a window where a concurrent job fails its digest check.
      part=$(mktemp "$tool.XXXXXX")
      ccid_get "$part" "$base/$revision/$name-$triple"
      [ "$(sha256_of "$part")" = "$sha256" ] || { rm -f "$part"; echo "$name $revision from $base does not match sha256 $sha256" >&2; exit 2; }
      chmod 0555 "$part"
      mv -f "$part" "$tool"
    fi
  fi
  # Checked on EVERY run: a copy in the runner's own cache is a file other jobs can rewrite.
  [ "$(sha256_of "$tool")" = "$sha256" ] || { echo "$name at $tool does not match sha256 $sha256 of the channel entry for $revision: refusing to run it" >&2; exit 2; }
  upper=$(printf '%s' "$name" | tr 'a-z' 'A-Z')
  echo "${upper}_BIN=$tool" >> "${GITHUB_ENV:-/dev/null}"
  echo "$name $revision" >&2
}
for tool_name in CCID_TOOLS; do fetch_tool "$tool_name"; done
