"""Shared preview plan validation and GitHub Actions outputs."""

import os

from release_components import COMPONENTS


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a") as destination:
        destination.write(f"{name}={value}\n")


def validate_paths(paths):
    if not isinstance(paths, list) or len(paths) > len(COMPONENTS) or any(not isinstance(path, str) or path not in COMPONENTS for path in paths):
        raise ValueError("Preview selection must be an array of known component paths.")
    if len(set(paths)) != len(paths):
        raise ValueError("Preview selection must contain each component once.")
    return [path for path in COMPONENTS if path in paths]
