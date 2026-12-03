"""Offline regression checks for the privileged staging publisher."""

import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch


sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("preview", Path(__file__).with_name("staging-preview.py"))
preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(preview)


class StagingPreviewTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.sha = "a" * 40
        self.records = [
            {"path": path, "component": component, "tag_name": f"{component}-v1.2.3-preview.12", "version": "1.2.3-preview.12", "sha": self.sha}
            for path, (component, _) in preview.COMPONENTS.items()
        ]
        self.run = {
            "id": 55, "workflow_id": 9, "event": "push", "status": "completed",
            "conclusion": "success", "head_repository": {"full_name": "owner/repo"},
            "head_sha": self.sha, "head_branch": "staging/preview",
            "run_number": 12, "run_attempt": 2,
        }
        self.artifacts = [
            {"id": 10, "name": "preview-packages-1", "expired": False},
            {"id": 20, "name": "preview-desktop-macos-1", "expired": False},
            {"id": 21, "name": "preview-desktop-macos-2", "expired": False},
            {"id": 30, "name": "preview-desktop-linux-1", "expired": False},
            {"id": 40, "name": "preview-packages-3", "expired": False},
        ]
        event = self.root / "event.json"
        event.write_text(json.dumps({"workflow_run": {"id": 55, "head_sha": self.sha, "run_attempt": 2}}))
        environment = patch.dict(os.environ, {
            "GITHUB_EVENT_PATH": str(event), "GITHUB_REPOSITORY": "owner/repo",
            "GITHUB_OUTPUT": str(self.root / "outputs"), "RUNNER_TEMP": str(self.root),
            "PREVIEW_COMPONENTS": json.dumps(self.records), "PREVIEW_SHA": self.sha,
            "PREVIEW_REF": "staging/preview", "PREVIEW_RUN_NUMBER": "12", "PREVIEW_RUN_ID": "55",
        })
        environment.start()
        self.addCleanup(environment.stop)

    def source_api(self, path, missing_ok=False):
        if path == "actions/runs/55":
            return self.run
        if path == "actions/workflows/staging.yml":
            return {"id": 9}
        if path == f"git/commits/{self.sha}":
            return {"tree": {"sha": "tree"}}
        if path == "git/trees/tree?recursive=1":
            return {"tree": [{"path": name, "sha": "blob", "type": "blob", "mode": "100644"} for name in preview.MANIFESTS]}
        if path == "git/blobs/blob":
            return {"encoding": "base64", "content": "e30="}
        self.fail(f"Unexpected GitHub read: {path}")

    def snapshot(self):
        pages = json.dumps([{"artifacts": self.artifacts}])
        with patch.object(preview, "api", side_effect=self.source_api), patch.object(preview, "gh", return_value=pages):
            preview.snapshot()

    def test_wrong_sha_tag_is_rejected_before_release_creation(self):
        with patch.object(sys, "argv", ["preview", "publish", str(self.root)]), \
             patch.object(preview, "assets_for", return_value=[]), \
             patch.object(preview, "api", side_effect=[None, {"object": {"type": "commit", "sha": "b" * 40}}]), \
             patch.object(preview.subprocess, "run") as mutation:
            with self.assertRaisesRegex(ValueError, "immutable source SHA"):
                preview.publish()
            mutation.assert_not_called()

    def test_stable_tag_is_rejected_before_github_access(self):
        self.records[0].update(version="1.2.3", tag_name="rust-quorgi-core-v1.2.3")
        with patch.dict(os.environ, {"PREVIEW_COMPONENTS": json.dumps(self.records)}), \
             patch.object(preview, "api") as api, \
             patch.object(preview.subprocess, "run") as mutation:
            with self.assertRaisesRegex(ValueError, "preview tag"):
                preview.publish()
            api.assert_not_called()
            mutation.assert_not_called()

    def test_snapshot_selects_exact_artifact_ids_across_retry_attempts(self):
        # The run-scoped API may omit optional workflow_run metadata. A rerun
        # of failed jobs can reuse successful artifacts from earlier attempts.
        self.snapshot()
        values = dict(line.split("=", 1) for line in (self.root / "outputs").read_text().splitlines())
        self.assertEqual(values["packages-artifact"], "10")
        self.assertEqual(values["desktop-macos-artifact"], "21")
        self.assertEqual(values["desktop-linux-artifact"], "30")
        self.assertEqual(values["sha"], self.sha)
        self.assertTrue(all((Path(values["snapshot"]) / path).is_file() for path in preview.MANIFESTS))

    def test_snapshot_rejects_a_different_repository_or_workflow(self):
        for field, value in (("head_repository", {"full_name": "attacker/fork"}), ("workflow_id", 10)):
            with self.subTest(field=field):
                original = self.run[field]
                self.run[field] = value
                with self.assertRaisesRegex(ValueError, "same-repository staging build"):
                    self.snapshot()
                self.run[field] = original

    def test_snapshot_rejects_present_artifact_provenance_from_another_run(self):
        self.artifacts[0]["workflow_run"] = {"id": 56, "head_sha": self.sha}
        with self.assertRaisesRegex(ValueError, "artifact provenance"):
            self.snapshot()

    def test_symlink_assets_are_rejected_before_archive_parsing(self):
        record = next(record for record in self.records if record["path"] == "packages/esm")
        outside = self.root / "outside"
        outside.mkdir()
        filename = f"quorgi-{record['version']}.tgz"
        (outside / filename).write_bytes(b"outside artifact")
        for kind in ("file", "directory"):
            with self.subTest(kind=kind):
                root = self.root / kind
                component = root / "packages" / "npm-quorgi"
                component.parent.mkdir(parents=True)
                if kind == "directory":
                    component.symlink_to(outside, target_is_directory=True)
                else:
                    component.mkdir()
                    (component / filename).symlink_to(outside / filename)
                with patch.object(preview, "package_manifest") as parser:
                    with self.assertRaisesRegex(ValueError, "regular preview files"):
                        preview.assets_for(record, root)
                    parser.assert_not_called()


if __name__ == "__main__":
    unittest.main()
