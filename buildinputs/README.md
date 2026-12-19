# buildinputs

A publication of a delivered configuration runs only when a path of a declared list of build inputs changed. A Nix file under
those inputs that reads a repository file outside the list (`${../tools/x/y.sh}`) would make a change of that file deliver
nothing. `buildinputs` reads every `.nix` file under the build inputs, takes its path literals (`./x`, `../x`; comments left
out), and reports each existing repository path that no build input covers, as `<path> <- <file>:<line>`.

```
buildinputs --inputs-from FILE:VAR [--not-delivered FILE] [--not-delivered-target PREFIX]... [ROOT]
```

| Argument | Meaning |
|---|---|
| `--inputs-from FILE:VAR` | the file (relative to `ROOT`) and the shell variable `VAR="..."` in it that lists the build inputs, separated by white space (required) |
| `--not-delivered FILE` | a file with one path per line: `.nix` files whose literals only feed checks and are left out (blank and `#` lines ignored); repeatable |
| `--not-delivered-target PREFIX` | a path prefix that is never part of a delivered configuration; repeatable |
| `ROOT` | the repository tree (default `.`) |

| Exit | Meaning |
|---|---|
| 0 | every path read is covered |
| 1 | uncovered paths (one line each on stdout, a count line on stderr), or a file could not be read |
| 2 | the variable is not in its file, or the arguments are wrong |

`.git` directories are not entered and symbolic links to directories are not followed. A wrong entry in the two exemption inputs
can hide a missed delivery; a missing one only fails the check.
