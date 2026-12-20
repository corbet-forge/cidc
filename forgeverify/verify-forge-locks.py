#!/usr/bin/env python3
"""Serial, build-free Nix lock-coherence proof for SHA-bound Git source archives."""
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
import tarfile
import tempfile
import time


class Interrupted(Exception):
    pass


def interrupt(signum, _frame):
    raise Interrupted(f"signal-{signum}")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def save_receipt(path, receipt):
    temporary = path.with_name(path.name + f".{os.getpid()}.tmp")
    temporary.write_text(json.dumps(receipt, indent=2) + "\n")
    os.replace(temporary, path)


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def corpus_entries(corpus, forge_host="git.corbet.ch"):
    member = corpus.getmember("manifest.json")
    if not member.isfile() or member.size > 2_000_000:
        raise ValueError("invalid corpus manifest")
    manifest = json.load(corpus.extractfile(member))
    entries = manifest.get("repositories")
    if manifest.get("schema") != 1 or not isinstance(entries, list) or not entries:
        raise ValueError("invalid corpus schema")
    if manifest.get("repository_count") != len(entries):
        raise ValueError("corpus count mismatch")
    seen = set()
    for entry in entries:
        if set(entry) != {"identity", "url", "revision", "archive", "archive_sha256", "lock_sha256"}:
            raise ValueError("invalid repository fields")
        identity = entry["identity"]
        if not isinstance(identity, str) or not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", identity):
            raise ValueError("invalid identity")
        if identity in seen or entry["url"] != f"https://{forge_host}/{identity}.git":
            raise ValueError("duplicate or noncanonical source")
        seen.add(identity)
        for name, length in (("revision", 40), ("archive_sha256", 64), ("lock_sha256", 64)):
            if not isinstance(entry[name], str) or not re.fullmatch(f"[0-9a-f]{{{length}}}", entry[name]):
                raise ValueError("invalid immutable source identity")
        if entry["archive"] != "archives/" + entry["archive_sha256"] + ".tar":
            raise ValueError("invalid source archive name")
        archive = corpus.getmember(entry["archive"])
        if not archive.isfile():
            raise ValueError("source archive is not a regular file")
    return entries


def metadata(source, timeout):
    command = ["nix", "flake", "metadata", "--json", "--no-write-lock-file", "--refresh",
               "--extra-experimental-features", "nix-command flakes", "--option", "max-jobs", "0",
               "path:" + str(source)]
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             text=True, start_new_session=True)
    try:
        stdout, stderr = child.communicate(timeout=timeout)
    except (subprocess.TimeoutExpired, Interrupted):
        os.killpg(child.pid, signal.SIGTERM)
        try:
            child.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.communicate()
        raise
    if child.returncode:
        return None, {"status": "metadata-failed", "exit_code": child.returncode,
                      "stderr_sha256": hashlib.sha256(stderr.encode()).hexdigest()}
    try:
        result = json.loads(stdout)
    except json.JSONDecodeError:
        return None, {"status": "invalid-metadata-result"}
    if not isinstance(result, dict) or not isinstance(result.get("locks"), dict):
        return None, {"status": "invalid-metadata-result"}
    return result["locks"], None


def validate_repository(corpus, entry, work, timeout):
    source_archive = work / "source.tar"
    with corpus.extractfile(entry["archive"]) as source, source_archive.open("wb") as destination:
        while block := source.read(1024 * 1024):
            destination.write(block)
    if digest(source_archive) != entry["archive_sha256"]:
        return {"status": "archive-hash-mismatch"}
    with source_archive.open("rb") as archive:
        revision = subprocess.check_output(["git", "get-tar-commit-id"], stdin=archive, text=True).strip()
    if revision != entry["revision"]:
        return {"status": "archive-commit-mismatch"}
    checkout = work / "source"
    checkout.mkdir()
    with tarfile.open(source_archive, "r:") as archive:
        archive.extractall(checkout, filter="data")
    lock = checkout / "flake.lock"
    if not lock.is_file() or digest(lock) != entry["lock_sha256"]:
        return {"status": "source-lock-hash-mismatch"}
    before = json.loads(lock.read_text())
    try:
        resolved, failure = metadata(checkout, timeout)
    except subprocess.TimeoutExpired:
        return {"status": "metadata-timeout"}
    if digest(lock) != entry["lock_sha256"]:
        return {"status": "lock-file-written"}
    if failure:
        return failure
    if resolved != before:
        before_nodes = before.get("nodes", {})
        after_nodes = resolved.get("nodes", {})
        changed = sorted(name for name in before_nodes.keys() | after_nodes.keys()
                         if before_nodes.get(name) != after_nodes.get(name))
        # Node names come from the trusted committed lock, not transport output.
        trusted_names = [name for name in changed if name in before_nodes]
        return {"status": "lock-resolution-changed", "changed_original_nodes": trusted_names,
                "added_node_count": len(after_nodes.keys() - before_nodes.keys())}
    return {"status": "passed", "lock_sha256": entry["lock_sha256"], "lock_node_count": len(before["nodes"])}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=Path, required=True)
    parser.add_argument("--corpus-sha256", required=True)
    parser.add_argument("--receipt", type=Path, required=True)
    parser.add_argument("--verifier-revision", required=True)
    parser.add_argument("--verifier-source-sha256", required=True)
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--interval", type=float, default=1.0)
    parser.add_argument("--forge-host", default="git.corbet.ch")
    args = parser.parse_args()
    os.umask(0o077)
    if not re.fullmatch(r"[A-Za-z0-9.-]+", args.forge_host):
        parser.error("invalid forge host")
    for value, length in ((args.corpus_sha256, 64), (args.verifier_revision, 40), (args.verifier_source_sha256, 64)):
        if not re.fullmatch(f"[0-9a-f]{{{length}}}", value):
            parser.error("exact verifier and corpus identities are required")
    if not 1 <= args.timeout <= 600 or not 1 <= args.interval <= 60:
        parser.error("timeout must be 1..600 seconds and interval 1..60 seconds")
    if digest(args.corpus) != args.corpus_sha256:
        raise ValueError("corpus SHA-256 mismatch")
    with tarfile.open(args.corpus, "r:") as corpus:
        entries = corpus_entries(corpus, forge_host=args.forge_host)
        args.receipt.parent.mkdir(parents=True, exist_ok=True)
        receipt = {"schema": 1, "status": "running", "started_at": now(),
                   "verifier_revision": args.verifier_revision,
                   "verifier_source_sha256": args.verifier_source_sha256,
                   "corpus_sha256": args.corpus_sha256,
                   "nix_version": subprocess.check_output(["nix", "--version"], text=True).strip(),
                   "method": "verified committed source archives; nix flake metadata path --no-write-lock-file --refresh",
                   "expected_count": len(entries), "passed": 0, "failed": 0, "results": []}
        save_receipt(args.receipt, receipt)
        for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(signum, interrupt)
        interrupted = None
        print(f"FORGE_LOCKS_BEGIN count={len(entries)} corpus_sha256={args.corpus_sha256}", flush=True)
        try:
            for index, entry in enumerate(entries):
                if index:
                    time.sleep(args.interval)
                started = time.monotonic()
                try:
                    with tempfile.TemporaryDirectory(prefix="forge-lock-source-") as directory:
                        result = validate_repository(corpus, entry, Path(directory), args.timeout)
                except (ValueError, OSError, tarfile.TarError, subprocess.SubprocessError) as error:
                    result = {"status": "validation-error", "error_type": type(error).__name__}
                result = {"identity": entry["identity"], "url": entry["url"], "revision": entry["revision"],
                          "archive_sha256": entry["archive_sha256"], **result,
                          "seconds": round(time.monotonic() - started, 3)}
                receipt["results"].append(result)
                receipt["passed" if result["status"] == "passed" else "failed"] += 1
                save_receipt(args.receipt, receipt)
                print(f"FORGE_LOCK {index + 1}/{len(entries)} {entry['identity']} "
                      f"rev={entry['revision']} lock_sha256={entry['lock_sha256']} status={result['status']}", flush=True)
        except Interrupted as error:
            interrupted = str(error)
        receipt["finished_at"] = now()
        receipt["status"] = "interrupted" if interrupted else ("failed" if receipt["failed"] else "passed")
        if interrupted:
            receipt["interruption"] = interrupted
        save_receipt(args.receipt, receipt)
        print(f"FORGE_LOCKS_END status={receipt['status']} passed={receipt['passed']} failed={receipt['failed']} "
              f"expected={len(entries)} receipt={args.receipt}", flush=True)
        return 0 if receipt["status"] == "passed" else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, KeyError, tarfile.TarError, subprocess.SubprocessError) as error:
        print(f"FORGE_LOCKS_ERROR type={type(error).__name__}", file=sys.stderr)
        sys.exit(2)
