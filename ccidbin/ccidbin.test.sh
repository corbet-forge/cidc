#!/usr/bin/env bash
# ccidbin.test.sh: ccidbin/ccidbin finds a released ccid by the channel's digest (file:// stands in for the forge; no network).
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d); trap 'rm -rf -- "$work"' EXIT
# no ccid of this machine may answer: drop every PATH entry that holds one
PATH=$(tr : '\n' <<< "$PATH" | while IFS= read -r d; do [ -x "$d/ccid" ] || printf '%s\n' "$d"; done | paste -sd: -)
unset CCID_BIN CCID_TOOL_ROOT
export CCID_FORGE_TOKEN=token-not-for-argv   # a token, so no git credential helper is asked (file:// ignores the header)
export XDG_CACHE_HOME=$work/cache HOME=$work/home GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
mkdir -p "$HOME"
triple=$(uname -m)-unknown-linux-gnu
rev=1111111111111111111111111111111111111111
mkdir -p "$work/pkg/$rev"; printf '#!/bin/sh\necho fake-ccid\n' > "$work/pkg/$rev/ccid-$triple"
sha=$(sha256sum < "$work/pkg/$rev/ccid-$triple" | cut -d' ' -f1)
printf '{"default":{"revision":"%s","sha256":"%s"}}' "$rev" "$sha" > "$work/channel.json"
export CCID_CHANNEL_URL=file://$work/channel.json CCID_TOOL_URL=file://$work/pkg
fail() { echo "FAIL: $*"; exit 1; }
# curl behind a recorder: what it is given as arguments is seen by every process of a machine
mkdir "$work/bin"; real_curl=$(command -v curl)
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >> "%s"\nexec "%s" "$@"\n' "$work/curl.args" "$real_curl" > "$work/bin/curl"; chmod 755 "$work/bin/curl"
PATH=$work/bin:$PATH
# 1: download by digest into the cache, the path runs
p=$(bash "$here/ccidbin") || fail "no ccid provisioned"
[ "$p" = "$XDG_CACHE_HOME/ccid-channel/$rev/ccid" ] && [ "$("$p")" = fake-ccid ] || fail "wrong tool: $p"
# 2: a tampered cache copy is replaced by the verified download
printf '#!/bin/sh\necho planted\n' > "$p"
p=$(bash "$here/ccidbin") && [ "$("$p")" = fake-ccid ] || fail "tampered cache copy was used"
# 3: the runner's tool root wins when it holds the release with the right digest; a wrong one there is ignored
mkdir -p "$work/root/ccid/$rev/$triple"; cp "$work/pkg/$rev/ccid-$triple" "$work/root/ccid/$rev/$triple/ccid"; chmod 755 "$work/root/ccid/$rev/$triple/ccid"
[ "$(CCID_TOOL_ROOT=$work/root bash "$here/ccidbin")" = "$work/root/ccid/$rev/$triple/ccid" ] || fail "tool root not used"
printf '#!/bin/sh\necho planted\n' > "$work/root/ccid/$rev/$triple/ccid"
[ "$(CCID_TOOL_ROOT=$work/root bash "$here/ccidbin")" = "$XDG_CACHE_HOME/ccid-channel/$rev/ccid" ] || fail "a wrong tool-root binary was used"
# 4: a release whose bytes do not match the channel is refused
rm -f -- "$XDG_CACHE_HOME/ccid-channel/$rev/ccid"; echo tampered >> "$work/pkg/$rev/ccid-$triple"
if bash "$here/ccidbin" 2> /dev/null; then fail "a release with the wrong digest was accepted"; fi
[ ! -e "$XDG_CACHE_HOME/ccid-channel/$rev/ccid" ] || fail "the wrong download was kept"
# 5: channel unreachable: the last known channel is used (the release itself is still verified)
printf '#!/bin/sh\necho fake-ccid\n' > "$work/pkg/$rev/ccid-$triple"
p=$(CCID_CHANNEL_URL=file://$work/missing.json bash "$here/ccidbin" 2> /dev/null) && [ "$("$p")" = fake-ccid ] || fail "last known channel not used"
# 6: no channel at all: exit 1
rm -f -- "$XDG_CACHE_HOME/ccid-channel/last-good.json"
if CCID_CHANNEL_URL=file://$work/missing.json bash "$here/ccidbin" 2> /dev/null; then fail "succeeded without a channel"; fi
# 7: CCID_BIN wins over everything
[ "$(CCID_BIN=/bin/sh bash "$here/ccidbin")" = /bin/sh ] || fail "CCID_BIN ignored"
# no forge and no URLs: said, not guessed (curl is shut, so a guess cannot leave the machine)
mkdir "$work/shut"; printf '#!/bin/sh\nexit 7\n' > "$work/shut/curl"; chmod 755 "$work/shut/curl"
out=$(env -u CCID_CHANNEL_URL -u CCID_TOOL_URL -u CCIDBIN_FORGE PATH="$work/shut:$PATH" XDG_CACHE_HOME="$work/c1" bash "$here/ccidbin" 2>&1) && fail "ran without being told a forge"
grep -q CCIDBIN_FORGE <<< "$out" || fail "the refusal does not say what to set: $out"
# the forge alone is enough
env -u CCID_CHANNEL_URL -u CCID_TOOL_URL CCIDBIN_FORGE="file://$work/nowhere" XDG_CACHE_HOME="$work/c2" bash "$here/ccidbin" > "$work/o" 2>&1 && fail "found a release where there is none"
grep -q 'cannot fetch the ccid channel' "$work/o" || fail "CCIDBIN_FORGE alone was not used: $(cat "$work/o")"
# 8: the defaults name the corbet-forge organisation, not the retired one
grep -q 'corbet-forge/cidc/raw/branch/main/ccid/channel.json' "$here/ccidbin" || fail "default channel URL does not use corbet-forge"
grep -q 'corbet-forge/generic/ccid' "$here/ccidbin" || fail "default tool URL does not use corbet-forge"
if grep -q 'corbet-cid' "$here/ccidbin"; then fail "retired corbet-cid slug still in ccidbin"; fi
# 9: the token never is an argument
[ -s "$work/curl.args" ] || fail "the recorder saw no curl"
if grep -q token-not-for-argv "$work/curl.args"; then fail "the token was given to curl as an argument"; fi
# 10: another system. A stand-in uname says aarch64: the digest comes from `systems`, and a row without one is refused by
# the system's name, never filled in with the x86_64 digest
mkdir "$work/arm"; printf '#!/bin/sh\n[ "$1" = -m ] && echo aarch64 || echo Linux\n' > "$work/arm/uname"; chmod 755 "$work/arm/uname"
arm=aarch64-unknown-linux-musl
printf '#!/bin/sh\necho fake-arm\n' > "$work/pkg/$rev/ccid-$arm"
armsha=$(sha256sum < "$work/pkg/$rev/ccid-$arm" | cut -d' ' -f1)
printf '{"default":{"revision":"%s","sha256":"%s","systems":{"%s":"%s"}}}' "$rev" "$sha" "$arm" "$armsha" > "$work/channel.json"
p=$(PATH=$work/arm:$PATH XDG_CACHE_HOME="$work/c3" bash "$here/ccidbin") && [ "$("$p")" = fake-arm ] || fail "no aarch64 ccid from systems"
printf '{"default":{"revision":"%s","sha256":"%s"}}' "$rev" "$sha" > "$work/channel.json"
PATH=$work/arm:$PATH XDG_CACHE_HOME="$work/c4" bash "$here/ccidbin" > "$work/o" 2>&1 && fail "ran on aarch64 without a digest for it"
grep -q "for the system $arm" "$work/o" || fail "the refusal does not name the system: $(cat "$work/o")"
echo "ccidbin: all cases pass"
