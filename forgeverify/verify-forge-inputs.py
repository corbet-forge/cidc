#!/usr/bin/env python3
"""Fetch exact owned inputs through canonical Git and attest revision/NAR identity.

This is a source-fetch check: no derivation is built and no lock is updated.
The expected NAR hash is deliberately NOT passed to Nix: Nix must compute the
hash of the tree obtained for the explicit Git revision, then we compare it.
"""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time


class Interrupted(Exception):
    pass


def interrupt(signum, _frame):
    raise Interrupted(f"signal-{signum}")


def utc_now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def atomic_receipt(path, receipt):
    temporary = path.with_name(path.name + f".{os.getpid()}.tmp")
    temporary.write_text(json.dumps(receipt, indent=2) + "\n")
    os.replace(temporary, path)


def load_inputs(path, forge_host="git.corbet.ch"):
    raw = path.read_bytes()
    manifest = json.loads(raw)
    if manifest.get("schema") != 1 or not isinstance(manifest.get("inputs"), list):
        raise ValueError("unsupported input manifest")
    inputs = manifest["inputs"]
    if manifest.get("input_count") != len(inputs) or not inputs:
        raise ValueError("input count mismatch")
    seen = set()
    for item in inputs:
        if set(item) != {"identity", "url", "rev", "narHash"}:
            raise ValueError("unexpected input fields")
        identity = item["identity"]
        if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", identity):
            raise ValueError("invalid repository identity")
        if item["url"] != f"https://{forge_host}/{identity}.git":
            raise ValueError("noncanonical input URL")
        if not re.fullmatch(r"[0-9a-f]{40}", item["rev"]):
            raise ValueError("input revision must be an exact Git commit")
        if not re.fullmatch(r"sha256-[A-Za-z0-9+/]{43}=", item["narHash"]):
            raise ValueError("invalid expected NAR hash")
        key = (item["url"], item["rev"])
        if key in seen:
            raise ValueError("duplicate exact input")
        seen.add(key)
    return inputs, hashlib.sha256(raw).hexdigest()


def fetch_tree(item, timeout):
    # rev is always explicit and Nix fetches exactly that commit, so a commit held only by a retained
    # tag or a non-default branch works and no branch tip can replace that revision. No allRefs
    # (2026-11-02): it makes Nix fetch every ref at depth 1, which cannot see a revision behind a tip.
    expression = (
        "let source = builtins.fetchTree { type = \"git\"; "
        f"url = {json.dumps(item['url'])}; rev = {json.dumps(item['rev'])}; "
        "}; in { inherit (source) rev narHash; }"
    )
    command = ["nix", "eval", "--json", "--impure", "--refresh",
               "--extra-experimental-features", "nix-command flakes",
               "--option", "max-jobs", "0", "--expr", expression]
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               text=True, start_new_session=True)
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except (subprocess.TimeoutExpired, Interrupted):
        # Exact process group belongs to this one fetch; never kill by name.
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate()
        raise
    if process.returncode:
        # Do not emit transport stderr: Git/Nix diagnostics are not a safe
        # credential boundary. Its digest distinguishes failures for follow-up.
        return {"status": "fetch-failed", "exit_code": process.returncode,
                "stderr_sha256": hashlib.sha256(stderr.encode()).hexdigest()}
    try:
        actual = json.loads(stdout)
    except json.JSONDecodeError:
        return {"status": "invalid-fetch-result"}
    if not isinstance(actual, dict) or set(actual) != {"rev", "narHash"}:
        return {"status": "invalid-fetch-result"}
    # Return only fields known to contain identities, never arbitrary output.
    if (not isinstance(actual["rev"], str)
            or not re.fullmatch(r"[0-9a-f]{40}", actual["rev"])
            or not isinstance(actual["narHash"], str)
            or not re.fullmatch(r"sha256-[A-Za-z0-9+/]{43}=", actual["narHash"])):
        return {"status": "invalid-fetch-result"}
    status = "passed"
    if actual["rev"] != item["rev"]:
        status = "revision-mismatch"
    elif actual["narHash"] != item["narHash"]:
        status = "nar-hash-mismatch"
    return {"status": status, "actual": actual}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", type=Path, default=Path(".ci/owned-forge-inputs.json"))
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--source-revision", required=True)
    parser.add_argument("--source-sha256", required=True)
    parser.add_argument("--fetch-timeout", type=int, default=180)
    parser.add_argument("--interval", type=float, default=1.0)
    parser.add_argument("--forge-host", default="git.corbet.ch")
    args = parser.parse_args()
    os.umask(0o077)
    if not re.fullmatch(r"[A-Za-z0-9.-]+", args.forge_host):
        parser.error("invalid forge host")
    if not re.fullmatch(r"[0-9a-f]{40}", args.source_revision):
        parser.error("source revision must be an exact Git commit")
    if not re.fullmatch(r"[0-9a-f]{64}", args.source_sha256):
        parser.error("source archive SHA-256 is required")
    if not 1 <= args.fetch_timeout <= 600 or not 1 <= args.interval <= 60:
        parser.error("fetch timeout must be 1..600 seconds and interval 1..60 seconds")
    inputs, manifest_hash = load_inputs(args.inputs, forge_host=args.forge_host)
    args.receipt.parent.mkdir(parents=True, exist_ok=True)
    nix_version = subprocess.check_output(["nix", "--version"], text=True).strip()
    receipt = {"schema": 1, "status": "running", "started_at": utc_now(),
               "source_revision": args.source_revision, "source_archive_sha256": args.source_sha256,
               "manifest_sha256": manifest_hash, "nix_version": nix_version,
               "method": "builtins.fetchTree git exact rev; expected narHash not supplied",
               "expected_count": len(inputs), "passed": 0, "failed": 0, "results": []}
    atomic_receipt(args.receipt, receipt)
    print(f"FORGE_INPUTS_BEGIN count={len(inputs)} manifest_sha256={manifest_hash} nix={nix_version}", flush=True)
    for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(signum, interrupt)
    interrupted = None
    try:
        for index, item in enumerate(inputs):
            if index:
                time.sleep(args.interval)
            started = time.monotonic()
            try:
                result = fetch_tree(item, args.fetch_timeout)
            except subprocess.TimeoutExpired:
                result = {"status": "fetch-timeout"}
            result = {**item, **result, "seconds": round(time.monotonic() - started, 3)}
            receipt["results"].append(result)
            receipt["passed" if result["status"] == "passed" else "failed"] += 1
            atomic_receipt(args.receipt, receipt)
            print(f"FORGE_INPUT {index + 1}/{len(inputs)} {item['identity']} rev={item['rev']} "
                  f"expected={item['narHash']} status={result['status']} "
                  f"actual={result.get('actual', {}).get('narHash', 'unavailable')}", flush=True)
    except Interrupted as error:
        interrupted = str(error)
    receipt["finished_at"] = utc_now()
    receipt["status"] = "interrupted" if interrupted else ("failed" if receipt["failed"] else "passed")
    if interrupted:
        receipt["interruption"] = interrupted
    atomic_receipt(args.receipt, receipt)
    print(f"FORGE_INPUTS_END status={receipt['status']} passed={receipt['passed']} "
          f"failed={receipt['failed']} expected={len(inputs)} receipt={args.receipt}", flush=True)
    return 0 if receipt["status"] == "passed" else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        # Avoid exception messages that could contain captured child output.
        print(f"FORGE_INPUTS_ERROR type={type(error).__name__}", file=sys.stderr)
        sys.exit(2)
