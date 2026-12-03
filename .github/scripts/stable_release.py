#!/usr/bin/env python3
"""Deliver approved stable components and advance the stable release branch."""

import argparse
from pathlib import Path

from stable import advance, delivery, publish


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    operations = parser.add_subparsers(dest="operation", required=True)
    operations.add_parser("select", help="Select jobs from approved release records.")
    handlers = {
        "recover": delivery.recover,
        "verify": delivery.verify,
        "verify-desktop": delivery.verify_desktop,
        "publish-rust": publish.publish_rust,
        "publish-npm": publish.publish_npm,
        "verify-npm": publish.npm_tarball,
        "advance": advance.run,
    }
    for name, handler in handlers.items():
        operation = operations.add_parser(name)
        operation.add_argument("directory", type=Path)
        operation.set_defaults(handler=handler)
    arguments = parser.parse_args(argv)
    if arguments.operation == "select":
        delivery.select()
    else:
        arguments.handler(arguments.directory)


if __name__ == "__main__":
    main()
