"""Validate stable component identities and approved release batches."""

import json
from pathlib import Path
import re
import subprocess
import tomllib

from release_components import COMPONENTS, crate_name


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
    if record.get("tag_name") != f"{COMPONENTS[path]}-v{version}":
        raise ValueError("Release tag does not match its component and version.")
    if not re.fullmatch(r"[0-9a-f]{40}", record.get("sha", "")):
        raise ValueError("Release SHA must identify a full commit.")
    return {key: record[key] for key in ("path", "tag_name", "sha", "version")}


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
        if manifest["name"] != crate_name(record["path"]):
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
        record = validate_record({"path": path, "tag_name": f"{COMPONENTS[path]}-v{version}", "sha": sha, "version": version})
        if "-" in version.split("+", 1)[0]:
            raise ValueError("Stable release manifest cannot select a prerelease.")
        records.append(record)
    return records


def release_batch(source, sha):
    records = expected_release_batch(source, sha)
    for record in records:
        approved_release(record, source)
    return records
