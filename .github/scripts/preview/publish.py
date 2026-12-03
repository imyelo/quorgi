"""Validate preview identities and assets, then publish immutable prereleases."""

import json
import os
from pathlib import Path
import re
import subprocess
import tomllib
from urllib.parse import quote

from package_archive import package_manifest
from release_components import COMPONENTS, crate_name
from preview.common import validate_paths
from preview.github import api


def validate_records(records, sha, ref, run_number, paths=None):
    if not re.fullmatch(r"staging/[0-9A-Za-z-]+", ref) or not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ValueError("Invalid immutable staging source identity.")
    paths = validate_paths(list(COMPONENTS) if paths is None else paths)
    if not isinstance(records, list) or len(records) != len(paths) or {record["path"] for record in records} != set(paths):
        raise ValueError("Preview identities must match the exact selected component paths.")
    suffix = f"-{ref.removeprefix('staging/')}.{run_number}"
    for record in records:
        component = COMPONENTS[record["path"]]
        if (
            record["component"] != component or record["sha"] != sha
            or not re.fullmatch(r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)" + re.escape(suffix), record["version"])
            or record["tag_name"] != f"{component}-v{record['version']}"
        ):
            raise ValueError("A preview tag must match its known component, channel, run and source SHA.")


def assets_for(record, root):
    component = COMPONENTS[record["path"]]
    version = record["version"]
    if record["path"].startswith("crates/"):
        name = crate_name(record["path"])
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


def publish(directory):
    records = json.loads(os.environ["PREVIEW_COMPONENTS"])
    sha, ref, number = (os.environ[name] for name in ("PREVIEW_SHA", "PREVIEW_REF", "PREVIEW_RUN_NUMBER"))
    paths = json.loads(os.environ.get("PREVIEW_PATHS", json.dumps(list(COMPONENTS))))
    validate_records(records, sha, ref, number, paths)
    root = Path(directory).resolve()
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
