"""Older staging workflows call this path in their checkout of main."""

import json
import sys

from preview.select_preview import select


if __name__ == "__main__":
    print(json.dumps(select(*sys.argv[1:]), separators=(",", ":")))
