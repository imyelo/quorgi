"""Plan delivery jobs and verify approved component sources."""

import json
import os
from pathlib import Path
import tomllib

from release_components import COMPONENTS, RUST
from . import records


def outputs(releases):
    releases = [records.validate_record(record) for record in releases]
    if len({record["path"] for record in releases}) != len(releases):
        raise ValueError("Each component may be delivered once per run.")
    by_path = {record["path"]: record for record in releases}
    values = {
        "components": releases,
        "rust": [by_path[path] for path in COMPONENTS if path in RUST and path in by_path],
        "npm": by_path.get("packages/esm"),
        "desktop": by_path.get("packages/desktop"),
    }
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        for name, value in values.items():
            destination.write(f"{name}={json.dumps(value, separators=(',', ':'))}\n")


def select():
    outputs(json.loads(os.environ["RELEASE_COMPONENTS"]))


def recover(source):
    path = os.environ["INPUT_COMPONENT"]
    if path not in COMPONENTS:
        raise ValueError("Choose a supported component to recover.")
    tag = os.environ["INPUT_TAG"]
    prefix = COMPONENTS[path] + "-v"
    if not tag.startswith(prefix):
        raise ValueError("Recovery tag must belong to the selected component.")
    sha = records.command("git", "rev-parse", f"refs/tags/{tag}^{{commit}}", cwd=source)
    record = {"path": path, "tag_name": tag, "sha": sha, "version": tag[len(prefix):]}
    records.approved_release(record, source)
    batch = records.release_batch(source, sha)
    if records.validate_record(record) not in batch:
        raise ValueError("The selected stable release is missing from its release batch.")
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        destination.write(f"components={json.dumps(batch, separators=(',', ':'))}\n")


def verify(source):
    records.approved_release(json.loads(os.environ["RELEASE_RECORD"]), source)


def verify_desktop(source):
    tag = os.environ["RELEASE_TAG"]
    record = {
        "path": "packages/desktop",
        "tag_name": tag,
        "sha": os.environ["RELEASE_SHA"],
        "version": tag.removeprefix("desktop-v"),
    }
    records.approved_release(record, source)
    settings = desktop_signing_settings(source)
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        destination.write(f"version={record['version']}\n")
        for name, value in settings.items():
            destination.write(f"{name}={value}\n")


def desktop_signing_settings(source):
    config = tomllib.loads((Path(source) / "mise.release.toml").read_text())["env"]
    names = {
        "signing-identity": "QUORGI_MACOS_SIGNING_IDENTITY",
        "notary-profile": "QUORGI_MACOS_NOTARY_PROFILE",
    }
    settings = {}
    for output, name in names.items():
        value = config.get(name)
        if not isinstance(value, str) or any(ord(char) < 32 or ord(char) == 127 for char in value):
            raise ValueError(f"{name} must be a single-line literal string.")
        settings[output] = value
    return settings
