"""Select preview components using mise's native affected-project queries."""

from graphlib import TopologicalSorter
import json
import subprocess
import sys
import tomllib

from release_components import COMPONENTS, CONFIG, RUST


RELEASE_INPUTS = ("README.md", "LICENSE", "Cargo.lock", ".release-please-manifest.json")


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args])


def commit_id(repo, ref):
    result = subprocess.run(["git", "-C", str(repo), "rev-parse", "--verify", "--quiet", "--end-of-options",
                             f"{ref}^{{commit}}"], capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else None


def is_ancestor(repo, base):
    result = subprocess.run(["git", "-C", str(repo), "merge-base", "--is-ancestor", base, "HEAD"])
    if result.returncode not in (0, 1):
        result.check_returncode()
    return result.returncode == 0


def comparison_base(repo, before, main):
    if before and before != "0" * 40:
        base = commit_id(repo, before)
        # Native affected queries compare merge bases. Rebuild a force-pushed
        # snapshot when that comparison could omit files reverted from before.
        return base if base and is_ancestor(repo, base) else None
    for ref in ("refs/remotes/origin/release", "refs/tags/v0.2.2", main):
        result = subprocess.run(["git", "-C", str(repo), "merge-base", ref, "HEAD"],
                                capture_output=True, text=True)
        if result.returncode == 0:
            return result.stdout.strip()
    return None


def changed_release_inputs(repo, base):
    data = git(repo, "diff", "--no-renames", "--name-only", base, "HEAD", "--", *RELEASE_INPUTS)
    return set(data.decode().splitlines())


def mise(repo, *args):
    return json.loads(subprocess.check_output(["mise", "-C", str(repo), *args]))


def project_ancestry(repo):
    projects = mise(repo, "tasks", "graph", "--json")["projects"]
    roots = {project["id"]: project["root"] for project in projects}
    if len(projects) != len(COMPONENTS) or len(roots) != len(COMPONENTS) or set(roots.values()) != set(COMPONENTS):
        raise ValueError("The mise project graph must match the canonical release component paths.")
    dependencies = {
        project["root"]: {roots[dependency] for dependency in project["dependencies"]}
        for project in projects
    }
    ancestry = {}
    for path in TopologicalSorter(dependencies).static_order():
        ancestry[path] = {path}.union(*(ancestry[dependency] for dependency in dependencies[path]))
    return roots, ancestry


def affected_projects(repo, base, roots):
    result = mise(repo, "run", "--affected", "--affected-json", "--affected-committed",
                  "--affected-base", base, "--affected-head", "HEAD", "check")
    selected = set()
    for project in result["projects"]:
        if roots.get(project["id"]) != project["root"]:
            raise ValueError("An affected mise project has an unexpected component path.")
        selected.add(project["root"])
    return selected


def manifest_versions(repo, ref):
    path = ".release-please-manifest.json"
    if not git(repo, "ls-tree", "--name-only", ref, "--", path):
        return {}
    return json.loads(git(repo, "show", f"{ref}:{path}"))


def include_unreleased_dependencies(repo, selected, ancestry):
    needed = set().union(*(ancestry[path] for path in selected & RUST)) & RUST
    versions = manifest_versions(repo, "HEAD")
    changed = set()
    for path in needed - selected:
        released = commit_id(repo, f"refs/tags/{COMPONENTS[path]}-v{versions[path]}")
        if released is None and versions[path] == "0.2.1":
            released = commit_id(repo, CONFIG["bootstrap-sha"])
        # Compare the crate's source with its published tree. A CI-only change
        # since that release does not make a registry dependency obsolete.
        if released is None or git(repo, "diff", "--name-only", "--no-renames", released, "HEAD", "--",
                                   "Cargo.toml", path, f":(exclude){path}/tests/**"):
            changed.add(path)
    # mise identifies changed prerequisites and their consumers. Keep every
    # needed intermediate whose published manifest would reference stable code.
    return selected | {path for path in needed if ancestry[path] & changed}


def select(repo, before, main):
    # Older staging snapshots may predate native mise project configuration and
    # even the workflow step that installs mise. Their safe fallback is a full build.
    if not git(repo, "ls-tree", "--name-only", "HEAD", "--", "mise.toml"):
        return list(COMPONENTS)
    config = tomllib.loads(git(repo, "show", "HEAD:mise.toml").decode())
    if "monorepo_root" not in config:
        return list(COMPONENTS)
    if config["monorepo_root"] is not True:
        raise ValueError("Preview selection requires monorepo_root = true.")
    base = comparison_base(repo, before, main)
    if base is None:
        return list(COMPONENTS)
    roots, ancestry = project_ancestry(repo)
    files = changed_release_inputs(repo, base)
    seeds = {"crates/cli"} if "Cargo.lock" in files else set()
    if ".release-please-manifest.json" in files:
        old, new = manifest_versions(repo, base), manifest_versions(repo, "HEAD")
        seeds.update(path for path in COMPONENTS if old.get(path) != new.get(path))
    selected = affected_projects(repo, base, roots) | {path for path in COMPONENTS if ancestry[path] & seeds}
    # README and LICENSE ship in Rust source archives without changing the
    # executable. Their changes do not require a desktop bundle on their own.
    if {"README.md", "LICENSE"} & files:
        selected.update(RUST)
    elif selected & RUST and not RUST <= selected:
        selected = include_unreleased_dependencies(repo, selected, ancestry)
    return [path for path in COMPONENTS if path in selected]


if __name__ == "__main__":
    print(json.dumps(select(*sys.argv[1:]), separators=(",", ":")))
