"""Check preview workflow commands without network or registry writes."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from preview import build


class PreviewBuildTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.environment = patch.dict(os.environ, {
            'RUNNER_TEMP': str(self.root),
            'GITHUB_OUTPUT': str(self.root / 'outputs'),
            'DELETED': 'false',
            'REUSED_PLAN_FOUND': '',
            'REUSED_PATHS': '',
            'BEFORE_SHA': 'before',
            'MAIN_SHA': 'main',
        })
        self.environment.start()
        self.addCleanup(self.environment.stop)

    def test_workflow_entry_point_writes_the_plan_from_another_checkout(self):
        cli = Path(__file__).resolve().parents[1] / 'staging-preview.py'
        with patch.dict(os.environ, {'REUSED_PLAN_FOUND': 'true', 'REUSED_PATHS': '["packages/esm"]'}):
            subprocess.run([sys.executable, str(cli), 'plan', 'source'], cwd=self.root, check=True)
        self.assertEqual(json.loads((self.root / 'preview-plan/paths.json').read_text()), ['packages/esm'])
        self.assertIn('npm=true', (self.root / 'outputs').read_text().splitlines())

    def test_reused_plan_skips_selection_and_preserves_empty_selection(self):
        with patch.dict(os.environ, {'REUSED_PLAN_FOUND': 'true', 'REUSED_PATHS': '[]'}), \
             patch.object(build, 'select') as select:
            build.plan('source')
        select.assert_not_called()
        self.assertEqual(json.loads((self.root / 'preview-plan/paths.json').read_text()), [])
        self.assertEqual((self.root / 'outputs').read_text().splitlines(), [
            'paths=[]', 'rust=[]', 'npm=false', 'desktop=false',
        ])

    def test_deleted_branch_skips_selection_and_reused_plan(self):
        with patch.dict(os.environ, {'DELETED': 'true', 'REUSED_PLAN_FOUND': 'true', 'REUSED_PATHS': 'invalid'}), \
             patch.object(build, 'select') as select:
            build.plan('source')
        select.assert_not_called()
        self.assertEqual(json.loads((self.root / 'preview-plan/paths.json').read_text()), [])

    def test_new_plan_selects_from_the_requested_source_and_emits_build_groups(self):
        paths = ['crates/cli', 'packages/esm', 'packages/desktop']
        with patch.object(build, 'select', return_value=paths) as select:
            build.plan('source')
        select.assert_called_once_with('source', 'before', 'main')
        values = dict(line.split('=', 1) for line in (self.root / 'outputs').read_text().splitlines())
        self.assertEqual(json.loads(values['paths']), paths)
        self.assertEqual(json.loads(values['rust']), ['crates/cli'])
        self.assertEqual(values['npm'], 'true')
        self.assertEqual(values['desktop'], 'true')

    def test_packages_selected_crates_together_from_source_checkout(self):
        source = self.root / 'source'
        manifest = source / 'crates/cli/Cargo.toml'
        manifest.parent.mkdir(parents=True)
        manifest.write_text('[package]\nname = "quorgi-cli"\n')
        archive = source / 'target/package/quorgi-cli-1.2.3-preview.1.crate'
        archive.parent.mkdir(parents=True)
        archive.write_bytes(b'packaged source')
        records = [
            {'path': 'packages/esm', 'component': 'npm-quorgi', 'version': '1.2.3-preview.1'},
            {'path': 'crates/cli', 'component': 'rust-quorgi-cli', 'version': '1.2.3-preview.1'},
        ]
        with patch.dict(os.environ, {'COMPONENTS': json.dumps(records)}), \
             patch.object(build.subprocess, 'run') as run:
            build.package_rust(source)
        run.assert_called_once_with([
            'cargo', 'package', '--no-verify', '--locked', '--allow-dirty', '--package', 'quorgi-cli',
        ], cwd=source, check=True)
        destination = self.root / 'preview-packages/rust-quorgi-cli' / archive.name
        self.assertEqual(destination.read_bytes(), b'packaged source')
