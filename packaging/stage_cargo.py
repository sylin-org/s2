"""Prepare only tracked release sources for crates.io in a fresh directory."""
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path


def stage(revision, destination):
    destination.mkdir(parents=True)
    with tempfile.TemporaryFile() as archive:
        subprocess.run(
            [
                "git", "archive", "--format=tar", revision,
                "Cargo.toml", "Cargo.lock", "README.md",
                "LICENSE-MIT", "LICENSE-APACHE", "crates",
            ],
            stdout=archive, check=True,
        )
        archive.seek(0)
        with tarfile.open(fileobj=archive) as source:
            source.extractall(destination, filter="data")

    root = destination / "Cargo.toml"
    manifest = root.read_text(encoding="utf8")
    workspace = tomllib.loads(manifest)["workspace"]
    version = workspace["package"]["version"]
    # Cargo drops path entries when publishing. Pin the matching sibling releases.
    for member in workspace["members"]:
        path = destination / member / "Cargo.toml"
        package = path.read_text(encoding="utf8")
        parsed = tomllib.loads(package)["package"]
        name = parsed["name"]
        if name == "s2-cli":
            # The local package name is already owned by another project on crates.io.
            package = package.replace('name = "s2-cli"', 'name = "sylin-s2"', 1)
        else:
            dep = workspace["dependencies"][name]
            if dep != {"path": member}:
                raise ValueError(f"Unexpected local dependency {name}: {dep}")
            manifest = manifest.replace(
                f'{name} = {{ path = "{member}" }}',
                f'{name} = {{ path = "{member}", version = "={version}" }}',
            )
        if "repository" not in parsed:
            package = package.replace(
                "[package]\n", '[package]\nrepository = "https://github.com/sylin-org/s2"\n', 1,
            )
        path.write_text(package, encoding="utf8")
    root.write_text(manifest, encoding="utf8")
    lock = destination / "Cargo.lock"
    lock.write_text(re.sub(r'^name = "s2-cli"$', 'name = "sylin-s2"',
                           lock.read_text(encoding="utf8"), count=1, flags=re.M), encoding="utf8")


if __name__ == "__main__":
    stage(sys.argv[1], Path(sys.argv[2]))
