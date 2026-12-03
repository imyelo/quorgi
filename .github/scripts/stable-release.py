#!/usr/bin/env python3
"""Advance the stable release branch after an entire delivery batch succeeds."""

import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.error
import urllib.request

spec = importlib.util.spec_from_file_location("delivery", Path(__file__).with_name("deliver-release.py"))
delivery = importlib.util.module_from_spec(spec)
spec.loader.exec_module(delivery)


def ancestor(source, older, newer):
    result = subprocess.run(["git", "merge-base", "--is-ancestor", older, newer], cwd=source)
    if result.returncode not in (0, 1):
        raise RuntimeError("Cannot compare the stable release commits.")
    return result.returncode == 0


def latest_commit(source, records):
    candidate = records[0]["sha"]
    for record in records[1:]:
        sha = record["sha"]
        if ancestor(source, candidate, sha):
            candidate = sha
        elif not ancestor(source, sha, candidate):
            raise ValueError("Released commits must share the protected main history.")
    return candidate


def verify_batches(source, records):
    records = [delivery.validate_record(record) for record in records]
    if not records:
        return records
    if len({record["path"] for record in records}) != len(records):
        raise ValueError("Stable delivery requires distinct components.")
    for record in records:
        delivery.approved_release(record, source)
    for sha in {record["sha"] for record in records}:
        expected = {record["tag_name"] for record in delivery.release_batch(source, sha)}
        delivered = {record["tag_name"] for record in records if record["sha"] == sha}
        if expected != delivered:
            raise ValueError("Deliver the entire stable release batch before advancing release.")
    return records


def require_delivery_order(source, current, candidate, delivered_shas):
    revision = f"{current}..{candidate}" if current else candidate
    commits = delivery.command("git", "rev-list", "--first-parent", "--reverse", revision, "--", ".release-please-manifest.json", cwd=source).splitlines()
    for sha in commits:
        if sha not in delivered_shas and delivery.expected_release_batch(source, sha):
            raise ValueError(f"Recover the earlier undelivered release batch at {sha} first.")


def github_api(path, *, method="GET", data=None):
    repository = os.environ["GITHUB_REPOSITORY"]
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValueError("Invalid GitHub repository.")
    request = urllib.request.Request(
        f"{os.environ.get('GITHUB_API_URL', 'https://api.github.com')}/repos/{repository}/{path}",
        data=None if data is None else json.dumps(data).encode(),
        method=method,
        headers={
            "Authorization": f"Bearer {os.environ['GH_TOKEN']}",
            "Accept": "application/vnd.github+json",
            "Content-Type": "application/json",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def advance(source, candidate, delivered_shas):
    for _ in range(3):
        try:
            current = github_api("git/ref/heads/release")["object"]["sha"]
        except urllib.error.HTTPError as error:
            if error.code != 404:
                raise
            error.close()
            current = None
        if current == candidate:
            print(f"release already points to {candidate}.")
            return
        if current is not None:
            if ancestor(source, candidate, current):
                print("release already points to a later delivered commit.")
                return
            if not ancestor(source, current, candidate):
                raise ValueError("Refusing to move a divergent release branch.")
        require_delivery_order(source, current, candidate, delivered_shas)
        try:
            if current is None:
                result = github_api("git/refs", method="POST", data={"ref": "refs/heads/release", "sha": candidate})
            else:
                result = github_api("git/refs/heads/release", method="PATCH", data={"sha": candidate, "force": False})
        except urllib.error.HTTPError as error:
            if error.code not in (409, 422):
                raise
            error.close()
            # Another attempt may have created or fast-forwarded the ref.
            continue
        if result["object"]["sha"] != candidate:
            raise RuntimeError("GitHub returned an unexpected stable branch commit.")
        print(f"release now points to delivered commit {candidate}.")
        return
    raise RuntimeError("Could not advance release after concurrent ref updates.")


def main():
    if os.environ.get("GITHUB_REF") != "refs/heads/main" or os.environ.get("GITHUB_REF_PROTECTED") != "true":
        raise ValueError("Stable advancement requires protected main.")
    records = verify_batches(sys.argv[1], json.loads(os.environ["RELEASE_COMPONENTS"]))
    if not records:
        print("No delivered releases; release is unchanged.")
        return
    advance(sys.argv[1], latest_commit(sys.argv[1], records), {record["sha"] for record in records})


if __name__ == "__main__":
    main()
