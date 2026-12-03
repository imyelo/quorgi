#!/usr/bin/env python3
"""Validate staging provenance and publish preview files as data."""

import base64
import io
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
import zipfile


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


def validate_paths(paths):
    if not isinstance(paths, list) or len(paths) > len(COMPONENTS) or any(not isinstance(path, str) or path not in COMPONENTS for path in paths):
        raise ValueError("Preview selection must be an array of known component paths.")
    if len(set(paths)) != len(paths):
        raise ValueError("Preview selection must contain each component once.")
    return [path for path in COMPONENTS if path in paths]


def find_artifact(kind, run, artifacts, required=True):
    matches = []
    for artifact in artifacts:
        match = re.fullmatch(rf"preview-{re.escape(kind)}-([1-9][0-9]*)", artifact["name"])
        if match and not artifact["expired"] and int(match[1]) <= run["run_attempt"]:
            matches.append((int(match[1]), artifact))
    if not matches:
        if not required:
            return None
        raise ValueError(f"No available artifact for {kind} in this staging run.")
    attempt = max(item[0] for item in matches)
    selected = [artifact for candidate, artifact in matches if candidate == attempt]
    if len(selected) != 1:
        raise ValueError(f"Expected one immutable {kind} artifact for attempt {attempt}.")
    artifact = selected[0]
    provenance = artifact.get("workflow_run")
    if provenance and (provenance["id"] != run["id"] or provenance["head_sha"] != run["head_sha"]):
        raise ValueError("Preview artifact provenance does not match its build run.")
    return artifact


def read_plan(artifact):
    if not 0 < artifact["size_in_bytes"] <= 64 * 1024:
        raise ValueError("The preview selection artifact exceeds its size limit.")
    content = subprocess.check_output(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/artifacts/{artifact['id']}/zip"], timeout=30)
    if len(content) > 64 * 1024:
        raise ValueError("The preview selection artifact exceeds its size limit.")
    with zipfile.ZipFile(io.BytesIO(content)) as archive:
        members = archive.infolist()
        if len(members) != 1:
            raise ValueError("The preview plan must contain only a regular bounded paths.json.")
        member = members[0]
        mode = (member.external_attr >> 16) & 0o170000
        if member.filename != "paths.json" or member.file_size > 4096 or member.is_dir() or mode == 0o120000:
            raise ValueError("The preview plan must contain only a regular bounded paths.json.")
        return validate_paths(json.loads(archive.read(member)))


def selected_paths(run, artifacts):
    plan = find_artifact("plan", run, artifacts, required=False)
    if plan is None:
        return list(COMPONENTS)
    paths = read_plan(plan)
    # A retry has the same source and run identity. Its selection cannot be
    # broadened or narrowed while reusing earlier build artifacts.
    attempts = set()
    for artifact in artifacts:
        match = re.fullmatch(r"preview-plan-([1-9][0-9]*)", artifact["name"])
        if match and not artifact["expired"] and int(match[1]) <= run["run_attempt"]:
            attempts.add(int(match[1]))
    for attempt in attempts:
        previous = find_artifact("plan", {**run, "run_attempt": attempt}, artifacts)
        if previous["id"] != plan["id"] and read_plan(previous) != paths:
            raise ValueError("Preview selection must stay unchanged across attempts of one run.")
    return paths


def run_artifacts(run):
    pages = json.loads(gh("api", f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run['id']}/artifacts", "--paginate", "--slurp"))
    return [artifact for page in pages for artifact in page["artifacts"]]


def reuse_plan():
    run = api(f"actions/runs/{os.environ['GITHUB_RUN_ID']}")
    workflow = api("actions/workflows/staging.yml")
    if (
        run["id"] != int(os.environ["GITHUB_RUN_ID"])
        or run["workflow_id"] != workflow["id"] or run["event"] != "push"
        or run["head_repository"]["full_name"] != os.environ["GITHUB_REPOSITORY"]
        or run["head_sha"] != os.environ["GITHUB_SHA"]
        or run["head_branch"] != os.environ["GITHUB_REF_NAME"]
        or run["run_attempt"] != int(os.environ["GITHUB_RUN_ATTEMPT"])
    ):
        raise ValueError("A retry may only reuse its own staging run's preview plan.")
    previous = {**run, "run_attempt": run["run_attempt"] - 1}
    artifacts = run_artifacts(run)
    if find_artifact("plan", previous, artifacts, required=False) is None:
        output("found", "false")
        return
    paths = selected_paths(previous, artifacts)
    output("found", "true")
    output("paths", json.dumps(paths, separators=(",", ":")))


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
    artifacts = run_artifacts(run)
    # Runs started before partial selection was introduced produced all seven
    # packages. They still require every legacy artifact and expected asset.
    paths = selected_paths(run, artifacts)
    output("paths", json.dumps(paths, separators=(",", ":")))
    for name, value in (("sha", run["head_sha"]), ("ref", run["head_branch"]), ("run-number", run["run_number"]), ("run-id", run["id"])):
        output(name, value)
    if not paths:
        return
    kinds = []
    if any(path.startswith("crates/") or path == "packages/esm" for path in paths):
        kinds.append("packages")
    if "packages/desktop" in paths:
        kinds.extend(("desktop-macos", "desktop-linux"))
    for kind in kinds:
        output(f"{kind}-artifact", find_artifact(kind, run, artifacts)["id"])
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
    output("snapshot", root)


def validate_records(records, sha, ref, run_number, paths=None):
    if not re.fullmatch(r"staging/[0-9A-Za-z-]+", ref) or not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ValueError("Invalid immutable staging source identity.")
    paths = validate_paths(list(COMPONENTS) if paths is None else paths)
    if not isinstance(records, list) or len(records) != len(paths) or {record["path"] for record in records} != set(paths):
        raise ValueError("Preview identities must match the exact selected component paths.")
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
    paths = json.loads(os.environ.get("PREVIEW_PATHS", json.dumps(list(COMPONENTS))))
    validate_records(records, sha, ref, number, paths)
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
    if sys.argv[1] == "reuse-plan":
        reuse_plan()
    elif sys.argv[1] == "snapshot":
        snapshot()
    elif sys.argv[1] == "publish":
        publish()
    else:
        raise ValueError("Unknown staging delivery operation.")
