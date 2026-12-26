# A token reaches git in the environment of that one command, never as an argument: every process of the machine can read arguments. The header is added to the configuration the environment already carries; curl and git do not send it on to another host.
ccid_authorized() { # <token> <command...>
  (
    ccid_n=${GIT_CONFIG_COUNT:-0}
    export "GIT_CONFIG_KEY_$ccid_n=http.extraHeader" "GIT_CONFIG_VALUE_$ccid_n=Authorization: token $1" "GIT_CONFIG_COUNT=$((ccid_n + 1))"
    shift
    "$@"
  )
}
