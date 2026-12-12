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
import zipfile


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


def resolve_dependencies(target, load):
    """Discover only required client dependencies, from already verified packages."""
    found, active = [], set()

    def visit(name):
        if name in active:
            raise ValueError(f"dependency {name}: dependency cycle")
        if name in found:
            return
        active.add(name)
        try:
            try:
                manifest = load(name)
            except (OSError, KeyError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
                if name != target:
                    raise ValueError(f"dependency {name}: {error}") from error
                raise
            found.append(name)
            for dependency, spec in manifest.get("dependencies", {}).items():
                if isinstance(spec, dict) and (spec.get("optional", False) or spec.get("side", "both") == "server"):
                    continue
                visit(dependency)
        finally:
            active.remove(name)

    visit(target)
    return found


def category(reason):
    text = reason.lower()
    if text.startswith("dependency ") or "requires missing mod" in text:
        return "dependency"
    if "releases list" in text and ("not in" in text or "doesn't pin" in text):
        return "pin not in releases list"
    if "lockfile" in text or "locked registry graph" in text:
        return "lockfile graph"
    if "signature" in text or "integrity" in text or "revoked" in text:
        return "signature/revoked"
    if "compil" in text or re.search(r"\berror(?:\[|:)", text):
        return "compile error"
    return "other"


def compile_diagnostic(reason, build_log, mod):
    if not build_log.is_file():
        return None
    lines = build_log.read_text(errors="replace").splitlines()
    # The end of a failed build is usually the cargo summary and a wall of "Removing ..." lines
    # from cargo update: the first compiler error and its context say what is wrong.
    errors = [i for i, line in enumerate(lines) if re.match(r"\s*error(?:\[[^]]+\])?:", line)]
    print(f"::group::Build log: {mod}", flush=True)
    for i in errors[:5]:
        for line in lines[i : i + 12]:
            print(" " + line, flush=True)
        print(" ...", flush=True)
    print("--- end of the log ---", flush=True)
    for line in lines[-40:]:
        print(" " + line, flush=True)
    print("::endgroup::", flush=True)
    return next((line.strip() for line in lines if re.search(r"\berror(?:\[[^]]+\])?:", line)), None)


def dependency_failure(reason, lines, dependencies):
    missing = re.search(r"requires missing mod ([a-z0-9_]+)", reason)
    if missing:
        return f"dependency {missing.group(1)}: {reason}"
    for dependency in dependencies:
        for line in [reason, *lines]:
            if (re.search(rf"\b{re.escape(dependency)}\b.*\b(?:left out|failed)\b", line, re.I)
                    or re.search(rf"\brequires {re.escape(dependency)}\b", line, re.I)):
                return f"dependency {dependency}: {reason}"
    return reason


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
    catalog = {}
    for path in sorted((args.catalog / "mods").glob("*.toml")):
        with path.open("rb") as f:
            entry = tomllib.load(f)
        catalog[path.stem] = (path, entry)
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
                    home = root / f"home-{mod}"
                    folder = home / "horizon-native-mods"
                    folder.mkdir(parents=True)
                    def load_package(name):
                        nonlocal version
                        if not isinstance(name, str) or not re.fullmatch(r"[a-z0-9_]{1,64}", name):
                            raise ValueError("invalid catalog id")
                        if name not in catalog:
                            raise ValueError("not found in catalog")
                        source, item = catalog[name]
                        if item.get("id") != source.stem or item.get("kind") != "native-mod":
                            raise ValueError("not a native-mod catalog entry")
                        versions = item.get("versions", [])
                        if not versions:
                            raise ValueError("no catalog version")
                        v = versions[0]
                        selected_version = v["version"]
                        if name == mod:
                            version = selected_version
                        filename, digest = v["file"], v["sha256"]
                        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}", selected_version):
                            raise ValueError("invalid version")
                        if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9._+-]{0,127}\.hmod", filename):
                            raise ValueError("invalid hmod filename")
                        if not re.fullmatch(r"[0-9a-f]{64}", digest):
                            raise ValueError("invalid SHA-256")
                        for taken in revoked:
                            if taken.get("id") == name and (not taken.get("sha256") or taken["sha256"].lower() == digest):
                                raise ValueError(f"signature/integrity: revoked: {taken.get('reason', 'taken down')}")
                        url = args.release_host + urllib.parse.quote(f"{name}-{selected_version}", safe="") + "/" + urllib.parse.quote(filename, safe="")
                        package = folder / f"{name}.hmod"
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
                        key, signature = item.get("key"), v.get("signature")
                        if bool(key) != bool(signature):
                            raise ValueError("signature/integrity: key/signature mismatch")
                        signature_file = root / "signature.minisig"
                        check = [str(args.checker), "check", str(package), "--kind", "native-mod", "--json"]
                        if key:
                            signature_file.write_text(signature)
                            check += ["--key", key, "--signature", str(signature_file)]
                        report_file = root / "check.json"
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
                        if facts["sha256"] != digest or facts["id"] != name or facts["version"] != selected_version:
                            raise ValueError("signature/integrity: package identity mismatch")
                        if facts.get("game") is not None and facts["game"] != v.get("game"):
                            raise ValueError("signature/integrity: game version mismatch")
                        with zipfile.ZipFile(package) as archive:
                            return tomllib.loads(archive.read("horizon-mod.toml").decode("utf-8"))

                    selected_mods = resolve_dependencies(mod, load_package)
                    print(f"Consented native mods for {mod}: {', '.join(selected_mods)}", file=log, flush=True)
                    (home / "horizon-mods.txt").write_text("".join(f"mod.{name}:true\n" for name in selected_mods))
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
                        reason = errors[-1] if errors else f"build exited {status}; see log"
                        build_log = work / "native" / "build.log"
                        detail = compile_diagnostic(reason, build_log, mod)
                        if build_log.is_file():
                            print("\n--- launcher build.log ---", file=log)
                            print(build_log.read_text(errors="replace"), file=log, flush=True)
                        reason = dependency_failure(reason, lines, selected_mods[1:])
                        reason = (reason.splitlines() or ["build failed"])[0]
                        if detail:
                            reason += f" — {detail}"
                        raise RuntimeError(reason)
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
        counts = {key: 0 for key in ("pin not in releases list", "compile error", "dependency",
                                     "signature/revoked", "lockfile graph", "other")}
        for _, _, result in rows:
            if result != "OK":
                counts[category(result.removeprefix("FAIL: "))] += 1
        ok = sum(result == "OK" for _, _, result in rows)
        fail = len(rows) - ok
        totals = f"OK: {ok}; FAIL: {fail}; " + "; ".join(f"{key}: {value}" for key, value in counts.items())
        out.write(f"\n{totals}\n")
    print(totals, flush=True)
    print(f"CATALOG_SUMMARY shard={args.shard} ok={ok} fail={fail}", flush=True)
    return int(any(result != "OK" for _, _, result in rows))


if __name__ == "__main__":
    raise SystemExit(main())
