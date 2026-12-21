# k8schecks

Cluster-independent Kubernetes/YAML checks, moved as-is from the workloads
`ci/` tree and parameterised by repository-specific prefixes and allow-lists.
Each script reads its input from files or stdin, prints a one-line verdict per
finding, and uses exit codes `0` (clean) / `1` (findings). Nothing here talks
to a cluster.

## Scripts

| Script | What it does |
|---|---|
| `check-duplicate-keys.py` | Fails on a duplicate mapping key in any tracked YAML file; the first value is silently dropped by every YAML parser, so a repeated top-level key (for example a second `configMapGenerator:`) would vanish without a word. Multi-document files work; sops-encrypted files are skipped (a `sops:` block carrying `ENC[AES256_GCM,...]` ciphertext is not ours and carries no keys a render reads). |
| `check-dangling-refs.py` | Reads one kustomize render on stdin and fails when a workload (Deployment, StatefulSet, DaemonSet, Job, CronJob, ReplicaSet or Pod) mounts or reads by name a ConfigMap or Secret that the same render does not produce in the same namespace, that is not `optional: true`, and that is not in the allow-list. A `Certificate`'s `spec.secretName` and an `ExternalSecret`'s target (`spec.target.name`, else its own name) count as provided. kustomize rewrites references to generated objects itself, so a reference no object of the render satisfies is a real dangler. |
| `ksops-metadata-only` | Offline stand-in for KSOPS in KRM exec form: reads a `ResourceList` on stdin, emits each Secret a KSOPS generator names in `files:` with its plaintext metadata and its data keys, every value empty. The `sops:` block is dropped unread, so no key is needed and no ciphertext or secret can reach the output. |

## Usage

```bash
# Duplicate keys over a whole repository (tracked files only), skipping
# generated trees by prefix:
k8schecks/check-duplicate-keys.py --skip-prefix generated/ --skip-prefix rendered/ .

# ... or one file at a time:
k8schecks/check-duplicate-keys.py path/to/kustomization.yaml

# Dangling references in a render:
kustomize build DIR | k8schecks/check-dangling-refs.py DIR [allow-list-file]

# Offline KSOPS stand-in, as a kustomize exec generator:
#   generators:
#   - ksops-metadata-only.yaml   (an exec plugin pointing at this script)
```

`check-duplicate-keys.py --skip-prefix PREFIX` is repeatable (and accepts
`--skip-prefix=PREFIX`). With no flag, the colon-separated environment
variable `CHECK_DUPLICATE_KEYS_SKIP_PREFIX` supplies the prefixes; with
neither, nothing is skipped. Directory mode lists tracked files with
`git ls-files`, so run it inside a git work tree.

`check-dangling-refs.py` takes `[LABEL [ALLOW_FILE]]`: the label is only used
in diagnostics, and the allow-list defaults to a `dangling-refs-allow.txt`
next to the script. Override it per repository: one `<namespace>/<name>` (or a
bare `<name>`, matching every namespace) per line, followed by why the object
is external.

## Dependencies

`python3` with PyYAML for all three scripts; `git` for the directory mode of
`check-duplicate-keys.py`; `kustomize` only to produce a render for
`check-dangling-refs.py` (the stdin test needs just python3 + PyYAML). On a
plain runner with stdlib `python3` but no PyYAML or kustomize, prove the
checks offline instead — they are intentionally not wired into
`.ci/ccid.toml`'s `[jobs.verify]` yet.

## Tests

```bash
bash k8schecks/duplicate-keys.test.sh         # duplicate keys, sops skip, --skip-prefix
bash k8schecks/dangling-refs.test.sh          # needs kustomize: rendered fixtures
bash k8schecks/dangling-refs-stdin.test.sh    # pure stdin, no kustomize
bash k8schecks/ksops-metadata-only.test.sh    # synthetic ResourceList, placeholder values
```

## Existing tooling

The underlying parsers and renderers are the open-source PyYAML and kustomize.
For duplicate YAML keys, `yamllint` ships a `key-duplicates` rule; moving this
script first preserves its exact line-number diagnostics (`key <key!r> at line
<second> repeats line <first>`) and its sops-file skipping, which a future
simplification may replace with `yamllint` plus a file filter for
sops-encrypted YAML. `kubeconform` validates single-object schemas only; it
does not check cross-object ConfigMap/Secret references across a whole render,
which is what `check-dangling-refs.py` adds, and no upstream KSOPS
metadata-only KRM shim exists, which is why `ksops-metadata-only` stands in
for KSOPS offline.
