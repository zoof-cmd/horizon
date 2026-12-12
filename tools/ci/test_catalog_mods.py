import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
import zipfile
from unittest.mock import patch

import catalog_mods


class CatalogTests(unittest.TestCase):
    def test_build_includes_verified_transitive_dependencies(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mods").mkdir()
            (root / "revoked.toml").write_text("")
            packages = {}
            for name, dependency in (("a", "b"), ("b", "c"), ("c", None)):
                buf = io.BytesIO()
                with zipfile.ZipFile(buf, "w") as archive:
                    archive.writestr("horizon-mod.toml", f'[dependencies]\n{dependency} = "*"\n' if dependency else "")
                packages[name] = buf.getvalue()
                digest = hashlib.sha256(packages[name]).hexdigest()
                (root / f"mods/{name}.toml").write_text(
                    f'id="{name}"\nkind="native-mod"\n[[versions]]\nversion="1"\n'
                    f'file="{name}.hmod"\nsha256="{digest}"\n'
                )
            arguments = ["catalog_mods.py", "--catalog", str(root)]
            for name in ("sdk", "build", "resources", "source", "checker", "builder", "logs"):
                arguments += ["--" + name, str(root / name)]
            arguments += ["--release-host", "https://github.com/horizon-rust/horizon-mods/releases/download/",
                          "--shard", "0", "--shards", "3", "--i-consent-to-build-native-mods-in-ci"]

            def download(url, **kwargs):
                name = url.rsplit("/", 1)[-1].removesuffix(".hmod")
                return contextlib.closing(io.BytesIO(packages[name]))

            def check(command, stdout, **kwargs):
                package = Path(command[2])
                name = package.stem
                stdout.write(json.dumps({"report": {"id": name, "version": "1",
                                                    "sha256": hashlib.sha256(package.read_bytes()).hexdigest()}}))
                return type("Result", (), {"returncode": 0, "stderr": ""})()

            def build(command, log, timeout):
                home = Path(command[command.index("--home") + 1])
                self.assertEqual((home / "horizon-mods.txt").read_text(),
                                 "mod.a:true\nmod.b:true\nmod.c:true\n")
                self.assertEqual(sorted(p.name for p in (home / "horizon-native-mods").iterdir()),
                                 ["a.hmod", "b.hmod", "c.hmod"])
                return 0

            summary = root / "summary"
            with patch.object(sys, "argv", arguments), patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}), \
                    patch.object(catalog_mods.urllib.request, "urlopen", side_effect=download), \
                    patch.object(catalog_mods.subprocess, "run", side_effect=check) as checker, \
                    patch.object(catalog_mods, "run", side_effect=build), contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertEqual(catalog_mods.main(), 0)
            self.assertEqual(checker.call_count, 3)
            self.assertIn("| a | 1 | OK |", summary.read_text())
            self.assertIn("CATALOG_SUMMARY shard=0 ok=1 fail=0", output.getvalue())
            def bad_dependency(command, stdout, **kwargs):
                if Path(command[2]).stem == "b":
                    stdout.write(json.dumps({"ok": False, "error": "invalid signature"}))
                    return type("Result", (), {"returncode": 1, "stderr": ""})()
                return check(command, stdout, **kwargs)
            with patch.object(sys, "argv", arguments), patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}), \
                    patch.object(catalog_mods.urllib.request, "urlopen", side_effect=download), \
                    patch.object(catalog_mods.subprocess, "run", side_effect=bad_dependency), \
                    patch.object(catalog_mods, "run") as builder, contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(catalog_mods.main(), 1)
            builder.assert_not_called()
            self.assertIn("FAIL: dependency b: signature/integrity: invalid signature", summary.read_text())

    def test_recursive_dependencies_and_optional_side(self):
        manifests = {
            "a": {"dependencies": {"b": "^1", "optional": {"version": "*", "optional": True},
                                   "server": {"version": "*", "side": "server"}}},
            "b": {"dependencies": {"c": "*"}},
            "c": {},
        }
        self.assertEqual(catalog_mods.resolve_dependencies("a", lambda name: manifests[name]), ["a", "b", "c"])

    def test_dependency_errors_name_failing_dependency_and_cycles(self):
        def missing(name):
            if name == "a":
                return {"dependencies": {"b": "*"}}
            raise ValueError("signature/integrity: bad signature")
        with self.assertRaisesRegex(ValueError, "dependency b: signature/integrity"):
            catalog_mods.resolve_dependencies("a", missing)
        with self.assertRaisesRegex(ValueError, "dependency a:.*cycle"):
            catalog_mods.resolve_dependencies("a", lambda _: {"dependencies": {"a": "*"}})

    def test_classification_and_build_log_diagnostic(self):
        self.assertEqual(catalog_mods.category("dependency b: bad signature"), "dependency")
        self.assertEqual(catalog_mods.category("not in the releases list"), "pin not in releases list")
        self.assertEqual(catalog_mods.category("source Horizon's releases list doesn't pin"), "pin not in releases list")
        self.assertEqual(catalog_mods.category("lockfile graph conflict"), "lockfile graph")
        self.assertEqual(catalog_mods.category("signature/integrity: revoked"), "signature/revoked")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "build.log"
            path.write_text("Compiling foo\nerror[E0425]: cannot find value\n  details\n")
            with contextlib.redirect_stdout(io.StringIO()) as stdout:
                detail = catalog_mods.compile_diagnostic("Compiling registry mod libraries failed", path, "foo")
            self.assertEqual(detail, "error[E0425]: cannot find value")
            self.assertIn("::group::", stdout.getvalue())
            self.assertIn("cannot find value", stdout.getvalue())

    def test_identifies_dependency_left_out_or_incompatible(self):
        self.assertEqual(catalog_mods.dependency_failure(
            "a requires b ^1, but installed version is 2", [], ["b"]),
            "dependency b: a requires b ^1, but installed version is 2")
        self.assertEqual(catalog_mods.dependency_failure(
            "build failed", ['{"label":"b was left out: failed"}'], ["b"]),
            "dependency b: build failed")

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
