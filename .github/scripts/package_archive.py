"""Read component manifests from release archives without unpacking them."""

import tarfile


def package_manifest(path, member_name):
    with tarfile.open(path, "r:gz") as archive:
        matches = [member for member in archive if member.name == member_name]
        if len(matches) != 1 or not matches[0].isfile() or matches[0].size > 1024 * 1024:
            raise ValueError(f"Expected one regular {member_name} of at most 1 MiB in {path}.")
        return archive.extractfile(matches[0]).read()
