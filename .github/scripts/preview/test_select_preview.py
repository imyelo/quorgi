"""Exercise preview selection through the real mise CLI and isolated Git history."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
SCRIPTS = ROOT / '.github/scripts'
PACKAGES = json.loads((ROOT / 'release-please-config.json').read_text())['packages']
RUST = {path for path, config in PACKAGES.items() if config['release-type'] == 'rust'}
DESKTOP = 'packages/desktop'
NPM = 'packages/esm'
CLI = 'crates/cli'


class PreviewSelection(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name).resolve()
        self.root = self.directory / 'source'
        self.root.mkdir()
        self.environment = {key: value for key, value in os.environ.items() if not key.startswith('MISE_')}
        self.environment.update({
            'MISE_CONFIG_DIR': str(self.directory / 'config'),
            'MISE_DATA_DIR': str(self.directory / 'data'),
            'MISE_CACHE_DIR': str(self.directory / 'cache'),
            'MISE_STATE_DIR': str(self.directory / 'state'),
            'MISE_AUTO_INSTALL': 'false',
            # Trust this copied fixture config only. Source repositories and
            # their child configurations never receive a directory-wide grant.
            'MISE_TRUSTED_CONFIG_PATHS': str(self.root / 'mise.toml'),
        })
        self.git('init', '--quiet')
        self.git('config', 'user.name', 'Preview test')
        self.git('config', 'user.email', 'preview@example.invalid')
        self.git('config', 'commit.gpgsign', 'false')
        self.git('config', 'tag.gpgsign', 'false')
        self.git('config', 'core.hooksPath', str(self.directory / 'no-hooks'))
        filenames = [
            'mise.toml', '.release-please-manifest.json', 'Cargo.toml',
            *(f'{path}/Cargo.toml' for path in RUST),
            'packages/esm/package.json', 'packages/desktop/go.mod',
        ]
        for filename in filenames:
            destination = self.root / filename
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / filename, destination)
        self.stable = self.commit()
        versions = json.loads((ROOT / '.release-please-manifest.json').read_text())
        for path in RUST:
            self.git('tag', f"{PACKAGES[path]['component']}-v{versions[path]}")

    def git(self, *args):
        return subprocess.check_output(['git', '-C', str(self.root), *args], env=self.environment, text=True).strip()

    def commit(self, *filenames):
        for filename in filenames:
            path = self.root / filename
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open('a') as stream:
                stream.write('# changed\n')
        self.git('add', '.')
        self.git('commit', '--quiet', '-m', 'test: change preview inputs')
        return self.git('rev-parse', 'HEAD')

    def invoke_selector(self, before, main=None, environment=None):
        # The selector invokes installed mise; graph/affected output is never
        # mocked, so CLI and project inference regressions fail these tests.
        return subprocess.run([
            sys.executable, str(SCRIPTS / 'select-preview.py'), str(self.root), before, main or self.stable,
        ], cwd=self.directory, env=environment or self.environment, capture_output=True, text=True)

    def plan(self, before, main=None):
        result = self.invoke_selector(before, main)
        self.assertEqual(result.returncode, 0, result.stderr)
        return set(json.loads(result.stdout))

    def without_mise(self):
        directory = self.directory / 'git-only'
        directory.mkdir()
        (directory / 'git').symlink_to(shutil.which('git'))
        return {**self.environment, 'PATH': str(directory)}

    def test_only_affected_packages_are_scheduled(self):
        for path, expected in [
            ('docs/release.md', set()), ('docs/configuration.md', set()),
            ('CONTRIBUTING.md', set()), ('packages/esm/test/contract.test.ts', set()),
            ('packages/desktop/view.go', {DESKTOP}), ('packages/esm/src/index.ts', {NPM}),
            ('packages/esm/README.md', {NPM}),
            ('crates/cli/src/main.rs', {CLI, DESKTOP}),
            ('Cargo.lock', {CLI, DESKTOP}), ('crates/core/src/lib.rs', RUST | {DESKTOP}),
            ('README.md', RUST), ('LICENSE', RUST), ('mise.toml', set(PACKAGES)),
        ]:
            with self.subTest(path=path):
                before = self.git('rev-parse', 'HEAD')
                self.commit(path)
                self.assertEqual(self.plan(before), expected)

    def test_version_baseline_change_only_selects_that_package(self):
        path = self.root / '.release-please-manifest.json'
        versions = json.loads(path.read_text())
        versions[NPM] = '1.2.3'
        path.write_text(json.dumps(versions))
        self.commit()
        self.assertEqual(self.plan(self.stable), {NPM})

    def test_first_push_uses_delivered_release_even_when_main_has_advanced(self):
        head = self.commit('packages/desktop/resources/icon.png')
        self.git('update-ref', 'refs/remotes/origin/release', self.stable)
        self.assertEqual(self.plan('0' * 40, head), {DESKTOP})
        self.assertEqual(self.plan(head), set())
        self.assertEqual(self.plan('f' * 40), set(PACKAGES))

    def test_rename_between_packages_selects_both(self):
        before = self.commit('packages/esm/old')
        self.git('mv', 'packages/esm/old', 'packages/desktop/new')
        self.commit()
        self.assertEqual(self.plan(before), {NPM, DESKTOP})

    def test_later_push_includes_dependencies_changed_in_earlier_pushes(self):
        before = self.commit('crates/providers/src/new_api.rs')
        self.commit('crates/cli/src/main.rs')
        self.assertEqual(self.plan(before), {'crates/providers', 'crates/api', 'crates/mcp', CLI, DESKTOP})

    def test_earlier_ci_change_does_not_repackage_published_dependencies(self):
        before = self.commit('mise.toml', 'crates/core/tests/contract.rs')
        self.commit('crates/cli/src/main.rs')
        self.assertEqual(self.plan(before), {CLI, DESKTOP})

    def test_force_push_with_available_nonancestor_head_rebuilds_snapshot(self):
        before = self.commit('packages/esm/src/removed.ts')
        self.git('checkout', '--quiet', '--detach', self.stable)
        self.commit('packages/desktop/view.go')
        self.assertEqual(self.plan(before), set(PACKAGES))

    def test_pre_monorepo_snapshot_rebuilds_without_mise(self):
        (self.root / 'mise.toml').write_text('[tasks.check]\nrun = "false"\n')
        self.commit()
        result = self.invoke_selector(self.stable, environment=self.without_mise())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(set(json.loads(result.stdout)), set(PACKAGES))

    def test_malformed_config_is_a_failure(self):
        (self.root / 'mise.toml').write_text('monorepo_root = [invalid')
        self.commit()
        result = self.invoke_selector(self.stable)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('TOMLDecodeError', result.stderr)

    def test_native_mise_failure_is_not_a_full_build_fallback(self):
        self.commit('packages/desktop/view.go')
        result = self.invoke_selector(self.stable, environment=self.without_mise())
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('FileNotFoundError', result.stderr)

    def test_unexpected_native_project_root_is_a_failure(self):
        with (self.root / 'mise.toml').open('a') as config:
            config.write('\n[monorepo.projects."node:unexpected"]\nroot = "unexpected"\n')
        self.commit('unexpected/source.txt')
        result = self.invoke_selector(self.stable)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('canonical release component paths', result.stderr)
