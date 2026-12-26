# ccidbin

`ccidbin` prints the path of a released `ccid`, one line, and exits `1` with the
reason on stderr when none can be had. Nothing is built. It locates the
channel-selected release and verifies its SHA-256 against the channel entry on
every invocation, including a cached or tool-root copy, before printing its path.

Order: `CCID_BIN`, a `ccid` on `PATH`, then the release the `ccid` channel
selects for this platform:

- the runner's tool root (`CCID_TOOL_ROOT/ccid/<revision>/<triple>/ccid`) when it
  holds that release;
- else a download by digest into
  `${XDG_CACHE_HOME:-~/.cache}/ccid-channel/<revision>/ccid`.

A channel that cannot be fetched falls back to the last copy this user saw
(`last-good.json`, written atomically); the release itself is still verified.

## Usage

```bash
ccid_path=$(CCIDBIN_FORGE=https://forge.example.org bash ccidbin/ccidbin)
"$ccid_path" render --repo .
```

On x86_64 the channel row's `sha256` names the binary; on aarch64 the binary is `ccid-aarch64-unknown-linux-musl` and its digest is the row's `systems` entry of that name. A row without it is refused.

## Environment variables

| Variable | Meaning |
|---|---|
| `CCID_BIN` | Path to a `ccid` to use as-is; wins over everything when it resolves on `PATH`. |
| `CCIDBIN_FORGE` | Forge base URL. No default: needed unless both URLs below are given. The git credential helper is asked for this host only. |
| `CCID_CHANNEL_URL` | Channel JSON URL (default: `$CCIDBIN_FORGE/corbet-forge/cidc/raw/branch/main/ccid/channel.json`). |
| `CCID_TOOL_URL` | Package base URL (default: `$CCIDBIN_FORGE/api/packages/corbet-forge/generic/ccid`). |
| `CCID_TOOL_ROOT` | Runner tool root holding `ccid/<revision>/<triple>/ccid`. |
| `CCID_FORGE_TOKEN` | Read-only forge token; else the git credential helper is asked. A fetch the token cannot read is retried anonymously. |
| `XDG_CACHE_HOME` | Cache root (default: `~/.cache`). |

## Exit codes

| Exit | Meaning |
|---|---|
| `0` | A verified `ccid` path was printed. |
| `1` | No usable `ccid`: not Linux, channel unreachable with no earlier copy, channel names no usable release, download failed, or a binary does not match the channel's SHA-256. |

## Test

Offline self-test; `file://` URLs stand in for the forge, no network calls:

```bash
bash ccidbin/ccidbin.test.sh
```
