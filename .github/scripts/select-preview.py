"""Select staging packages by comparing two Git trees and following local dependencies."""

import json
from functools import cache
from pathlib import Path
import posixpath
import subprocess
import sys
import tomllib


CONFIG = Path(__file__).resolve().parents[2] / "release-please-config.json"
CONFIGURATION = json.loads(CONFIG.read_text())
PACKAGES = CONFIGURATION["packages"]
RUST = {path for path, config in PACKAGES.items() if config["release-type"] == "rust"}
CLI = "crates/cli"
DESKTOP = "packages/desktop"
NPM = "packages/esm"
SHARED_BUILD_FILES = {
    "mise.toml", "release-please-config.json", ".github/workflows/staging.yml",
    ".github/release-please/prepare-preview.cjs", ".github/release-please/package.json",
    ".github/release-please/package-lock.json",
}


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args])


def commit_id(repo, ref):
    result = subprocess.run(["git", "-C", repo, "rev-parse", "--verify", "--quiet", "--end-of-options",
                             f"{ref}^{{commit}}"], capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else None


def comparison_base(repo, before, main):
    if before and before != "0" * 40:
        # A force push may detach the previous head. Without that tree a
        # comparison with main could miss a rollback, so rebuild the snapshot.
        return commit_id(repo, before)
    for ref in ("refs/remotes/origin/release", "refs/tags/v0.2.2", main):
        result = subprocess.run(["git", "-C", repo, "merge-base", ref, "HEAD"],
                                capture_output=True, text=True)
        if result.returncode == 0:
            return result.stdout.strip()
    return None


def changed_files(repo, base, *paths):
    data = git(repo, "diff", "--no-renames", "--name-only", "-z", base, "HEAD", "--", *paths)
    return set(data.decode(errors="surrogateescape").split("\0")) - {""}


def rust_dependencies(repo):
    dependencies = {}
    for path in RUST:
        manifest = tomllib.loads(git(repo, "show", f"HEAD:{path}/Cargo.toml").decode())
        local = set()
        for table in (manifest, *manifest.get("target", {}).values()):
            for group in ("dependencies", "build-dependencies", "dev-dependencies"):
                for spec in table.get(group, {}).values():
                    if isinstance(spec, dict) and "path" in spec:
                        local.add(posixpath.normpath(posixpath.join(path, spec["path"])))
        dependencies[path] = local & RUST
    return dependencies


def consumers(dependencies, selected):
    affected = set(selected)
    while True:
        adjacent = {path for path, needs in dependencies.items() if affected & needs}
        if adjacent <= affected:
            return affected
        affected.update(adjacent)


def affected_paths(repo, files, selected):
    if SHARED_BUILD_FILES & files:
        return set(PACKAGES)

    selected = set(selected)
    for path in files:
        for component in PACKAGES:
            if path.startswith(component + "/"):
                relative = path[len(component) + 1:]
                if component in RUST and relative.startswith("tests/"):
                    continue  # Workspace manifests exclude integration tests from .crate files.
                if component == NPM and relative.startswith("test/"):
                    continue
                if component == DESKTOP and relative.endswith("_test.go"):
                    continue
                selected.add(component)
        if path in {"Cargo.toml", "rust-toolchain", "rust-toolchain.toml"} or path.startswith(".cargo/"):
            selected.update(RUST)
        if path == "Cargo.lock":
            selected.add(CLI)

    if selected & RUST:
        dependencies = rust_dependencies(repo)
        selected = consumers(dependencies, selected)
        if CLI in selected:
            selected.add(DESKTOP)
        if not RUST <= selected and not {"README.md", "LICENSE"} & files:
            selected = include_unreleased_dependencies(repo, selected, dependencies)
    # These files are incorporated into each source archive; they do not change
    # the executable bundled by the desktop build.
    if {"README.md", "LICENSE"} & files:
        selected.update(RUST)
    return selected


def include_unreleased_dependencies(repo, selected, dependencies):
    """A .crate resolves dependencies from the registry after path requirements are stripped."""
    prerequisites = {path: {crate for crate, needs in dependencies.items() if path in needs}
                     for path in dependencies}
    needed = consumers(prerequisites, selected & RUST)
    if needed <= selected:
        return selected

    versions = json.loads(git(repo, "show", "HEAD:.release-please-manifest.json"))

    @cache
    def inputs_changed_since(ref):
        return changed_files(repo, ref, "Cargo.toml", "crates")

    changed = set()
    for path in needed - selected:
        released = commit_id(repo, f"refs/tags/{PACKAGES[path]['component']}-v{versions[path]}")
        if released is None and versions[path] == "0.2.1":
            released = commit_id(repo, CONFIGURATION["bootstrap-sha"])
        if released is None:
            changed.add(path)
            continue
        files = inputs_changed_since(released)
        if "Cargo.toml" in files or any(f.startswith(path + "/") and
                                        not f.startswith(path + "/tests/") for f in files):
            changed.add(path)
    # Include intermediate packages too: their published manifests reference
    # stable siblings, while the current source needs the changed prerequisites.
    return selected | (needed & consumers(dependencies, changed))


def select(repo, before, main):
    base = comparison_base(repo, before, main)
    if base is None:
        return list(PACKAGES)
    files = changed_files(repo, base)
    versions_changed = set()
    if ".release-please-manifest.json" in files:
        def versions(ref):
            path = ".release-please-manifest.json"
            if not git(repo, "ls-tree", "--name-only", ref, "--", path):
                return {}
            return json.loads(git(repo, "show", f"{ref}:{path}"))

        old, new = versions(base), versions("HEAD")
        versions_changed = {path for path in PACKAGES if old.get(path) != new.get(path)}
    selected = affected_paths(repo, files, versions_changed)
    return [path for path in PACKAGES if path in selected]


if __name__ == "__main__":
    print(json.dumps(select(*sys.argv[1:]), separators=(",", ":")))
