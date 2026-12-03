"""Offline regression checks for the privileged staging publisher."""

import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile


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
        self.plans = {}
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
        with patch.object(preview, "api", side_effect=self.source_api), \
             patch.object(preview, "gh", return_value=pages), \
             patch.object(preview, "read_plan", side_effect=lambda artifact: preview.validate_paths(self.plans[artifact["id"]])):
            preview.snapshot()

    def add_plan(self, paths, attempt=2):
        artifact = {"id": 100 + attempt, "name": f"preview-plan-{attempt}", "expired": False, "size_in_bytes": 128}
        self.artifacts.append(artifact)
        self.plans[artifact["id"]] = paths
        return artifact

    def values(self):
        return dict(line.split("=", 1) for line in (self.root / "outputs").read_text().splitlines())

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
        values = self.values()
        self.assertEqual(values["packages-artifact"], "10")
        self.assertEqual(values["desktop-macos-artifact"], "21")
        self.assertEqual(values["desktop-linux-artifact"], "30")
        self.assertEqual(values["sha"], self.sha)
        self.assertTrue(all((Path(values["snapshot"]) / path).is_file() for path in preview.MANIFESTS))

    def test_empty_selection_skips_source_snapshot_and_build_artifacts(self):
        self.artifacts = [self.add_plan([])]
        with patch.object(self, "source_api", wraps=self.source_api) as reads:
            self.snapshot()
        self.assertEqual(self.values()["paths"], "[]")
        self.assertNotIn("snapshot", self.values())
        self.assertNotIn("packages-artifact", self.values())
        self.assertFalse(any(call.args[0].startswith("git/") for call in reads.call_args_list))

    def test_partial_selection_requires_only_its_artifact_groups(self):
        for paths, kinds in ((["packages/esm"], {"packages"}), (["packages/desktop"], {"desktop-macos", "desktop-linux"})):
            with self.subTest(paths=paths):
                (self.root / "outputs").unlink(missing_ok=True)
                original = self.artifacts
                self.artifacts = [artifact for artifact in original if any(artifact["name"].startswith(f"preview-{kind}-") for kind in kinds)]
                self.add_plan(paths)
                self.snapshot()
                values = self.values()
                self.assertEqual(json.loads(values["paths"]), paths)
                self.assertEqual({kind for kind in ("packages", "desktop-macos", "desktop-linux") if f"{kind}-artifact" in values}, kinds)
                self.artifacts = original

    def test_retry_cannot_change_the_selected_component_set(self):
        self.add_plan(["packages/esm"], attempt=1)
        self.add_plan(["packages/desktop"], attempt=2)
        with self.assertRaisesRegex(ValueError, "unchanged across attempts"):
            self.snapshot()

    def retry(self):
        environment = {
            "GITHUB_RUN_ID": "55", "GITHUB_RUN_ATTEMPT": "2",
            "GITHUB_SHA": self.sha, "GITHUB_REF_NAME": "staging/preview",
        }
        with patch.dict(os.environ, environment), \
             patch.object(preview, "api", side_effect=self.source_api), \
             patch.object(preview, "gh", return_value=json.dumps([{"artifacts": self.artifacts}])), \
             patch.object(preview, "read_plan", side_effect=lambda artifact: preview.validate_paths(self.plans[artifact["id"]])):
            preview.reuse_plan()

    def test_retry_reuses_prior_empty_and_nonempty_plans(self):
        for paths in ([], ["packages/esm"]):
            with self.subTest(paths=paths):
                (self.root / "outputs").unlink(missing_ok=True)
                self.artifacts = []
                self.add_plan(paths, attempt=1)
                self.add_plan(["packages/desktop"], attempt=2)
                self.retry()
                self.assertEqual(self.values()["found"], "true")
                self.assertEqual(json.loads(self.values()["paths"]), paths)

    def test_retry_without_a_previous_plan_allows_recomputation(self):
        self.retry()
        self.assertEqual(self.values(), {"found": "false"})

    def test_retry_rejects_a_different_source_commit(self):
        self.run["head_sha"] = "b" * 40
        with self.assertRaisesRegex(ValueError, "its own staging run"):
            self.retry()

    def test_selected_desktop_requires_both_platform_artifacts(self):
        self.add_plan(["packages/desktop"])
        self.artifacts = [artifact for artifact in self.artifacts if not artifact["name"].startswith("preview-desktop-linux-")]
        with self.assertRaisesRegex(ValueError, "desktop-linux"):
            self.snapshot()

    def test_plan_from_a_different_run_is_rejected_before_reading_its_data(self):
        artifact = self.add_plan(["packages/esm"])
        artifact["workflow_run"] = {"id": 56, "head_sha": self.sha}
        with patch.object(preview, "read_plan") as read:
            with patch.object(preview, "api", side_effect=self.source_api), \
                 patch.object(preview, "gh", return_value=json.dumps([{"artifacts": self.artifacts}])):
                with self.assertRaisesRegex(ValueError, "artifact provenance"):
                    preview.snapshot()
            read.assert_not_called()

    def test_selected_identity_and_complete_assets_are_required_before_mutation(self):
        record = next(record for record in self.records if record["path"] == "packages/esm")
        with self.assertRaisesRegex(ValueError, "exact selected"):
            preview.validate_records(self.records, self.sha, "staging/preview", "12", ["packages/esm"])
        with patch.dict(os.environ, {"PREVIEW_PATHS": '["packages/esm"]', "PREVIEW_COMPONENTS": json.dumps([record])}), \
             patch.object(sys, "argv", ["preview", "publish", str(self.root)]), \
             patch.object(preview, "api") as api, \
             patch.object(preview.subprocess, "run") as mutation:
            with self.assertRaisesRegex(ValueError, "regular preview files"):
                preview.publish()
            api.assert_not_called()
            mutation.assert_not_called()

    def test_plan_zip_is_bounded_data_with_an_allowlisted_path_subset(self):
        for value in ([], ["packages/esm"], ["unknown"], ["packages/esm", "packages/esm"], {"paths": []}):
            with self.subTest(value=value):
                content = io.BytesIO()
                with zipfile.ZipFile(content, "w") as archive:
                    archive.writestr("paths.json", json.dumps(value))
                artifact = {"id": 100, "size_in_bytes": len(content.getvalue())}
                with patch.object(preview.subprocess, "check_output", return_value=content.getvalue()):
                    if value in ([], ["packages/esm"]):
                        self.assertEqual(preview.read_plan(artifact), value)
                    else:
                        with self.assertRaises(ValueError):
                            preview.read_plan(artifact)
        content = io.BytesIO()
        with zipfile.ZipFile(content, "w") as archive:
            member = zipfile.ZipInfo("paths.json")
            member.external_attr = 0o120777 << 16
            archive.writestr(member, "[]")
        with patch.object(preview.subprocess, "check_output", return_value=content.getvalue()):
            with self.assertRaisesRegex(ValueError, "regular bounded"):
                preview.read_plan({"id": 100, "size_in_bytes": len(content.getvalue())})
        with patch.object(preview.subprocess, "check_output") as download:
            with self.assertRaisesRegex(ValueError, "size limit"):
                preview.read_plan({"id": 100, "size_in_bytes": 64 * 1024 + 1})
            download.assert_not_called()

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
