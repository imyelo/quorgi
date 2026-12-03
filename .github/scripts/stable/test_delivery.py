"""Offline checks for delivery planning and released desktop configuration."""

import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from stable import delivery, records
from stable_release import main


class DeliveryTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.source = Path(self.temporary.name)
        self.output = self.source / "output"
        self.environment = patch.dict(os.environ, {"GITHUB_OUTPUT": str(self.output)})
        self.environment.start()
        self.addCleanup(self.environment.stop)

    def test_select_preserves_component_order_and_partitions_delivery_jobs(self):
        records = [
            {"path": "packages/esm", "tag_name": "npm-quorgi-v1.0.0", "version": "1.0.0", "sha": "a" * 40},
            {"path": "crates/cli", "tag_name": "rust-quorgi-cli-v1.0.0", "version": "1.0.0", "sha": "a" * 40},
            {"path": "crates/core", "tag_name": "rust-quorgi-core-v1.0.0", "version": "1.0.0", "sha": "a" * 40},
        ]
        with patch.dict(os.environ, {"RELEASE_COMPONENTS": json.dumps(records)}):
            main(["select"])
        outputs = dict(line.split("=", 1) for line in self.output.read_text().splitlines())
        self.assertEqual(json.loads(outputs["components"]), records)
        self.assertEqual(json.loads(outputs["rust"]), [records[2], records[1]])
        self.assertEqual(json.loads(outputs["npm"]), records[0])
        self.assertIsNone(json.loads(outputs["desktop"]))

    def test_desktop_verifies_release_before_reading_signing_settings(self):
        with (
            patch.dict(os.environ, {"RELEASE_TAG": "desktop-v1.0.0", "RELEASE_SHA": "a" * 40}),
            patch.object(records, "approved_release", side_effect=ValueError("unapproved")),
            patch.object(delivery, "desktop_signing_settings") as settings,
        ):
            with self.assertRaisesRegex(ValueError, "unapproved"):
                delivery.verify_desktop(self.source)
        settings.assert_not_called()
        self.assertFalse(self.output.exists())

    def test_desktop_outputs_version_and_released_public_signing_settings(self):
        (self.source / "mise.release.toml").write_text('[env]\nQUORGI_MACOS_SIGNING_IDENTITY = "Developer ID"\nQUORGI_MACOS_NOTARY_PROFILE = "quorgi-notary"\n')
        with (
            patch.dict(os.environ, {"RELEASE_TAG": "desktop-v1.0.0", "RELEASE_SHA": "a" * 40}),
            patch.object(records, "approved_release"),
        ):
            main(["verify-desktop", str(self.source)])
        self.assertEqual(self.output.read_text(), "version=1.0.0\nsigning-identity=Developer ID\nnotary-profile=quorgi-notary\n")

    def test_invalid_signing_settings_cannot_inject_outputs(self):
        for value in ('"bad\\nvalue"', '"bad\\u007fvalue"', "12"):
            with self.subTest(value=value):
                (self.source / "mise.release.toml").write_text(f'[env]\nQUORGI_MACOS_SIGNING_IDENTITY = {value}\nQUORGI_MACOS_NOTARY_PROFILE = "profile"\n')
                with self.assertRaisesRegex(ValueError, "single-line literal string"):
                    delivery.desktop_signing_settings(self.source)


if __name__ == "__main__":
    unittest.main()
