"""Validate staging runs and artifacts before reading preview source data."""

import base64
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import zipfile

from release_components import COMPONENTS, RUST
from preview.common import output, validate_paths
from preview.github import api, gh


MANIFESTS = [
    "Cargo.lock", ".release-please-manifest.json",
    *(f"{path}/Cargo.toml" for path in COMPONENTS if path in RUST),
    "packages/esm/package.json", "packages/esm/package-lock.json", "packages/desktop/mygo.json",
]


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
