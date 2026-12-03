"""Component identities from the trusted release tooling checkout."""

import json
from pathlib import Path
import tomllib


ROOT = Path(__file__).resolve().parents[2]
CONFIG = json.loads((ROOT / "release-please-config.json").read_text())
COMPONENTS = {path: package["component"] for path, package in CONFIG["packages"].items()}
RUST = {path for path, package in CONFIG["packages"].items() if package["release-type"] == "rust"}


def crate_name(path):
    return tomllib.loads((ROOT / path / "Cargo.toml").read_text())["package"]["name"]
