"""Prepare the immutable preview plan and package selected Rust sources."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tomllib

from preview.select_preview import select
from preview.common import output, validate_paths


def plan(source):
    if os.environ['DELETED'] == 'true':
        paths = []
    elif os.environ['REUSED_PLAN_FOUND'] == 'true':
        paths = validate_paths(json.loads(os.environ['REUSED_PATHS']))
    else:
        paths = select(source, os.environ['BEFORE_SHA'], os.environ['MAIN_SHA'])
    directory = Path(os.environ['RUNNER_TEMP']) / 'preview-plan'
    directory.mkdir()
    (directory / 'paths.json').write_text(json.dumps(paths) + '\n')
    values = {
        'paths': paths,
        'rust': [path for path in paths if path.startswith('crates/')],
        'npm': 'packages/esm' in paths,
        'desktop': 'packages/desktop' in paths,
    }
    for name, value in values.items():
        output(name, json.dumps(value, separators=(',', ':')))


def package_rust(source):
    source = Path(source)
    packages = {}
    for record in json.loads(os.environ['COMPONENTS']):
        path = Path(record['path'])
        if path.parts[0] == 'crates':
            name = tomllib.loads((source / path / 'Cargo.toml').read_text())['package']['name']
            packages[name] = record
    args = ['cargo', 'package', '--no-verify', '--locked', '--allow-dirty']
    for name in packages:
        args.extend(['--package', name])
    subprocess.run(args, cwd=source, check=True)
    for name, record in packages.items():
        archive = source / 'target/package' / f"{name}-{record['version']}.crate"
        destination = Path(os.environ['RUNNER_TEMP']) / 'preview-packages' / record['component']
        destination.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(archive, destination / archive.name)
