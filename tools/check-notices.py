"""Run from either binding workspace after `cargo fetch --locked`."""

import json
import re
import subprocess
from pathlib import Path

# Cargo license expression -> selected terms and their upstream files.
LICENSES = {
    "MIT OR Apache-2.0": ("MIT", "LICENSE-MIT"),
    "Apache-2.0 OR MIT": ("MIT", "LICENSE-MIT"),
    "Apache-2.0 OR GPL-2.0-only": ("Apache-2.0", "LICENSE-APACHE"),
    "Apache-2.0 WITH LLVM-exception": ("Apache-2.0 WITH LLVM-exception", "LICENSE"),
    "(MIT OR Apache-2.0) AND Unicode-3.0": ("MIT AND Unicode-3.0", "LICENSE-MIT", "LICENSE-UNICODE"),
}

metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--offline", "--format-version", "1"]))
base = Path(__file__).resolve().parents[1] / "rust-edlib-py"
notices = (base / "THIRD-PARTY-NOTICES").read_text(encoding="utf-8")
if Path(metadata["workspace_root"]) == base:
    notices += (base / "PYTHON-NOTICES").read_text(encoding="utf-8")

expected = set()
for package in metadata["packages"]:
    if package["source"] is None:
        continue
    name = package["name"]
    if package["license"] not in LICENSES:
        raise SystemExit(f"Review {name} license: {package['license']}")
    choice, *files = LICENSES[package["license"]]
    expected.add(f"- {name} {package['version']}: {choice}")
    root = Path(package["manifest_path"]).parent
    # Identical terms are printed once, separately from each crate's attribution.
    for path in [*(root / file for file in files), *root.glob("NOTICE*")]:
        text = path.read_text(encoding="utf-8")
        for paragraph in re.split(r"\n{2,}", text):
            if paragraph.strip() not in notices:
                raise SystemExit(f"Missing {name} {path.name} text: {paragraph.strip()[:80]}")
    if name == "pyo3":
        for source in ("src/buffer.rs", "src/types/mappingproxy.rs"):
            text = (root / source).read_text(encoding="utf-8")
            for copyright_line in re.findall(r"^// (Copyright .+)", text, re.MULTILINE):
                if copyright_line not in notices:
                    raise SystemExit(f"Missing {name} {source} attribution: {copyright_line}")

listed = {line for line in notices.splitlines() if line.startswith("- ")}
if listed != expected:
    raise SystemExit(f"Update the third-party notices: add {sorted(expected - listed)}, remove {sorted(listed - expected)}")
