# drvpaths

What the system and home configurations of one commit of a flake repository evaluate to, computed once per commit and kept. It
exists so that the BEFORE half of a proof "no other system changes" (a main commit against a branch's tip) is evaluated once per
main commit and not once per branch.

```
drvpaths [--repo DIR] --targets FILE [--json|--cached] <full commit sha>
```

| Mode | Prints | Evaluates |
|---|---|---|
| (none) | `<system> <toplevel drvPath>` per system | when no record is kept |
| `--json` | the whole record | when no record is kept |
| `--cached` | the kept record, else `drvpaths: not there: <sha>` on stderr and exit 3 | never |

| Argument | Meaning |
|---|---|
| `--repo DIR` | a directory of the repository (default `.`); the commit is evaluated as committed (`git+file://<toplevel>?rev=<sha>`) |
| `--targets FILE` | what is evaluated (below); needed only when a record has to be computed |
| `<full commit sha>` | 40 lower-case hex digits of a commit of the repository |

The targets file is TOML:

```toml
nixos = ["host-a", "host-b"]          # nixosConfigurations.<name>, with system.configurationRevision forced to null
managed = ["laptop-x"]                # systemConfigs.<name> (system-manager)
homes = ["user@host-a"]               # homeConfigurations."<name>".config, read through home_apply
home_apply = '''c: { files = c.home.file; }'''   # the Nix function given to `nix eval --apply`; needed when homes is not empty
expected_systems = 3                  # optional; default: the number of nixos and managed names
```

The record is `{"sha":..,"nix":..,"systems":{name: drvPath},"homes":{name: <what home_apply returned>}}`. It is kept in
`<cache>/<sha>.json` with the evaluation's messages in `<sha>.json.log`; the cache is `$DRVPATHS_CACHE`, else
`$XDG_CACHE_HOME/drvpaths-pure`, else `$HOME/.cache/drvpaths-pure` (nix is run with `SHELL` unset; records made before that lie in `drvpaths` and are not read). A kept record is believed only when its own `sha` is the commit and
its `nix` is this machine's `nix --version`, and it is written whole (a temporary file renamed) only when it holds
`expected_systems` systems.

Two callers of one commit compute it once: the second waits on `<sha>.lock` for the first one's record. The evaluation itself runs
under a memory lock: the command named by `$DRVPATHS_HEAVY_LOCK` (else a `heavy-lock` found on PATH; with neither the tool stops with one line naming the variable) is run as
`<lock> <drvpaths> --repo DIR --targets FILE --compute <sha> <cache>/<sha>.json`, and a caller that already holds the lock says so
with `HEAVY_LOCK_HELD` (it then does not wait on `<sha>.lock`). `$DRVPATHS_NIX` names another `nix`.

| Exit | Meaning |
|---|---|
| 0 | printed |
| 1 | no complete record (the last lines of the log are shown), or another failure |
| 2 | wrong arguments, a sha that is not a commit of the repository, an unusable targets file |
| 3 | `--cached` and nothing kept |
