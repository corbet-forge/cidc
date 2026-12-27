# Every read over the network of this step goes through ccid_get: an HTTP answer 408, 429 or 5xx is tried again with a growing pause, up to 5 times, another 4xx never. No answer at all (a silent or refused connection) is not an answer: it is waited for, without a total limit, unless the caller has something else to go on (`ccid_fallback`). The last line names the address, never a header. `-q` first: curl reads no ~/.curlrc, a file every job of the runner can write.
exec 3>&2 # the waiting line goes here: a caller that silences the errors of one request must not silence a wait without end
ccid_get() { # <output file> <address> [curl options]; a token in ccid_token goes to curl on stdin, never as an argument
  ccid_out=$1; ccid_url=$2; shift 2
  ccid_try=1
  ccid_waited=0
  ccid_shown=$(printf '%s' "$ccid_url" | sed -e 's/[?#].*//' -e 's#//[^/@]*@#//#')
  while :; do
    ccid_code=$(printf '%s' "${ccid_token:+Authorization: token $ccid_token}" | curl -q --silent --show-error --fail --location --connect-timeout 30 --speed-limit 1 --speed-time 60 --output "$ccid_out" --write-out '%{http_code}' --header @- "$@" "$ccid_url") && return 0
    ccid_rc=$?
    case "$ccid_code" in
      408|429|5??) ;;
      4??) break ;;
      *) case "$ccid_rc" in 6|7|18|28|35|52|55|56)
           if [ -z "${ccid_fallback:-}" ]; then
             [ "$ccid_waited" -ge 30 ] || ccid_waited=$((ccid_waited + 1))
             echo "no answer from $ccid_shown (curl exit $ccid_rc): waiting" >&3
             sleep $((ccid_waited * ${CCID_RETRY_PAUSE:-2}))
             continue
           fi ;;
         esac ;;
    esac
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
