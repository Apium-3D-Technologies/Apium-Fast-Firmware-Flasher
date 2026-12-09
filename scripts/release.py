"""Validate the checkout, then create and push a stable FFF release."""

import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def require_clean():
    if git("status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"):
        raise ValueError("Commit or stash all Git changes before running the release task.")


def version_parts(version):
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError("Enter a stable release version in the form X.Y.Z or vX.Y.Z.")
    return tuple(map(int, version.split(".")))


def bump_manifest(manifest, current, version):
    sections = re.split(r"(?m)(?=^\[)", manifest)
    for index, section in enumerate(sections):
        if section.startswith("[package]"):
            sections[index], count = re.subn(
                rf'(?m)^([ \t]*version[ \t]*=[ \t]*"){re.escape(current)}(")',
                lambda match: f"{match[1]}{version}{match[2]}",
                section,
                count=1,
            )
            if count:
                return "".join(sections)
    raise ValueError("Could not find the package version in Cargo.toml.")


def release():
    os.chdir(Path(__file__).resolve().parent.parent)
    manifest_path = Path("Cargo.toml")
    lock_path = Path("Cargo.lock")
    require_clean()
    branch = git("symbolic-ref", "HEAD")
    head = git("rev-parse", "HEAD")
    push_urls = git("remote", "get-url", "--push", "--all", "origin").splitlines()
    manifest = manifest_path.read_bytes().decode("utf-8")
    current = tomllib.loads(manifest)["package"]["version"]

    subprocess.run(["cargo", "build", "--locked", "--release", "--bin", "fff"], check=True)
    subprocess.run(
        ["cargo", "test", "--locked", "--profile", "nodebug", "--all-features"], check=True
    )

    version = input(f"New release version (current v{current}): ").strip().removeprefix("v")
    if version_parts(version) <= version_parts(current):
        raise ValueError(f"The new release version must be newer than v{current}.")
    tag = f"v{version}"
    tag_ref = f"refs/tags/{tag}"
    if git("tag", "--list", tag):
        raise ValueError(f"Tag {tag} already exists locally.")
    for url in push_urls:
        result = subprocess.run(
            ["git", "ls-remote", "--exit-code", "--refs", "--tags", url, tag_ref],
            stdout=subprocess.DEVNULL,
        )
        if result.returncode == 0:
            raise ValueError(f"Tag {tag} already exists on an origin push destination.")
        if result.returncode != 2:
            raise ValueError("Could not check release tags on an origin push destination.")

    require_clean()
    if git("symbolic-ref", "HEAD") != branch or git("rev-parse", "HEAD") != head:
        raise ValueError("The checkout changed after validation. Run the release task again.")

    subject = f"chore: Bump version to {tag}"
    original_lock = lock_path.read_bytes()
    bumped_manifest = bump_manifest(manifest, current, version).encode("utf-8")
    updated_lock = original_lock
    try:
        manifest_path.write_bytes(bumped_manifest)
        subprocess.run(["cargo", "update", "--workspace", "--offline"], check=True)
        updated_lock = lock_path.read_bytes()
        subprocess.run(
            ["git", "commit", "--only", "-m", subject, "--", "Cargo.toml", "Cargo.lock"],
            check=True,
        )
    except (OSError, subprocess.CalledProcessError, KeyboardInterrupt):
        if git("rev-parse", "HEAD") == head:
            if manifest_path.read_bytes() == bumped_manifest:
                manifest_path.write_bytes(manifest.encode("utf-8"))
            if lock_path.read_bytes() == updated_lock:
                lock_path.write_bytes(original_lock)
        raise

    commit = git("rev-parse", "HEAD")
    push = [
        "git", "push", "--atomic", "--no-follow-tags", "origin",
        f"{commit}:{branch}", f"{tag_ref}:{tag_ref}",
    ]
    try:
        subprocess.run(["git", "tag", "-a", tag, "-m", subject, commit], check=True)
        subprocess.run(push, check=True)
    except (OSError, subprocess.CalledProcessError, KeyboardInterrupt):
        print(
            f"The release commit {commit} is saved locally. "
            f"Check tag {tag} and the origin destinations before retrying the push.",
            file=sys.stderr,
        )
        raise
    print(f"Pushed {tag} and {branch.removeprefix('refs/heads/')} to origin.")


if __name__ == "__main__":
    try:
        release()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Release stopped. {error}")
    except (EOFError, KeyboardInterrupt):
        sys.exit("Release cancelled.")
