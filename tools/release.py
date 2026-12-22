"""Prepare a release, tag it, and check its files.

    python3 tools/release.py prepare 1.2.3       change versions, run the checks, commit
    python3 tools/release.py push --yes          push main and wait for CI
    python3 tools/release.py tag notes.md --yes  push a tag with the notes and wait for the draft

push and tag are separate so that somebody can look at the CI results and the notes in between. Without
--yes they only show what they would do.

The tag carries the notes. Keep each paragraph on one line, because GitHub shows every line break. GitHub
builds and tests every file, then drafts the release. Publishing that draft is the sign-off: it uploads the
same files to PyPI and the crate to crates.io, then installs both. Neither registry has anything before
that. The other commands are for the workflows.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from fnmatch import fnmatch
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# What differs between projects.
REPOSITORY = "tmokveld/rust-edlib"
TITLE = "rust-edlib"
PACKAGES = ("rust-edlib", "rust-edlib-c", "rust-edlib-py")  # The first one goes to crates.io.
CI = "CI"  # Runs on every push to main.
DOCS = {}
PINS = None
RUST = {"CC": "false", "CXX": "false"}
TEST = ["cargo", "test", "--offline", "--locked"]
CHECKS = {
    "debug tests": (RUST, TEST),
    "release tests": (RUST, [*TEST, "--release"]),
    "SIMD tests": (RUST, [*TEST, "--release", "--features", "avx2,avx512,neon"]),
    "C library": ({}, ["cargo", "+1.91.1", *TEST[1:], "--manifest-path", "rust-edlib-c/Cargo.toml", "--lib"]),
    "package": (RUST, ["cargo", "package", "--offline", "--locked", "--allow-dirty"]),
}
PYTHON = ("rust_edlib-{}.tar.gz", *(f"rust_edlib-{{}}-cp311-abi3-{platform}.whl" for platform in (
    "manylinux*_x86_64", "manylinux*_aarch64", "macosx_*_x86_64", "macosx_*_arm64", "win_amd64")))
FILES = ("rust-edlib-{}.crate", *(f"rust-edlib-c-{{}}-{target}.tar.gz" for target in (
    "aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc")))


def git(*args):
    return subprocess.check_output(["git", "-C", ROOT, *args], text=True).strip()


def version():
    found = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    if os.environ.get("GITHUB_REF_TYPE") == "tag" and os.environ["GITHUB_REF_NAME"] != f"v{found}":
        raise SystemExit(f"Tag {os.environ['GITHUB_REF_NAME']} does not match version {found}")
    return found


def numbers(text):
    if not re.fullmatch(r"\d+\.\d+\.\d+", text):
        raise SystemExit(f"Expected a version such as 1.2.3, got {text}")
    return tuple(map(int, text.split(".")))


def ready():
    """Require a clean main that contains everything on GitHub."""
    if git("branch", "--show-current") != "main":
        raise SystemExit("Releases are made from main")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise SystemExit("Commit or restore the changed files first")
    git("fetch", "--quiet", "--tags", "origin")
    if git("log", "--oneline", "main..origin/main"):
        raise SystemExit("main is behind origin/main")


# Preparing: local files only.

def bump(old, new):
    manifests = [ROOT / name for name in git("ls-files", "*Cargo.toml").splitlines()]
    seen = set()
    for path in manifests:
        package = tomllib.loads(path.read_text()).get("package", {})
        if package.get("name") in PACKAGES:
            if package["version"] != old:
                raise SystemExit(f"{path} has version {package['version']}, not {old}")
            replace(path, f'\nversion = "{old}"\n', f'\nversion = "{new}"\n')
            seen.add(package["name"])
    if seen != set(PACKAGES):
        raise SystemExit(f"No manifest for {set(PACKAGES) - seen}")
    # Only entries without a source are ours. A dependency can share the version.
    names = "|".join(map(re.escape, PACKAGES))
    entry = re.compile(rf'(\[\[package\]\]\nname = "(?:{names})"\nversion = "){re.escape(old)}("\n)(?!source)')
    for name in git("ls-files", "*Cargo.lock").splitlines():
        path = ROOT / name
        path.write_text(entry.sub(rf"\g<1>{new}\g<2>", path.read_text()))
    for name, text in DOCS.items():
        replace(ROOT / name, text.format(old), text.format(new), None)
    for path in manifests:
        if path.with_name("Cargo.lock").exists():
            subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version", "1", "--manifest-path", path],
                           check=True, cwd=ROOT, stdout=subprocess.DEVNULL)


def replace(path, old, new, count=1):
    text = path.read_text()
    if old not in text or (count and text.count(old) != count):
        raise SystemExit(f"Expected {old.strip()} in {path}")
    path.write_text(text.replace(old, new))


def pin():
    """Record the commit of each released tag for the comparison with the previous release."""
    path = ROOT / PINS
    text = path.read_text()
    for tag in sorted(filter(lambda tag: re.fullmatch(r"v\d+\.\d+\.\d+", tag), git("tag", "--list", "v*").splitlines()),
                      key=lambda tag: numbers(tag[1:])):
        if f'"{tag}": ' not in text:
            commit = git("rev-parse", f"refs/tags/{tag}^{{commit}}")
            text = re.sub(r"(\nRELEASES = \{\n.*?)(\n\}\n)", rf'\g<1>\n    "{tag}": "{commit}",\g<2>', text, count=1, flags=re.S)
            print(f"Pinned {tag} to {commit}")
    path.write_text(text)


def check(item):
    name, (env, command) = item
    log = ROOT / "target/release-checks" / f"{name.replace(' ', '-')}.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("w") as file:
        code = subprocess.run(command, cwd=ROOT, stdout=file, stderr=subprocess.STDOUT,
                              env={**os.environ, "CARGO_TARGET_DIR": str(log.with_suffix("")), **env}).returncode
    print(f"{'FAILED' if code else 'passed'} {name}{f', see {log}' if code else ''}", flush=True)
    return code


def prepare(new):
    ready()
    old = version()
    if numbers(new) <= numbers(old):
        raise SystemExit(f"{new} is not newer than {old}")
    if git("tag", "--list", f"v{new}"):
        raise SystemExit(f"v{new} already exists")
    if not git("tag", "--list", f"v{old}"):
        raise SystemExit(f"{old} was never tagged. Release it first, or undo its version change")
    if PINS:
        pin()
    bump(old, new)
    print(f"Changed {old} to {new}. Running the checks.", flush=True)
    with ThreadPoolExecutor(3) as pool:
        if any(pool.map(check, CHECKS.items())):
            raise SystemExit("Not committed. git restore . undoes the version change")
    subprocess.run(["git", "-C", ROOT, "commit", "--quiet", "--all", "--message", f"Bump {TITLE} and companion packages to {new}"], check=True)
    print(f"Committed {git('log', '-1', '--oneline')}. Nothing was pushed.")


# Publishing the commit, then the tag.

def checked_notes(text, number):
    lines = [line for line in text.splitlines() if line.strip()]
    if len(lines) < 2 or not lines[0].startswith("# ") or number not in lines[0].split():
        raise SystemExit(f"The release notes must start with a heading that names {number}, followed by text")
    return text


def tag_notes(tag):
    if git("cat-file", "-t", f"refs/tags/{tag}") != "tag":
        raise SystemExit(f"{tag} has no message. Tag releases with tools/release.py tag")
    return git("for-each-ref", "--format=%(contents)", f"refs/tags/{tag}")


def runs(*filters):
    return json.loads(subprocess.check_output(
        ["gh", "run", "list", "--repo", REPOSITORY, "--event", "push", *filters,
         "--json", "workflowName,status,conclusion,url"], text=True))


def wait(find, what, otherwise):
    """Wait until every run that `find` returns has passed."""
    began = time.monotonic()
    while True:
        found = find()
        failed = [run["url"] for run in found if run["status"] == "completed" and run["conclusion"] != "success"]
        if failed:
            raise SystemExit(f"{what} failed: {' '.join(failed)}\nNothing was published. If the cause was temporary, "
                             f"use gh run rerun --failed, then repeat this command. Otherwise {otherwise}")
        if found and all(run["status"] == "completed" for run in found):
            print(f"{what} passed", flush=True)
            return
        if not found and time.monotonic() - began > 300:
            raise SystemExit(f"{what} did not start")
        time.sleep(20)


def ci(head):
    def find():
        found = runs("--commit", head, "--branch", "main")
        return found if any(run["workflowName"] == CI for run in found) else []

    wait(find, f"CI on {head[:7]}", "commit a fix to main and push again.")


def push(yes):
    ready()
    head = git("rev-parse", "HEAD")
    outgoing = git("log", "--oneline", "origin/main..main")
    print(f"Push to main:\n{outgoing or 'nothing, it is up to date'}", flush=True)
    if not yes:
        print("\nNothing was pushed. Add --yes to do this.")
        return
    if outgoing:
        git("push", "--quiet", "origin", f"{head}:refs/heads/main")
    ci(head)
    print(f"Version {version()} is ready to tag")


def tag(path, yes):
    ready()
    number, head = version(), git("rev-parse", "HEAD")
    if git("log", "--oneline", "origin/main..main"):
        raise SystemExit("main has commits that are not on GitHub. Push them and look at CI first")
    name = f"v{number}"
    notes = checked_notes(path.read_text(), number)
    tagged = bool(git("tag", "--list", name))
    if tagged and (git("rev-parse", f"{name}^{{commit}}") != head or tag_notes(name) != notes.strip()):
        raise SystemExit(f"{name} already exists with another commit or other notes")
    print(f"Tag {git('log', '-1', '--oneline')} as {name} with these notes:\n\n{notes}", flush=True)
    if not yes:
        print("Nothing was tagged. Add --yes to do this.")
        return
    ci(head)
    if not tagged:
        # Git would otherwise drop every line that starts with #.
        git("tag", "--annotate", "--cleanup=verbatim", f"--file={path.resolve()}", name, head)
    if not git("ls-remote", "origin", f"refs/tags/{name}"):
        git("push", "--quiet", "origin", f"refs/tags/{name}")
    wait(lambda: runs("--workflow", "release.yml", "--branch", name, "--limit", "1"), "The release build",
         # A rerun uses the workflow in the tagged commit, so a fix needs the tag to move.
         f"commit a fix to main, delete the unpublished tag, then push and tag again:\n"
         f"  git tag -d {name} && git push origin :refs/tags/{name}")
    url = subprocess.check_output(["gh", "release", "view", name, "--repo", REPOSITORY, "--json", "url", "--jq", ".url"], text=True)
    print(f"Ready for sign-off: {url.strip()}")


# Files: used by the workflows before the draft and again before each upload.

def files(directory, number):
    """Match the expected files one to one, so neither a missing nor an extra file gets through."""
    names = {path.name for path in directory.iterdir()} - {"SHA256SUMS"}
    python, matched = [], set()
    for pattern in (*PYTHON, *FILES):
        found = [name for name in names if fnmatch(name, pattern.format(number))]
        if len(found) != 1:
            raise SystemExit(f"Expected one {pattern.format(number)}, found {found or 'none'}")
        matched.update(found)
        if pattern in PYTHON:
            python += found
    if names != matched:
        raise SystemExit(f"Unexpected files: {sorted(names - matched)}")
    return sorted(matched), python


def digests(directory, names):
    return "".join(f"{hashlib.sha256((directory / name).read_bytes()).hexdigest()}  {name}\n" for name in names)


def sums(directory):
    names, _ = files(directory, version())
    (directory / "SHA256SUMS").write_text(digests(directory, names))
    print(f"Listed {len(names)} files")


def verify(directory, python):
    names, wheels = files(directory, version())
    if (directory / "SHA256SUMS").read_text() != digests(directory, names):
        raise SystemExit("SHA256SUMS does not match the files")
    if python:
        python.mkdir()
        for name in wheels:
            shutil.copyfile(directory / name, python / name)
    print(f"Verified {len(names)} files of {version()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("prepare", help="change versions, run the checks and commit").add_argument("version")
    commands.add_parser("push", help="push main and wait for CI").add_argument("--yes", action="store_true", help="push; without it, only show the plan")
    command = commands.add_parser("tag", help="push a tag with the notes and wait for the draft")
    command.add_argument("notes", type=Path)
    command.add_argument("--yes", action="store_true", help="tag; without it, only show the plan")
    commands.add_parser("notes", help="print the notes in this version's tag")
    commands.add_parser("sums", help="check the set of files and write SHA256SUMS").add_argument("directory", type=Path)
    command = commands.add_parser("verify", help="check the files against SHA256SUMS")
    command.add_argument("directory", type=Path)
    command.add_argument("--python", type=Path, help="copy the wheels and source archive to this new directory")
    args = parser.parse_args()
    match args.command:
        case "prepare": prepare(args.version)
        case "push": push(args.yes)
        case "tag": tag(args.notes, args.yes)
        case "notes": print(checked_notes(tag_notes(f"v{version()}"), version()))
        case "sums": sums(args.directory)
        case "verify": verify(args.directory, args.python)


if __name__ == "__main__":
    main()
