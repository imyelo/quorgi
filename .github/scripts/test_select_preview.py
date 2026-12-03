import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


spec = importlib.util.spec_from_file_location("selector", Path(__file__).with_name("select-preview.py"))
selector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(selector)


class PreviewSelection(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "--quiet")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.org")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        source = selector.CONFIG.parent
        for filename in [".release-please-manifest.json", "Cargo.toml", *(f"{p}/Cargo.toml" for p in selector.RUST)]:
            destination = self.root / filename
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / filename, destination)
        self.stable = self.commit()
        versions = json.loads((source / ".release-please-manifest.json").read_text())
        for path in selector.RUST:
            self.git("tag", f"{selector.PACKAGES[path]['component']}-v{versions[path]}")

    def git(self, *args):
        return subprocess.check_output(["git", "-C", self.root, *args], text=True).strip()

    def commit(self, *filenames):
        for filename in filenames:
            file = self.root / filename
            file.parent.mkdir(parents=True, exist_ok=True)
            with file.open("a") as stream:
                stream.write("# changed\n")
        self.git("add", ".")
        self.git("commit", "--quiet", "-m", "changes")
        return self.git("rev-parse", "HEAD")

    def plan(self, before):
        return set(selector.select(self.root, before, self.stable))

    def test_only_affected_packages_are_scheduled(self):
        desktop, npm, cli = selector.DESKTOP, selector.NPM, selector.CLI
        for path, expected in [
            ("docs/release.md", set()), ("packages/esm/test/contract.test.ts", set()),
            ("packages/desktop/view.go", {desktop}), ("packages/esm/src/index.ts", {npm}),
            ("crates/cli/src/main.rs", {cli, desktop}),
            ("Cargo.lock", {cli, desktop}), ("crates/core/src/lib.rs", selector.RUST | {desktop}),
            ("README.md", selector.RUST), ("mise.toml", set(selector.PACKAGES)),
        ]:
            with self.subTest(path=path):
                before = self.git("rev-parse", "HEAD")
                self.commit(path)
                self.assertEqual(self.plan(before), expected)

    def test_version_baseline_change_only_selects_that_package(self):
        path = self.root / ".release-please-manifest.json"
        versions = json.loads(path.read_text())
        versions[selector.NPM] = "1.2.3"
        path.write_text(json.dumps(versions))
        self.commit()
        self.assertEqual(self.plan(self.stable), {selector.NPM})

    def test_first_push_compares_with_last_stable_release_even_when_main_has_advanced(self):
        head = self.commit("packages/desktop/resources/icon.png")
        self.git("update-ref", "refs/remotes/origin/release", self.stable)
        self.assertEqual(selector.select(self.root, "0" * 40, head), [selector.DESKTOP])
        self.assertEqual(self.plan(head), set())
        self.assertEqual(self.plan("f" * 40), set(selector.PACKAGES))

    def test_rename_between_packages_selects_both(self):
        before = self.commit("packages/esm/old")
        (self.root / selector.DESKTOP).mkdir(parents=True)
        self.git("mv", "packages/esm/old", "packages/desktop/new")
        self.commit()
        self.assertEqual(self.plan(before), {selector.NPM, selector.DESKTOP})

    def test_source_archive_includes_dependencies_changed_in_earlier_pushes(self):
        before = self.commit("crates/providers/src/new_api.rs")
        self.commit("crates/cli/src/main.rs")
        self.assertEqual(self.plan(before), {"crates/providers", "crates/api", "crates/mcp", selector.CLI, selector.DESKTOP})
