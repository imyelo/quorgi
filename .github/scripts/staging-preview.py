#!/usr/bin/env python3
"""Validate staging provenance and publish preview files as data."""

import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from urllib.parse import quote


COMPONENTS = {
    "crates/core": ("rust-quorgi-core", "quorgi-core"),
    "crates/providers": ("rust-quorgi-providers", "quorgi-providers"),
    "crates/api": ("rust-quorgi", "quorgi"),
    "crates/mcp": ("rust-quorgi-mcp", "quorgi-mcp"),
    "crates/cli": ("rust-quorgi-cli", "quorgi-cli"),
    "packages/esm": ("npm-quorgi", "quorgi"),
    "packages/desktop": ("desktop", "Quorgi"),
}
MANIFESTS = [
    "Cargo.toml", "Cargo.lock", "release-please-config.json", ".release-please-manifest.json",
    *(f"{path}/Cargo.toml" for path in COMPONENTS if path.startswith("crates/")),
    "packages/esm/package.json", "packages/esm/package-lock.json", "packages/desktop/mygo.json",
]


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def api(path, missing_ok=False):
    result = subprocess.run(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"], capture_output=True, text=True)
    if result.returncode:
        if missing_ok and "HTTP 404" in result.stderr:
            return None
        raise RuntimeError(f"Could not read GitHub {path}.")
    return json.loads(result.stdout)


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        destination.write(f"{name}={value}\n")


def snapshot():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["workflow_run"]
    run = api(f"actions/runs/{event['id']}")
    workflow = api("actions/workflows/staging.yml")
    repository = os.environ["GITHUB_REPOSITORY"]
    if (
        run["workflow_id"] != workflow["id"] or run["event"] != "push"
        or run["status"] != "completed" or run["conclusion"] != "success"
        or run["head_repository"]["full_name"] != repository
        or run["head_sha"] != event["head_sha"]
        or run["run_attempt"] != event["run_attempt"]
        or not re.fullmatch(r"staging/[0-9A-Za-z-]+", run["head_branch"])
        or not re.fullmatch(r"[0-9a-f]{40}", run["head_sha"])
    ):
        raise ValueError("Only a successful same-repository staging build may publish previews.")
    commit = api(f"git/commits/{run['head_sha']}")
    tree = api(f"git/trees/{commit['tree']['sha']}?recursive=1")
    if tree.get("truncated"):
        raise ValueError("The source tree is incomplete.")
    entries = {entry["path"]: entry for entry in tree["tree"]}
    root = Path(tempfile.mkdtemp(prefix="preview-manifests-", dir=os.environ["RUNNER_TEMP"]))
    for path in MANIFESTS:
        entry = entries[path]
        if entry["type"] != "blob" or entry["mode"] not in ("100644", "100755"):
            raise ValueError("Preview manifests must be regular files in the source commit.")
        blob = api(f"git/blobs/{entry['sha']}")
        if blob["encoding"] != "base64":
            raise ValueError("Unexpected source blob encoding.")
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(base64.b64decode(blob["content"]))
    pages = json.loads(gh("api", f"repos/{repository}/actions/runs/{run['id']}/artifacts", "--paginate", "--slurp"))
    artifacts = [artifact for page in pages for artifact in page["artifacts"]]
    for kind in ("packages", "desktop-macos", "desktop-linux"):
        matches = []
        for artifact in artifacts:
            match = re.fullmatch(rf"preview-{re.escape(kind)}-([1-9][0-9]*)", artifact["name"])
            if match and not artifact["expired"] and int(match[1]) <= run["run_attempt"]:
                matches.append((int(match[1]), artifact))
        if not matches:
            raise ValueError(f"No available artifact for {kind} in this staging run.")
        attempt = max(item[0] for item in matches)
        selected = [artifact for candidate, artifact in matches if candidate == attempt]
        if len(selected) != 1:
            raise ValueError(f"Expected one immutable {kind} artifact for attempt {attempt}.")
        artifact = selected[0]
        provenance = artifact.get("workflow_run")
        if provenance and (provenance["id"] != run["id"] or provenance["head_sha"] != run["head_sha"]):
            raise ValueError("Preview artifact provenance does not match its build run.")
        output(f"{kind}-artifact", artifact["id"])
    output("snapshot", root)
    for name, value in (("sha", run["head_sha"]), ("ref", run["head_branch"]), ("run-number", run["run_number"]), ("run-id", run["id"])):
        output(name, value)


def validate_records(records, sha, ref, run_number):
    if not re.fullmatch(r"staging/[0-9A-Za-z-]+", ref) or not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ValueError("Invalid immutable staging source identity.")
    if len(records) != len(COMPONENTS) or {record["path"] for record in records} != set(COMPONENTS):
        raise ValueError("Every preview must describe the seven known components once.")
    suffix = f"-{ref.removeprefix('staging/')}.{run_number}"
    for record in records:
        component, _ = COMPONENTS[record["path"]]
        if (
            record["component"] != component or record["sha"] != sha
            or not re.fullmatch(r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)" + re.escape(suffix), record["version"])
            or record["tag_name"] != f"{component}-v{record['version']}"
        ):
            raise ValueError("A preview tag must match its known component, channel, run and source SHA.")


def package_manifest(path, member_name):
    with tarfile.open(path, "r:gz") as archive:
        matches = [member for member in archive if member.name == member_name]
        if len(matches) != 1 or not matches[0].isfile() or matches[0].size > 1024 * 1024:
            raise ValueError("Expected one regular package manifest in the preview archive.")
        return archive.extractfile(matches[0]).read()


def assets_for(record, root):
    component, name = COMPONENTS[record["path"]]
    version = record["version"]
    if record["path"].startswith("crates/"):
        archive = root / "packages" / component / f"{name}-{version}.crate"
        assets = [archive]
    elif record["path"] == "packages/esm":
        archive = root / "packages" / component / f"quorgi-{version}.tgz"
        assets = [archive]
    else:
        # MyGo translates SemVer prereleases for the native package formats.
        stable, prerelease = version.split("-", 1)
        deb_version = stable + "~" + prerelease.replace("-", ".")
        rpm_version = stable + "~" + prerelease.replace("-", "_")
        assets = [
            root / "desktop-macos" / f"quorgi-{version}.dmg",
            root / "desktop-linux" / f"quorgi-{version}-linux-amd64.tar.gz",
            root / "desktop-linux" / f"quorgi_{deb_version}_amd64.deb",
            root / "desktop-linux" / f"quorgi-{rpm_version}-1.x86_64.rpm",
            root / "desktop-linux" / "install.sh",
            root / "desktop-linux" / "PKGBUILD",
        ]
    if any(not asset.resolve().is_relative_to(root.resolve()) or asset.is_symlink() or not asset.is_file() for asset in assets):
        raise ValueError(f"Expected regular preview files for {component}.")
    if len({asset.name for asset in assets}) != len(assets):
        raise ValueError("Preview asset names must be distinct within each release.")
    if record["path"].startswith("crates/"):
        manifest = tomllib.loads(package_manifest(archive, f"{name}-{version}/Cargo.toml").decode())["package"]
        if manifest["name"] != name or manifest["version"] != version:
            raise ValueError("The Rust source package does not contain its preview version.")
    elif record["path"] == "packages/esm":
        manifest = json.loads(package_manifest(archive, "package/package.json"))
        if manifest["name"] != "quorgi" or manifest["version"] != version:
            raise ValueError("The npm package does not contain its preview version.")
    return assets


def tag_sha(tag, missing_ok=False):
    response = api(f"git/ref/tags/{quote(tag, safe='')}", missing_ok=missing_ok)
    if response is None:
        return None
    reference = response["object"]
    while reference["type"] == "tag":
        reference = api(f"git/tags/{reference['sha']}")["object"]
    if reference["type"] != "commit":
        raise ValueError("The preview tag does not identify a commit.")
    return reference["sha"]


def publish():
    records = json.loads(os.environ["PREVIEW_COMPONENTS"])
    sha, ref, number = (os.environ[name] for name in ("PREVIEW_SHA", "PREVIEW_REF", "PREVIEW_RUN_NUMBER"))
    validate_records(records, sha, ref, number)
    root = Path(sys.argv[2]).resolve()
    # Validate the entire delivery before creating the first prerelease.
    deliveries = [(record, assets_for(record, root)) for record in records]
    for record, assets in deliveries:
        tag = record["tag_name"]
        release = api(f"releases/tags/{quote(tag, safe='')}", missing_ok=True)
        if release is None:
            if tag_sha(tag, missing_ok=True) not in (None, sha):
                raise ValueError("An existing preview tag must retain its immutable source SHA.")
            notes = f"Preview of `{record['path']}` from `{ref}` at `{sha}`.\n\nBuild run: https://github.com/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['PREVIEW_RUN_ID']}\n\nDesktop previews use ad-hoc signing. Rust assets contain source packages.\n"
            subprocess.run(["gh", "release", "create", tag, "--target", sha, "--prerelease", "--latest=false", "--title", tag, "--notes", notes], check=True)
            release = api(f"releases/tags/{quote(tag, safe='')}")
        if release["draft"] or not release["prerelease"] or tag_sha(tag) != sha:
            raise ValueError("An existing preview release must retain its prerelease status and immutable source SHA.")
        existing = {asset["name"] for asset in release["assets"]}
        # Retries fill missing files without replacing assets from this version.
        for asset in assets:
            if asset.name not in existing:
                subprocess.run(["gh", "release", "upload", tag, str(asset)], check=True)


if __name__ == "__main__":
    if sys.argv[1] == "snapshot":
        snapshot()
    elif sys.argv[1] == "publish":
        publish()
    else:
        raise ValueError("Unknown staging delivery operation.")
