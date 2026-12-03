"""Offline regression checks for stable release selection and ref advancement."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import urllib.error

sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location("stable", Path(__file__).with_name("stable-release.py"))
stable = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stable)


class StableReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.source = self.temporary.name
        self.addCleanup(self.temporary.cleanup)
        self.git("init", "-q")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "user.name", "Release test")
        self.git("config", "commit.gpgsign", "false")
        self.commits = []
        for index in range(3):
            version = "0.9.0" if index == 0 else "1.0.0"
            (Path(self.source) / ".release-please-manifest.json").write_text(json.dumps({"packages/esm": version, "packages/desktop": version}))
            self.git("add", ".release-please-manifest.json")
            self.git("commit", "--allow-empty", "-qm", f"commit {index}")
            self.commits.append(self.git("rev-parse", "HEAD"))
        self.record = {"path": "packages/esm", "tag_name": "npm-quorgi-v1.0.0", "version": "1.0.0", "sha": self.commits[1]}
        self.sibling = {"path": "packages/desktop", "tag_name": "desktop-v1.0.0", "version": "1.0.0", "sha": self.commits[1]}

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.source, text=True).strip()

    def test_selects_exact_latest_delivered_commit_across_shas(self):
        older = dict(self.record, sha=self.commits[0])
        self.assertEqual(stable.latest_commit(self.source, [self.record, older]), self.commits[1])
        self.assertNotEqual(stable.latest_commit(self.source, [older, self.record]), self.commits[2])

    def test_partial_batch_cannot_advance(self):
        with patch.object(stable.delivery, "approved_release"), patch.object(stable.delivery, "release_batch", return_value=[self.record, self.sibling]):
            with self.assertRaisesRegex(ValueError, "entire stable release batch"):
                stable.verify_batches(self.source, [self.record])
            self.assertEqual(stable.verify_batches(self.source, [self.record, self.sibling]), [self.record, self.sibling])

    def test_recovery_redelivers_all_components_at_selected_commit(self):
        with patch.dict(os.environ, {"INPUT_COMPONENT": self.record["path"], "INPUT_TAG": self.record["tag_name"]}), patch.object(stable.delivery, "command", return_value=self.record["sha"]), patch.object(stable.delivery, "approved_release"), patch.object(stable.delivery, "release_batch", return_value=[self.record, self.sibling]), patch.object(stable.delivery, "outputs") as output:
            stable.delivery.recover(self.source)
            output.assert_called_once_with([self.record, self.sibling])

    def test_semver_prerelease_rejected_before_ancestry_check(self):
        record = dict(self.record, version="1.0.0-rc.1", tag_name="npm-quorgi-v1.0.0-rc.1")
        with patch.object(stable.delivery, "command") as command:
            with self.assertRaisesRegex(ValueError, "prerelease suffix"):
                stable.delivery.approved_release(record, self.source)
            command.assert_not_called()

    def test_github_prerelease_rejected_even_for_stable_semver(self):
        release = {"tagName": self.record["tag_name"], "isDraft": False, "isPrerelease": True}
        with patch.object(stable.delivery, "command", return_value=json.dumps(release)) as command:
            with self.assertRaisesRegex(ValueError, "GitHub prerelease"):
                stable.delivery.approved_release(self.record, self.source)
            self.assertEqual(command.call_count, 1)

    def test_branch_uses_non_force_update_to_exact_candidate(self):
        with patch.object(stable, "github_api", side_effect=[{"object": {"sha": self.commits[0]}}, {"object": {"sha": self.commits[1]}}]) as api:
            stable.advance(self.source, self.commits[1], {self.commits[1]})
            self.assertEqual(api.call_args.kwargs, {"method": "PATCH", "data": {"sha": self.commits[1], "force": False}})

    def test_old_recovery_does_not_regress_newer_release(self):
        with patch.object(stable, "github_api", return_value={"object": {"sha": self.commits[2]}}) as api:
            stable.advance(self.source, self.commits[1], {self.commits[1]})
            self.assertEqual(api.call_count, 1)

    def test_concurrent_update_rechecks_and_preserves_later_commit(self):
        conflict = urllib.error.HTTPError("https://example.invalid", 422, "Not fast-forward", {}, None)
        self.addCleanup(conflict.close)
        with patch.object(stable, "github_api", side_effect=[{"object": {"sha": self.commits[0]}}, conflict, {"object": {"sha": self.commits[2]}}]) as api:
            stable.advance(self.source, self.commits[1], {self.commits[1]})
            self.assertEqual(api.call_count, 3)

    def test_divergent_branch_is_rejected_without_mutation(self):
        self.git("checkout", "--detach", "-q", self.commits[0])
        self.git("commit", "--allow-empty", "-qm", "divergent release")
        divergent = self.git("rev-parse", "HEAD")
        with patch.object(stable, "github_api", return_value={"object": {"sha": divergent}}) as api:
            with self.assertRaisesRegex(ValueError, "divergent release branch"):
                stable.advance(self.source, self.commits[1], {self.commits[1]})
            self.assertEqual(api.call_count, 1)

    def test_manifest_initialization_is_not_a_release(self):
        self.assertEqual(stable.delivery.expected_release_batch(self.source, self.commits[0]), [])
        self.assertEqual(stable.delivery.expected_release_batch(self.source, self.commits[2]), [])

    def test_missing_github_release_cannot_shrink_expected_batch(self):
        expected = stable.delivery.expected_release_batch(self.source, self.commits[1])
        self.assertEqual(expected, [self.record, self.sibling])
        missing = subprocess.CalledProcessError(1, ["gh", "release", "view"])
        with patch.object(stable.delivery, "approved_release", side_effect=[self.record, missing]) as approve:
            with self.assertRaises(subprocess.CalledProcessError):
                stable.delivery.release_batch(self.source, self.commits[1])
            self.assertEqual(approve.call_count, 2)

    def test_later_component_cannot_skip_an_earlier_failed_batch(self):
        manifest = Path(self.source) / ".release-please-manifest.json"
        manifest.write_text(json.dumps({"packages/esm": "1.0.0", "packages/desktop": "2.0.0"}))
        self.git("add", str(manifest))
        self.git("commit", "-qm", "release desktop 2.0.0")
        later = self.git("rev-parse", "HEAD")
        with patch.object(stable, "github_api", return_value={"object": {"sha": self.commits[0]}}) as api:
            with self.assertRaisesRegex(ValueError, "earlier undelivered release batch"):
                stable.advance(self.source, later, {later})
            self.assertEqual(api.call_count, 1)
        stable.require_delivery_order(self.source, self.commits[1], later, {later})
        stable.require_delivery_order(self.source, self.commits[0], later, {self.commits[1], later})

    def test_initial_branch_creation_uses_exact_release_commit(self):
        missing = urllib.error.HTTPError("https://example.invalid", 404, "Not found", {}, None)
        self.addCleanup(missing.close)
        with patch.object(stable, "github_api", side_effect=[missing, {"object": {"sha": self.commits[1]}}]) as api:
            stable.advance(self.source, self.commits[1], {self.commits[1]})
            self.assertEqual(api.call_args.kwargs, {"method": "POST", "data": {"ref": "refs/heads/release", "sha": self.commits[1]}})

    def test_noop_does_not_read_or_write_branch(self):
        with patch.dict(os.environ, {"GITHUB_REF": "refs/heads/main", "GITHUB_REF_PROTECTED": "true", "RELEASE_COMPONENTS": "[]"}), patch("sys.argv", ["stable-release.py", self.source]), patch.object(stable, "github_api") as api:
            stable.main()
            api.assert_not_called()

    def test_staging_cannot_advance_stable_branch(self):
        with patch.dict(os.environ, {"GITHUB_REF": "refs/heads/staging", "GITHUB_REF_PROTECTED": "true"}), patch.object(stable, "github_api") as api:
            with self.assertRaisesRegex(ValueError, "protected main"):
                stable.main()
            api.assert_not_called()


if __name__ == "__main__":
    unittest.main()
