import re
import tomllib
import unittest
from importlib.metadata import distribution
from pathlib import Path

import rust_edlib as ed

ROOT = Path(__file__).resolve().parents[2]


class DistributionTests(unittest.TestCase):
    def test_installed_package(self):
        package = distribution("rust-edlib")
        self.assertEqual(package.version, ed.__version__)
        manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(package.version, manifest["package"]["version"])
        self.assertFalse(package.requires)
        files = {path.as_posix(): Path(path.locate()) for path in package.files or ()}
        for name in ("rust_edlib/py.typed", "rust_edlib/_native.pyi"):
            self.assertTrue(files[name].is_file())
        # Maturin moves pyproject.toml and its license files to the sdist root.
        project = ROOT if (ROOT / "pyproject.toml").is_file() else ROOT / "rust-edlib-py"
        licenses = {
            "LICENSE-MIT": ROOT / "LICENSE",
            "THIRD-PARTY-NOTICES": project / "THIRD-PARTY-NOTICES",
            "PYTHON-NOTICES": project / "PYTHON-NOTICES",
        }
        self.assertCountEqual(package.metadata.get_all("License-File") or (), licenses)
        for name, source in licenses.items():
            with self.subTest(license=name):
                installed = files[f"rust_edlib-{package.version}.dist-info/licenses/{name}"]
                self.assertEqual(installed.read_text(encoding="utf-8"), source.read_text(encoding="utf-8"))

    def test_documented_examples(self):
        # Maturin relocates the guide and rewrites the binding manifest in sdists.
        bindings = ROOT / "rust-edlib-py"
        manifest = tomllib.loads((bindings / "Cargo.toml").read_text(encoding="utf-8"))
        guide = bindings / manifest["package"]["readme"]
        for name, text in [
            ("PyPI", distribution("rust-edlib").metadata["Description"]),
            ("README.md", (ROOT / "README.md").read_text(encoding="utf-8")),
            ("docs/python.md", guide.read_text(encoding="utf-8")),
        ]:
            blocks = re.findall(r"^```python\n(.*?)^```$", text, re.MULTILINE | re.DOTALL)
            self.assertTrue(blocks, name)
            for i, block in enumerate(blocks):
                with self.subTest(document=name, example=i):
                    exec(compile(block, name, "exec"), {})
