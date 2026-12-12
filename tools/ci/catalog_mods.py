#!/usr/bin/env python3
"""Build each catalog native mod in CI, using the registry and launcher checks."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import tomllib
import urllib.parse
import urllib.request


def run(command, log, timeout):
    print("+ " + " ".join(map(str, command)), file=log, flush=True)
    process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    try:
        return process.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        raise RuntimeError(f"timed out after {timeout} seconds")


def cell(text):
    return str(text).replace("|", "\\|").replace("\r", " ").replace("\n", " ")


def main():
    parser = argparse.ArgumentParser()
    for name in ("catalog", "sdk", "build", "resources", "source", "checker", "builder", "logs"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--release-host", required=True)
    parser.add_argument("--shard", type=int, required=True)
    parser.add_argument("--shards", type=int, required=True)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--i-consent-to-build-native-mods-in-ci", action="store_true", required=True)
    args = parser.parse_args()
    if not 0 <= args.shard < args.shards or args.timeout <= 0:
        parser.error("invalid shard or timeout")
    if args.release_host != "https://github.com/horizon-rust/horizon-mods/releases/download/":
        parser.error("release host must be the horizon-rust/horizon-mods release host")
    for name in ("catalog", "sdk", "build", "resources", "source", "checker", "builder", "logs"):
        setattr(args, name, getattr(args, name).resolve())
    args.logs.mkdir(parents=True, exist_ok=True)
    entries = []
    for path in sorted((args.catalog / "mods").glob("*.toml")):
        with path.open("rb") as f:
            entry = tomllib.load(f)
        if entry.get("kind") == "native-mod":
            entries.append((path, entry))
    if not entries:
        raise RuntimeError("catalog contains no native mods")
    revoked_file = args.catalog / "revoked.toml"
    with revoked_file.open("rb") as f:
        revoked = tomllib.load(f).get("revoked", [])
    selected = entries[args.shard::args.shards]
    print("CI operator consents to native code and dependencies; selected mods:",
          ", ".join(str(entry.get("id", path.stem)) for path, entry in selected), flush=True)
    rows = []
    with tempfile.TemporaryDirectory(prefix="catalog-ci-") as scratch:
        root = Path(scratch)
        work = root / "work"
        for path, entry in selected:
            mod = entry.get("id", path.stem)
            version = "?"
            log_path = args.logs / f"{path.stem}.log"
            with log_path.open("w", encoding="utf-8") as log:
                try:
                    if mod != path.stem or not re.fullmatch(r"[a-z0-9_]{1,64}", mod):
                        raise ValueError("invalid catalog id")
                    versions = entry.get("versions", [])
                    if not versions:
                        raise ValueError("no catalog version")
                    v = versions[0]  # registry entries are newest first
                    version = v["version"]
                    filename = v["file"]
                    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}", version):
                        raise ValueError("invalid version")
                    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9._+-]{0,127}\.hmod", filename):
                        raise ValueError("invalid hmod filename")
                    digest = v["sha256"]
                    if not re.fullmatch(r"[0-9a-f]{64}", digest):
                        raise ValueError("invalid SHA-256")
                    for item in revoked:
                        if item.get("id") == mod and (not item.get("sha256") or item["sha256"].lower() == digest):
                            raise ValueError(f"signature/integrity: revoked: {item.get('reason', 'taken down')}")
                    url = args.release_host + urllib.parse.quote(f"{mod}-{version}", safe="") + "/" + urllib.parse.quote(filename, safe="")
                    package = root / "download.hmod"
                    print("Downloading", url, file=log, flush=True)
                    h = hashlib.sha256()
                    size = 0
                    with urllib.request.urlopen(url, timeout=60) as response, package.open("wb") as out:
                        while block := response.read(65536):
                            size += len(block)
                            if size > 512 * 1024 * 1024:
                                raise ValueError("file exceeds download limit")
                            h.update(block)
                            out.write(block)
                    if h.hexdigest() != digest:
                        raise ValueError("signature/integrity: SHA-256 mismatch")
                    key, signature = entry.get("key"), v.get("signature")
                    if bool(key) != bool(signature):
                        raise ValueError("signature/integrity: key/signature mismatch")
                    signature_file = root / "signature.minisig"
                    check = [str(args.checker), "check", str(package), "--kind", "native-mod", "--json"]
                    if key:
                        signature_file.write_text(signature)
                        check += ["--key", key, "--signature", str(signature_file)]
                    report_file = root / "check.json"
                    # Capture the registry report separately so its identity can also be checked.
                    with report_file.open("w+") as report:
                        process = subprocess.run(check, stdout=report, stderr=subprocess.PIPE,
                                                 text=True, timeout=120)
                        report.seek(0)
                        report_text = report.read()
                    print(report_text, file=log, flush=True)
                    print(process.stderr, file=log, flush=True)
                    if process.returncode:
                        try:
                            reason = json.loads(report_text).get("error", "registry package check failed")
                        except ValueError:
                            reason = "registry package check failed"
                        raise ValueError(f"signature/integrity: {reason}")
                    facts = json.loads(report_text)["report"]
                    if facts["sha256"] != digest or facts["id"] != mod or facts["version"] != version:
                        raise ValueError("signature/integrity: package identity mismatch")
                    if facts.get("game") is not None and facts["game"] != v.get("game"):
                        raise ValueError("signature/integrity: game version mismatch")
                    home = root / f"home-{mod}"
                    folder = home / "horizon-native-mods"
                    folder.mkdir(parents=True)
                    (folder / f"{mod}.hmod").write_bytes(package.read_bytes())
                    (home / "horizon-mods.txt").write_text(f"mod.{mod}:true\n")
                    command = [str(args.builder), "--i-consent-to-build-native-mods-in-ci",
                               "--build", str(args.build), "--resources", str(args.resources),
                               "--sdk", str(args.sdk), "--source", str(args.source),
                               "--home", str(home), "--work", str(work)]
                    status = run(command, log, args.timeout)
                    log.flush()
                    if status:
                        lines = log_path.read_text(errors="replace").splitlines()
                        errors = []
                        for line in lines:
                            try:
                                record = json.loads(line)
                                if record.get("error"):
                                    errors.append(record["error"])
                            except (ValueError, AttributeError):
                                pass
                        raise RuntimeError(errors[-1] if errors else f"build exited {status}; see log")
                    result = "OK"
                except (OSError, KeyError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
                    result = "FAIL: " + (str(error).splitlines() or [type(error).__name__])[0]
                    print(result, file=log, flush=True)
            rows.append((mod, version, result))
            print(f"{mod} {version}: {result}", flush=True)
    summary = Path(os.environ["GITHUB_STEP_SUMMARY"])
    with summary.open("a", encoding="utf-8") as out:
        out.write(f"## Native catalog mods — shard {args.shard + 1}/{args.shards}\n\n")
        out.write("| Mod | Version | Result |\n| --- | --- | --- |\n")
        for mod, version, result in rows:
            out.write(f"| {cell(mod)} | {cell(version)} | {cell(result)} |\n")
    return int(any(result != "OK" for _, _, result in rows))


if __name__ == "__main__":
    raise SystemExit(main())
