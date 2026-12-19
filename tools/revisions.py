"""Measure the previous stable release and this checkout with the same controls."""

import argparse
import csv
import platform
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

from regressions import ROUNDS, report

ROOT = Path(__file__).resolve().parents[1]
PANELS = ("default", "width", "search", "incremental")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def previous_release():
    # Version order, not tag date: ignore pre-releases, unrelated branches and
    # the tag for the checkout's own version, even when running on that tag.
    if git("rev-parse", "--is-shallow-repository") == "true":
        raise SystemExit("Fetch complete history and tags before comparing releases")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    current = tuple(map(int, re.split(r"[-+]", version, maxsplit=1)[0].split(".")))
    tags = git("tag", "--merged", "HEAD", "--list", "v*").splitlines()
    releases = {tuple(map(int, tag[1:].split("."))): tag for tag in tags
                if re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag)}
    previous = max((v for v in releases if v < current), default=None)
    if previous is None:
        raise SystemExit(f"No stable release before {version}; fetch the release tags")
    tag = releases[previous]
    revision = git("rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}")
    package = tomllib.loads(git("show", f"{revision}:Cargo.toml"))["package"]
    if package["name"] != "rust-edlib" or package["version"] != tag[1:]:
        raise SystemExit(f"{tag} does not match the rust-edlib manifest at {revision}")
    return tag, revision


def measure(directory, baseline, panels, smoke):
    for panel in panels:
        command = ["sh", "tools/controls.sh"]
        if panel != "default":
            command += ["--panel", panel]
        if smoke:
            command.append("--smoke")
        for mode, flags in (("time", ["--repeat", str(len(ROUNDS))]), ("heap", ["--heap"])):
            path = directory / f"{panel}-{mode}.tsv"
            print(f"Measuring {path}", file=sys.stderr)
            with path.open("w") as rows, path.with_suffix(".log").open("w") as log:
                subprocess.run([*command, *flags, f"auto:{baseline}", "auto:."], cwd=ROOT,
                               stdout=rows, stderr=log, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new directory for raw measurements and logs")
    parser.add_argument("--platform", default=platform.machine(), help="runner label")
    parser.add_argument("--smoke", action="store_true", help="use the smaller control fixtures")
    args = parser.parse_args()
    tag, revision = previous_release()
    args.directory.mkdir(parents=True)
    with (args.directory / "runner.txt").open("w") as info:
        print(f"source 1: {tag} {revision}\nsource 2: working tree at {git('rev-parse', 'HEAD')}", file=info)
        print(args.platform, platform.platform(), file=info, flush=True)
        subprocess.run(["rustc", "-vV"], cwd=ROOT, stdout=info, check=True)
        if sys.platform == "linux":
            subprocess.run(["lscpu"], stdout=info, check=True)
    with tempfile.TemporaryDirectory(prefix="edlib-revisions-") as temp:
        archive = Path(temp) / "release.tar"
        subprocess.run(["git", "archive", "-o", archive, revision, "src"], cwd=ROOT, check=True)
        subprocess.run(["tar", "-xf", archive, "-C", temp], check=True)
        measure(args.directory, temp, PANELS, args.smoke)
    report(args.directory, tag, args.platform, PANELS)


if __name__ == "__main__":
    try:
        main()
    except (OSError, csv.Error, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Cannot compare releases: {error}") from error
