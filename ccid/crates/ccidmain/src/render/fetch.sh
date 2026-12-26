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
