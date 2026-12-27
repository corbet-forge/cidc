set -eu
# Upstream sync, step 1: merge one upstream commit into the downstream's default branch, locally. Nothing is pushed here.
# Inputs (workflow environment): SYNC_SERVER, SYNC_REPOSITORY, SYNC_TOKEN, SYNC_UPSTREAM_COMMIT, SYNC_UPSTREAM_URL,
# SYNC_UPSTREAM_BRANCH, SYNC_BRANCH. Optional runner settings: CCID_SOURCE_ROOT (stable work directory), CCID_LFS_STORAGE.
# Result, in the file named by GITHUB_ENV: SYNC_REPO (the work tree, which holds the history), SYNC_WORK (a shallow export of the merge, the
# checks run on it), SYNC_MERGE (the commit to publish), SYNC_CHECK=1 when the merge changed the branch and must be checked, SYNC_PUSH=1
# when it must be pushed.
env_out="${GITHUB_ENV:-/dev/null}"
say() { printf 'upstream-sync: %s\n' "$*" >&2; }
fail() { say "$*"; exit 1; }
case "$SYNC_UPSTREAM_COMMIT" in
  *[!0-9a-f]*|"") fail "upstream_commit is not a commit id" ;;
esac
[ "${#SYNC_UPSTREAM_COMMIT}" -eq 40 ] || fail "upstream_commit is not a full commit id"
commit=$SYNC_UPSTREAM_COMMIT
case "$SYNC_UPSTREAM_URL" in https://*/*/*.git) ;; *) fail "the declared upstream url is not an https clone url" ;; esac
# The declared url identifies the upstream; it is read from the forge that runs the job (jobs have no route to a public host).
up_slug=${SYNC_UPSTREAM_URL#https://*/}
up_slug=${up_slug%.git}
served="${SYNC_SERVER%/}/$up_slug.git"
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
api() { # url: from the repository this job runs for (the job token reaches this repository only)
  ccid_read "$SYNC_TOKEN" "$1"
}
up_api() { # url: the same for the upstream, which is another repository: anonymously first (a public upstream), then with the job token
  ccid_read "" "$1" 2>/dev/null || ccid_read "$SYNC_TOKEN" "$1"
}

# 1. Only a commit whose own CI run is green may travel. The question goes to the forge that hosts the upstream.
runs=$(up_api "${SYNC_SERVER%/}/api/v1/repos/$up_slug/actions/runs?head_sha=$commit&workflow_id=ci.yml&status=success&limit=1") \
  || fail "cannot read the upstream CI runs of $commit"
[ "$(printf '%s' "$runs" | jq -r '(.total_count // (.workflow_runs | length) // 0)')" -ge 1 ] \
  || fail "the upstream commit $commit has no successful ci run: nothing is merged"

# 2. The work tree: stable per repository when the runner names a root (history and LFS objects stay), else disposable.
if [ -n "${CCID_SOURCE_ROOT:-}" ]; then
  work="$CCID_SOURCE_ROOT/$SYNC_REPOSITORY/upstream-sync"
else
  work="$(mktemp -d)/upstream-sync"
fi
mkdir -p "$work"
cd "$work"
[ -d .git ] || git init --quiet .
git remote remove origin 2>/dev/null || true
git remote remove upstream 2>/dev/null || true
git remote add origin "${SYNC_SERVER%/}/$SYNC_REPOSITORY.git"
git remote add upstream "$served"
git config advice.detachedHead false
git config gc.auto 0
gitauth() { ccid_authorized "$SYNC_TOKEN" git "$@"; }

# The runner may route a fetch to a local copy of the repository (its own git configuration). That copy can lag a push by seconds, or not
# have a new repository yet: every fetch goes through that route once, and what it did not bring is asked of the forge itself.
tip=$(api "${SYNC_SERVER%/}/api/v1/repos/$SYNC_REPOSITORY/branches/$SYNC_BRANCH" | jq -r '.commit.id') \
  || fail "cannot read the branch $SYNC_BRANCH"
case "$tip" in *[!0-9a-f]*|"") fail "the forge did not name the tip of $SYNC_BRANCH" ;; esac
fetch_origin() { gitauth fetch --quiet --force --no-tags origin "+refs/heads/$SYNC_BRANCH:refs/remotes/origin/$SYNC_BRANCH"; }
have_tip() { git cat-file -e "$tip^{commit}" 2>/dev/null; }
direct() { GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_COUNT=0 "$@"; } # without the runner's route to a local copy
if ! { fetch_origin 2>/dev/null && have_tip; }; then
  say "the local copy lacks $tip: asking the forge itself"
  if ! { direct fetch_origin && have_tip; }; then fail "cannot fetch $tip"; fi
fi
git update-ref "refs/remotes/origin/$SYNC_BRANCH" "$tip"

# The upstream is public or readable by the job; its branch and its release tags travel, nothing else.
fetch_upstream() { git fetch --quiet --force --no-tags upstream "+refs/heads/$SYNC_UPSTREAM_BRANCH:refs/remotes/upstream/$SYNC_UPSTREAM_BRANCH" "+refs/tags/v*:refs/upstream-tags/v*"; }
have_commit() { git cat-file -e "$commit^{commit}" 2>/dev/null; }
if ! { fetch_upstream 2>/dev/null && have_commit; }; then
  say "the local copy lacks the upstream: asking the forge itself"
  if ! direct fetch_upstream 2>/dev/null && ! direct ccid_authorized "$SYNC_TOKEN" fetch_upstream; then fail "cannot fetch the upstream"; fi
fi
git cat-file -e "$commit^{commit}" 2>/dev/null || fail "the upstream does not have $commit"
git merge-base --is-ancestor "$commit" "refs/remotes/upstream/$SYNC_UPSTREAM_BRANCH" \
  || fail "$commit is not on the history of upstream/$SYNC_UPSTREAM_BRANCH"

# 3. Merge. A superseded or repeated event finds the commit already contained and changes nothing.
git checkout --quiet --force --detach "$tip"
git clean --quiet -ffdx
{
  echo "SYNC_REPO=$work"
  echo "SYNC_TIP=$tip"
} >> "$env_out"
if git merge-base --is-ancestor "$commit" "$tip"; then
  say "$commit is already part of $SYNC_BRANCH: no merge"
  { echo "SYNC_MERGE=$tip"; echo "SYNC_CHECK=0"; echo "SYNC_PUSH=0"; } >> "$env_out"
  exit 0
fi
# A machine merge commit stays unsigned (the runner holds no signing key) and carries a trailer in its last paragraph that names the
# automation and the upstream commit it merged (operating model R54).
name=$(git log -1 --format=%an "$tip"); email=$(git log -1 --format=%ae "$tip")
# Rendered files (the job adapters, the sync workflow, the inventory) are the OUTPUT of each repository's own manifest: the upstream's copy never
# belongs to a merge. Every path that carries ccid's generated header on either side keeps THIS branch's version (or stays absent); the merge
# is made without committing, so a conflict in such a file is resolved here and does not stop the sync.
is_rendered_path() { case "$1" in .forgejo/workflows/*.yml|.forgejo/workflows/*.yaml|.ci/jobs.json) return 0 ;; esac; return 1; }
has_render_header() { # REV PATH: the file at REV starts with the generated-by-ccid-render marker (or is the inventory ccid renders)
  git show "$1:$2" 2>/dev/null | head -n 3 | grep -q -e '^# Generated by ccid render' -e '"generator": *"ccid render'
}
git_merge() { GIT_LFS_SKIP_SMUDGE=1 git -c "user.name=$name" -c "user.email=$email" -c commit.gpgsign=false "$@"; }
git_merge merge --no-commit --no-ff "$commit" >/dev/null 2>&1 || true
for path in $(git -c core.quotepath=false diff --name-only "$tip" "$commit"; git diff --name-only --diff-filter=U); do
  is_rendered_path "$path" || continue
  if has_render_header "$tip" "$path" || has_render_header "$commit" "$path"; then
    if git cat-file -e "$tip:$path" 2>/dev/null; then git checkout --quiet "$tip" -- "$path"; else git rm --quiet --force --cached -- "$path" 2>/dev/null || true; rm -f -- "$path"; fi
  fi
done
if [ -n "$(git diff --name-only --diff-filter=U)" ]; then
  conflicts=$(git diff --name-only --diff-filter=U | head -40 | tr '\n' ' ')
  git merge --abort 2>/dev/null || true
  fail "the merge conflicts (${conflicts:-no file list}): nothing is pushed, resolve it by hand"
fi
if ! git_merge commit --quiet --no-edit -m "Merge upstream $SYNC_UPSTREAM_BRANCH at $(git rev-parse --short=12 "$commit")" \
    -m "Upstream-Sync: $up_slug@$commit" >/dev/null 2>&1; then
  git merge --abort 2>/dev/null || true
  fail "the merge could not be committed: nothing is pushed"
fi
merge=$(git rev-parse HEAD)
say "merged $commit into $SYNC_BRANCH: $merge"

# 3b. Ownership, asked of git alone (not of any program in the merged tree, which could vouch for itself): outside the paths the
# downstream declares as its own, the merge must equal the upstream commit exactly. A path git has to quote is refused.
# --no-renames: with rename detection git lists a moved file by its NEW path only, so an upstream file deleted from outside the
# downstream's paths and re-added byte for byte inside them would show only the owned side. Both sides must be listed.
policy=$(git show "$tip:ccvl-downstream.json" 2>/dev/null) || fail "ccvl-downstream.json is missing on $SYNC_BRANCH: nothing is merged"
# The rendered files are exempt only where the merge holds exactly this branch's own bytes (or neither has the file) and a generated header
# marks them: git alone decides, the same as for the declared paths.
kept=$(git -c core.quotepath=false diff --no-renames --name-only "$commit" "$merge" | while IFS= read -r path; do
  is_rendered_path "$path" || continue
  [ "$(git rev-parse -q --verify "$merge:$path" 2>/dev/null || echo none)" = "$(git rev-parse -q --verify "$tip:$path" 2>/dev/null || echo none)" ] || continue
  if has_render_header "$tip" "$path" || has_render_header "$commit" "$path"; then printf '%s\n' "$path"; fi
done | jq -Rsc 'split("\n") | map(select(length > 0))')
stray=$(git -c core.quotepath=false diff --no-renames --name-only "$commit" "$merge" | jq -Rrs --argjson policy "$policy" --argjson kept "$kept" '
  (($policy.allowed_paths // []) + $kept) as $allowed
  | split("\n") | map(select(length > 0))
  | map(select(. as $path | ($allowed | any(. as $entry | if ($entry | endswith("/")) then ($path | startswith($entry)) else ($path == $entry) end)) | not))
  | join(" ")') || fail "cannot read the ownership policy of $SYNC_BRANCH"
if [ -n "$stray" ]; then
  git reset --quiet --hard "$tip"
  fail "paths outside the downstream's own, nothing is pushed: $stray"
fi

# 4. What the checks see is the layout of every other job: a shallow checkout of the one commit, detached. Real files, not Git LFS pointers:
# the objects come from the shared store, the upstream's, then this repository's.
export_dir="$work-check"
if [ -d "$export_dir" ]; then find "$export_dir" -delete; fi
mkdir -p "$export_dir"
if git show "$merge:.gitattributes" 2>/dev/null | grep -q 'filter=lfs'; then
  lfs_store="${CCID_LFS_STORAGE:-$work/.git/lfs}"
  mkdir -p "$lfs_store"
  git lfs install --local --skip-smudge >/dev/null
  git config lfs.storage "$lfs_store"
  ( [ -z "${CCID_LFS_STORAGE:-}" ] || umask 002; git lfs fetch "$served" "$commit" >/dev/null 2>&1 || true )
fi
# The merge exists only here, so the export's history is completed from this work tree (a branch names the merge for that): the
# checks that complete a shallow checkout from `origin` (the private check does) then find both parents.
git branch -f ccid-sync "$merge"
git -C "$export_dir" init --quiet .
git -C "$export_dir" remote add origin "${SYNC_SERVER%/}/$SYNC_REPOSITORY.git"
git -C "$export_dir" fetch --quiet --depth 1 "file://$work" "$merge"
GIT_LFS_SKIP_SMUDGE=1 git -C "$export_dir" checkout --quiet --force --detach FETCH_HEAD
if git -C "$export_dir" show "FETCH_HEAD:.gitattributes" 2>/dev/null | grep -q 'filter=lfs'; then
  git -C "$export_dir" lfs install --local --skip-smudge >/dev/null
  git -C "$export_dir" config lfs.storage "$lfs_store"
  # The helper runs in git's shell: $CCID_LFS_TOKEN must stay unexpanded here.
  # shellcheck disable=SC2016
  helper='!f() { echo username=x-access-token; echo "password=$CCID_LFS_TOKEN"; }; f'
  ( [ -z "${CCID_LFS_STORAGE:-}" ] || umask 002
    CCID_LFS_TOKEN=$SYNC_TOKEN git -C "$export_dir" -c "credential.helper=$helper" lfs pull origin ) \
    || fail "cannot materialise the Git LFS files of $merge"
fi
git -C "$export_dir" remote set-url origin "file://$work"
{ echo "SYNC_WORK=$export_dir"; echo "SYNC_MERGE=$merge"; echo "SYNC_CHECK=1"; echo "SYNC_PUSH=1"; } >> "$env_out"
