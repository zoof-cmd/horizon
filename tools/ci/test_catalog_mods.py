import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import catalog_mods


class CatalogTests(unittest.TestCase):
    def test_consent_is_required(self):
        args = ["catalog_mods.py"]
        for name in ("catalog", "sdk", "build", "resources", "source", "checker", "builder", "logs"):
            args += ["--" + name, "/unused"]
        args += ["--release-host", "unused", "--shard", "0", "--shards", "1"]
        with patch.object(sys, "argv", args), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as error:
                catalog_mods.main()
        self.assertEqual(error.exception.code, 2)

    def test_failed_signature_never_reaches_builder(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mods").mkdir()
            (root / "revoked.toml").write_text("")
            digest = hashlib.sha256(b"package").hexdigest()
            (root / "mods/example.toml").write_text(
                f'id = "example"\nkind = "native-mod"\nkey = "key"\n'
                f'[[versions]]\nversion = "1.0"\nfile = "example.hmod"\n'
                f'sha256 = "{digest}"\nsignature = "bad"\n'
            )
            arguments = ["catalog_mods.py", "--catalog", str(root)]
            for name in ("sdk", "build", "resources", "source", "checker", "builder", "logs"):
                arguments += ["--" + name, str(root / name)]
            arguments += ["--release-host", "https://github.com/horizon-rust/horizon-mods/releases/download/",
                          "--shard", "0", "--shards", "1", "--i-consent-to-build-native-mods-in-ci"]
            summary = root / "summary"

            def check(command, stdout, **kwargs):
                stdout.write(json.dumps({"ok": False, "error": "signature mismatch"}))
                return type("Result", (), {"returncode": 1, "stderr": ""})()

            with patch.object(sys, "argv", arguments), patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}), \
                    patch.object(catalog_mods.urllib.request, "urlopen", return_value=contextlib.closing(io.BytesIO(b"package"))), \
                    patch.object(catalog_mods.subprocess, "run", side_effect=check), \
                    patch.object(catalog_mods, "run") as builder:
                self.assertEqual(catalog_mods.main(), 1)
            builder.assert_not_called()
            self.assertIn("FAIL: signature/integrity: signature mismatch", summary.read_text())

    def test_summary_escapes_table_separators(self):
        self.assertEqual(catalog_mods.cell("one|two\nthree"), r"one\|two three")


if __name__ == "__main__":
    unittest.main()
