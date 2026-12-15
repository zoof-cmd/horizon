#!/usr/bin/env python3
"""Lay out Minecraft's pinned files the way the official launcher keeps them, for CI only.

horizon-prepare imports Minecraft from an official-launcher game folder (--minecraft-dir). zoof-cmd/horizon's CI has
no maintainer copy of the game, so this downloads exactly the files research-lock.json pins from Mojang: the version
JSON at the pinned revision, the client and server jars, the libraries and the assets. None of them goes into a build.

usage: fetch_minecraft.py OUTPUT_DIR
"""
import concurrent.futures
import hashlib
import json
import os
import sys
import urllib.request


def fetch(url, path, sha1=None):
    if os.path.isfile(path) and sha1 and sha1_of(path) == sha1:
        return
    os.makedirs(os.path.dirname(path), exist_ok=True)
    for attempt in range(4):
        try:
            with urllib.request.urlopen(url, timeout=120) as response, open(path + ".part", "wb") as out:
                while chunk := response.read(1 << 20):
                    out.write(chunk)
            break
        except OSError:
            if attempt == 3:
                raise
    if sha1 and sha1_of(path + ".part") != sha1:
        raise SystemExit(f"SHA-1 mismatch for {url}")
    os.replace(path + ".part", path)


def sha1_of(path):
    digest = hashlib.sha1()
    with open(path, "rb") as f:
        while chunk := f.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def main():
    out = os.path.abspath(sys.argv[1])
    lock = json.load(open("research-lock.json"))["minecraft"]
    version = lock["version"]

    version_dir = os.path.join(out, "versions", version)
    manifest_path = os.path.join(version_dir, f"{version}.json")
    fetch(f"https://piston-meta.mojang.com/v1/packages/{lock['manifest_sha1']}/{version}.json", manifest_path, lock["manifest_sha1"])
    manifest = json.load(open(manifest_path))

    downloads = manifest["downloads"]
    fetch(downloads["client"]["url"], os.path.join(version_dir, f"{version}.jar"), lock.get("client_sha1") or downloads["client"]["sha1"])
    fetch(downloads["server"]["url"], os.path.join(out, "server.jar"), lock.get("server_sha1") or downloads["server"]["sha1"])

    jobs = []
    for library in manifest.get("libraries", []):
        artifact = library.get("downloads", {}).get("artifact")
        if artifact and artifact.get("url"):
            jobs.append((artifact["url"], os.path.join(out, "libraries", artifact["path"]), artifact.get("sha1")))

    index = manifest["assetIndex"]
    index_path = os.path.join(out, "assets", "indexes", f"{index['id']}.json")
    fetch(index["url"], index_path, index["sha1"])
    for obj in json.load(open(index_path))["objects"].values():
        h = obj["hash"]
        jobs.append((f"https://resources.download.minecraft.net/{h[:2]}/{h}", os.path.join(out, "assets", "objects", h[:2], h), h))

    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        for future in concurrent.futures.as_completed([pool.submit(fetch, *job) for job in jobs]):
            future.result()
    print(f"Minecraft {version}: {len(jobs)} files in {out}")


if __name__ == "__main__":
    main()
