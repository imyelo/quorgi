"""Build staging previews and validate their immutable delivery provenance."""

import argparse

from preview import build, provenance, publish


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    operations = parser.add_subparsers(dest='operation', required=True)
    operations.add_parser('reuse-plan', help='Reuse the selection from an earlier run attempt')
    operations.add_parser('snapshot', help='Validate a completed run and snapshot its manifests')
    for name, help_text in (
        ('publish', 'Validate and publish preview assets'),
        ('plan', 'Select components and write the preview plan'),
        ('package-rust', 'Package selected Rust sources together'),
    ):
        command = operations.add_parser(name, help=help_text)
        command.add_argument('directory')
    arguments = parser.parse_args(argv)
    if arguments.operation == 'reuse-plan':
        provenance.reuse_plan()
    elif arguments.operation == 'snapshot':
        provenance.snapshot()
    elif arguments.operation == 'publish':
        publish.publish(arguments.directory)
    elif arguments.operation == 'plan':
        build.plan(arguments.directory)
    elif arguments.operation == 'package-rust':
        build.package_rust(arguments.directory)


if __name__ == '__main__':
    main()
