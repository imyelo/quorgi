#!/usr/bin/env python3
"""Deliver only the components selected by an approved component release."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import time
import tomllib
import urllib.error
import urllib.request


COMPONENTS = {
    "crates/core": ("quorgi-core", "rust-quorgi-core-v"),
    "crates/providers": ("quorgi-providers", "rust-quorgi-providers-v"),
    "crates/api": ("quorgi", "rust-quorgi-v"),
    "crates/mcp": ("quorgi-mcp", "rust-quorgi-mcp-v"),
    "crates/cli": ("quorgi-cli", "rust-quorgi-cli-v"),
    "packages/esm": ("quorgi", "npm-quorgi-v"),
    "packages/desktop": ("Quorgi", "desktop-v"),
}
SEMVER = re.compile(r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?")


def command(*args, cwd=None):
    return subprocess.check_output(args, cwd=cwd, text=True).strip()


def validate_record(record):
    path = record.get("path")
    if path not in COMPONENTS:
        raise ValueError(f"Unsupported release component {path!r}.")
    version = record.get("version", "")
    if not isinstance(version, str) or not SEMVER.fullmatch(version):
        raise ValueError("A component release must have a semantic version.")
    if record.get("tag_name") != COMPONENTS[path][1] + version:
        raise ValueError("Release tag does not match its component and version.")
    if not re.fullmatch(r"[0-9a-f]{40}", record.get("sha", "")):
        raise ValueError("Release SHA must identify a full commit.")
    return {key: record[key] for key in ("path", "tag_name", "sha", "version")}


def outputs(records):
    records = [validate_record(record) for record in records]
    if len({record["path"] for record in records}) != len(records):
        raise ValueError("Each component may be delivered once per run.")
    by_path = {record["path"]: record for record in records}
    values = {
        "components": records,
        "rust": [by_path[path] for path in COMPONENTS if path.startswith("crates/") and path in by_path],
        "npm": by_path.get("packages/esm"),
        "desktop": by_path.get("packages/desktop"),
    }
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        for name, value in values.items():
            destination.write(f"{name}={json.dumps(value, separators=(',', ':'))}\n")


def select():
    outputs(json.loads(os.environ["RELEASE_COMPONENTS"]))


def approved_release(record, source):
    record = validate_record(record)
    if "-" in record["version"].split("+", 1)[0]:
        raise ValueError("Stable delivery requires a version without a prerelease suffix.")
    release = json.loads(command("gh", "release", "view", record["tag_name"], "--json", "tagName,isDraft,isPrerelease"))
    if release["isPrerelease"]:
        raise ValueError("Stable delivery cannot use a GitHub prerelease.")
    if release["isDraft"] or release["tagName"] != record["tag_name"]:
        raise ValueError("Delivery requires an existing published component release.")
    sha = command("git", "rev-parse", f"refs/tags/{record['tag_name']}^{{commit}}", cwd=source)
    if sha != record["sha"]:
        raise ValueError("The release tag moved away from its approved commit.")
    subprocess.run(["git", "merge-base", "--is-ancestor", sha, "refs/remotes/origin/main"], cwd=source, check=True)
    subprocess.run(["git", "checkout", "--detach", sha], cwd=source, check=True)
    path = Path(source) / record["path"]
    if record["path"].startswith("crates/"):
        manifest = tomllib.loads((path / "Cargo.toml").read_text())["package"]
        version = manifest["version"]
        if manifest["name"] != COMPONENTS[record["path"]][0]:
            raise ValueError("Crate name does not match its release component.")
    else:
        filename = "package.json" if record["path"] == "packages/esm" else "mygo.json"
        version = json.loads((path / filename).read_text())["version"]
    if version != record["version"]:
        raise ValueError("The released manifest version does not match the tag.")
    return record


def expected_release_batch(source, sha):
    """Read the complete release intent from a commit's manifest version diff."""
    manifest_path = ".release-please-manifest.json"
    parents = command("git", "rev-list", "--parents", "-n", "1", sha, cwd=source).split()
    if len(parents) < 2:
        return []
    if not command("git", "ls-tree", "--name-only", parents[1], "--", manifest_path, cwd=source):
        # Introducing the manifest records the migration baseline, not a release.
        return []
    before = json.loads(command("git", "show", f"{parents[1]}:{manifest_path}", cwd=source))
    after = json.loads(command("git", "show", f"{sha}:{manifest_path}", cwd=source))
    records = []
    for path, version in after.items():
        if before.get(path) == version:
            continue
        if path not in COMPONENTS:
            raise ValueError(f"Unknown component in release manifest: {path}.")
        record = validate_record({"path": path, "tag_name": COMPONENTS[path][1] + version, "sha": sha, "version": version})
        if "-" in version.split("+", 1)[0]:
            raise ValueError("Stable release manifest cannot select a prerelease.")
        records.append(record)
    return records


def release_batch(source, sha):
    records = expected_release_batch(source, sha)
    for record in records:
        approved_release(record, source)
    return records


def recover(source):
    path = os.environ["INPUT_COMPONENT"]
    if path not in COMPONENTS:
        raise ValueError("Choose a supported component to recover.")
    tag = os.environ["INPUT_TAG"]
    prefix = COMPONENTS[path][1]
    if not tag.startswith(prefix):
        raise ValueError("Recovery tag must belong to the selected component.")
    sha = command("git", "rev-parse", f"refs/tags/{tag}^{{commit}}", cwd=source)
    record = {"path": path, "tag_name": tag, "sha": sha, "version": tag[len(prefix):]}
    approved_release(record, source)
    records = release_batch(source, sha)
    if validate_record(record) not in records:
        raise ValueError("The selected stable release is missing from its release batch.")
    outputs(records)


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
    if len(by_path) != len(records) or any(path not in COMPONENTS or not path.startswith("crates/") for path in by_path):
        raise ValueError("Rust delivery accepts distinct Rust components only.")
    for path in COMPONENTS:
        if path not in by_path:
            continue
        record = approved_release(by_path[path], source)
        name = COMPONENTS[path][0]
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
    with tarfile.open(tarball, "r:gz") as archive:
        manifests = [member for member in archive if member.name == "package/package.json"]
        if len(manifests) != 1 or not manifests[0].isfile() or manifests[0].size > 1024 * 1024:
            raise ValueError("The npm tarball must contain one regular package.json.")
        manifest = json.load(archive.extractfile(manifests[0]))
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


def main():
    mode = sys.argv[1]
    if mode == "select":
        select()
    elif mode == "recover":
        recover(sys.argv[2])
    elif mode == "verify":
        approved_release(json.loads(os.environ["RELEASE_RECORD"]), sys.argv[2])
    elif mode == "verify-desktop":
        tag = os.environ["RELEASE_TAG"]
        record = {"path": "packages/desktop", "tag_name": tag, "sha": os.environ["RELEASE_SHA"], "version": tag.removeprefix("desktop-v")}
        approved_release(record, sys.argv[2])
        with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
            destination.write(f"version={record['version']}\n")
    elif mode == "publish-rust":
        publish_rust(sys.argv[2])
    elif mode == "publish-npm":
        publish_npm(sys.argv[2])
    elif mode == "verify-npm":
        npm_tarball(sys.argv[2])
    else:
        raise ValueError("Unknown release delivery operation.")


if __name__ == "__main__":
    main()
