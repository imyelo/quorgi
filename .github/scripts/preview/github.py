"""Read repository metadata through the authenticated GitHub CLI."""

import json
import os
import subprocess


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def api(path, missing_ok=False):
    result = subprocess.run(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"], capture_output=True, text=True)
    if result.returncode:
        if missing_ok and "HTTP 404" in result.stderr:
            return None
        raise RuntimeError(f"Could not read GitHub {path}.")
    return json.loads(result.stdout)
