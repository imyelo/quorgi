"""Publish approved source crates and prebuilt npm tarballs."""

import json
import os
from pathlib import Path
import subprocess
import time
import urllib.error
import urllib.request

from package_archive import package_manifest
from release_components import COMPONENTS, RUST, crate_name
from .records import approved_release, validate_record


def registry_version(url):
    request = urllib.request.Request(url, headers={"User-Agent": "quorgi-release-ci"})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            if error.code != 429 and error.code < 500:
                raise
            if attempt == 4:
                raise
        except (urllib.error.URLError, TimeoutError):
            if attempt == 4:
                raise
        time.sleep(min(5 * 2**attempt, 60))


def publish_rust(source):
    records = json.loads(os.environ["RELEASE_COMPONENTS"])
    by_path = {record["path"]: record for record in records}
    if len(by_path) != len(records) or any(path not in RUST for path in by_path):
        raise ValueError("Rust delivery accepts distinct Rust components only.")
    for path in COMPONENTS:
        if path not in by_path:
            continue
        record = approved_release(by_path[path], source)
        name = crate_name(path)
        url = f"https://crates.io/api/v1/crates/{name}/{record['version']}"
        for attempt in range(5):
            existing = registry_version(url)
            if existing is not None:
                if existing["version"]["yanked"]:
                    raise ValueError(f"{name} {record['version']} is yanked and cannot be reused.")
                print(f"{name} {record['version']} is already published.", flush=True)
                break
            # CI verifies source before release. Verification here would run
            # dependency build scripts while the registry token is available.
            if not os.environ.get("CARGO_REGISTRY_TOKEN"):
                raise ValueError("Set CARGO_REGISTRY_TOKEN in the crates-io environment.")
            result = subprocess.run(["cargo", "publish", "--locked", "--no-verify", "--manifest-path", f"{path}/Cargo.toml"], cwd=source)
            if result.returncode == 0:
                break
            existing = registry_version(url)
            if existing is not None:
                if existing["version"]["yanked"]:
                    raise ValueError(f"{name} {record['version']} was yanked during delivery.")
                break
            if attempt == 4:
                raise RuntimeError(f"Publishing {name} failed after five attempts.")
            time.sleep(min(15 * 2**attempt, 60))


def npm_tarball(directory):
    record = validate_record(json.loads(os.environ["RELEASE_RECORD"]))
    if record["path"] != "packages/esm":
        raise ValueError("npm delivery accepts the npm component only.")
    tarball = Path(directory).resolve() / f"quorgi-{record['version']}.tgz"
    manifest = json.loads(package_manifest(tarball, "package/package.json"))
    if manifest.get("name") != "quorgi" or manifest.get("version") != record["version"]:
        raise ValueError("The npm tarball does not match its approved component release.")
    return record, tarball


def publish_npm(directory):
    record, tarball = npm_tarball(directory)
    existing = registry_version(f"https://registry.npmjs.org/quorgi/{record['version']}")
    if existing is not None:
        if existing.get("name") != "quorgi" or existing.get("version") != record["version"]:
            raise ValueError("Unexpected npm registry response.")
        print(f"quorgi {record['version']} is already published.", flush=True)
        return
    if not os.environ.get("NODE_AUTH_TOKEN"):
        raise ValueError("Set NPM_TOKEN in the npm environment.")
    for attempt in range(3):
        result = subprocess.run(["npm", "publish", str(Path(tarball).resolve()), "--ignore-scripts", "--access", "public"])
        if result.returncode == 0:
            return
        if registry_version(f"https://registry.npmjs.org/quorgi/{record['version']}") is not None:
            return
        if attempt < 2:
            time.sleep(15)
    raise RuntimeError("Publishing the npm tarball failed after three attempts.")
