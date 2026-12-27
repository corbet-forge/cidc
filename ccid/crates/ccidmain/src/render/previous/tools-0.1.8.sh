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
# Every read over the network of this step goes through ccid_get: a failure is tried again with a growing pause, except an HTTP answer 4xx other than 408 and 429, and the last line names the address, never a header. `-q` first: curl reads no ~/.curlrc, a file every job of the runner can write.
ccid_get() { # <output file> <address> [curl options]; a token in ccid_token goes to curl on stdin, never as an argument
  ccid_out=$1; ccid_url=$2; shift 2
  ccid_try=1
  while :; do
    ccid_code=$(printf '%s' "${ccid_token:+Authorization: token $ccid_token}" | curl -q --silent --show-error --fail --location --connect-timeout 30 --output "$ccid_out" --write-out '%{http_code}' --header @- "$@" "$ccid_url") && return 0
    case "$ccid_code" in 408|429) ;; 4??) break ;; esac
    [ "$ccid_try" -lt 5 ] || break
    sleep $((ccid_try * ${CCID_RETRY_PAUSE:-2}))
    ccid_try=$((ccid_try + 1))
  done
  echo "download of $(printf '%s' "$ccid_url" | sed -e 's/[?#].*//' -e 's#//[^/@]*@#//#') failed after $ccid_try attempt(s): HTTP $ccid_code" >&2
  return 1
}
ccid_token_get() { # <token> <output file> <address> [curl options]
  ccid_token=$1; shift
  if ccid_get "$@"; then ccid_token=; else ccid_token=; return 1; fi
}
channel_url="${CIDR_CHANNEL_URL:-${CCID_CHANNEL_URL:-}}"
if [ -n "$channel_url" ]; then
  answer=$(mktemp "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ccid-channel.XXXXXX")
  if ccid_token_get "$CCID_FORGE_TOKEN" "$answer" "$channel_url" --max-time 30; then chan=$(cat "$answer"); fi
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
      sha256=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg s "$triple" '(.classes[$c] // .default) | if $s == "aarch64-unknown-linux-musl" then .systems[$s] else .sha256 end')
    else
      revision=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg t "$name" '(.tools[$t].classes[$c] // .tools[$t].default // {}).revision // empty')
      sha256=$(printf '%s' "$chan" | jq -r --arg c "$class" --arg t "$name" --arg s "$triple" '(.tools[$t].classes[$c] // .tools[$t].default // {}) | if $s == "aarch64-unknown-linux-musl" then .systems[$s] // empty else .sha256 // empty end')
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
