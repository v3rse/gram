"""Offline protocol tests. The copied CLI can only start our stub driver."""
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[2]
ACTIONS = "fix repeat selection review rewrite undo focus append clean meaning".split()
APPS = "slack gmail-chrome gmail-zen discord signal whatsapp t3".split()
DRIVER = """
import json, os, sys
from pathlib import Path
assert os.environ["GRAM_ACCEPTANCE_REWRITE_DIR"] == "model-fixture"
assert os.environ["GRAM_CHECK_ELECTRON"] == "electron-fixture"
if Path(__file__).parent.name == "macos":
    assert sys.argv.pop() == "--macos-isolated-session"
    print("private driver stdout")
    print("private driver stderr", file=sys.stderr)
assert sys.argv[1::2] == ['--output', '--build', '--model']
out, build, model = sys.argv[2::2]
out = Path(out)
assert not list(out.iterdir())
assert Path(build).is_dir() and model == os.environ['EXPECTED_TIER']
data = json.loads(Path('stub.json').read_text())
attempt = data[int(out.name) - 1]
if attempt['result'] is not None:
    (out / 'results.json').write_text(json.dumps(attempt['result']))
    (out / 'proof').write_text('observation')
    if attempt.get('stale'):
        os.utime(out / 'proof', (1, 1))
sys.exit(attempt['exit'])
"""


def case(editor, action, kind="fixture"):
    return dict(editor=editor, id=action, kind=kind, status="pass",
                input="other" if action == "setup" else "shortcut",
                detail="Observed", evidence=["proof"])


class Protocol(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        repo = self.root / "checkout"
        self.cli = repo / "scripts/gram-qa"
        self.driver = self.cli.parent / "qa/verify/linux/run.py"
        self.driver.parent.mkdir(parents=True)
        shutil.copy(SCRIPTS / "gram-qa", self.cli)
        for file in (SCRIPTS / "qa/verify").glob("*.py"):
            shutil.copy(file, self.driver.parents[1])
        for args in (["init", "-q"], ["-c", "user.name=Fixture",
                     "-c", "user.email=fixture@example.org", "commit", "-qm", "base",
                     "--allow-empty", "--no-gpg-sign"]):
            subprocess.run(["git", *args], cwd=repo, check=True)
        self.build = self.root / "target"
        self.binary = self.build / "release/gram"
        self.binary.parent.mkdir(parents=True)
        self.binary.write_bytes(b"candidate")
        addon = self.build / "addon"
        addon.mkdir()
        (addon / "libgramaddon.so").write_bytes(b"compiled fixture")
        (addon / "gram.conf").write_text(f"[Addon]\nLibrary={addon}/libgramaddon\n")
        self.shared = self.cli.parent / "lib/private-session.sh"
        self.shared.parent.mkdir()
        self.shared.write_text("# fixture")
        self.out = self.root / "out"
        self.platform = "linux"
        self.model = "balanced"
        self.flags = []
        self.data = dict(schema=1, platform="linux", version="gram 1.0",
                         sha256=hashlib.sha256(b"candidate").hexdigest(),
                         model="balanced", cases=[case("setup", "setup")] + [
                             case(editor, action)
                             for editor in ("chromium", "electron", "gecko")
                             for action in ACTIONS])

    def invoke(self, expected, command, *args):
        env = dict(os.environ, EXPECTED_TIER=self.model, GRAM_ACCEPTANCE_REWRITE_DIR="model-fixture",
                   GRAM_CHECK_ELECTRON="electron-fixture", GRAM_MACOS_ISOLATED_SESSION="1")
        result = subprocess.run([self.cli, command, "--platform", self.platform,
                                 "--build", self.build, "--model", self.model, *args],
                                text=True, capture_output=True, cwd=self.root, env=env)
        self.assertEqual(result.returncode, expected, result.stderr + result.stdout)
        self.assertNotIn("Traceback", result.stderr)
        self.assertNotIn("private driver", result.stdout + result.stderr)
        if command != "verify" or self.platform != "macos" or "--macos-isolated-session" not in args:
            self.assertNotIn("title bar", result.stdout + result.stderr)
        return result.stdout

    def verify(self, expected, *attempts):
        self.driver.write_text(DRIVER)
        (self.root / "stub.json").write_text(json.dumps(
            attempts or [dict(result=self.data, exit=0)]))
        return self.invoke(expected, "verify", "--output", self.out,
                           "--repeat", str(len(attempts) or 1), *self.flags)

    def complete_report(self):
        self.verify(0)
        manual = self.root / "manual"
        manual.mkdir()
        (manual / "proof").write_text("private observations")
        cases = [case(app, action, "app") for app in APPS for action in ACTIONS]
        (manual / "results.json").write_text(json.dumps(dict(self.data, cases=cases)))
        args = ("report", self.out, "--manual", manual)
        self.invoke(0, *args)
        return args

    def test_linux_addon_is_part_of_the_candidate(self):
        args = self.complete_report()
        for name in ("libgramaddon.so", "gram.conf"):
            path = self.build / "addon" / name
            original = path.read_bytes()
            stamp = path.stat().st_mtime_ns
            with self.subTest(changed=name):
                path.write_bytes(original + b"# changed")
                os.utime(path, ns=(stamp, stamp))
                self.assertIn("candidate or model mismatch", self.invoke(2, *args))
            with self.subTest(missing=name):
                path.unlink()
                self.assertIn(f"candidate {name}", self.invoke(2, *args))
            path.write_bytes(original)
            os.utime(path, ns=(stamp, stamp))
            self.invoke(0, *args)

    def test_linux_addon_descriptor_must_select_the_candidate(self):
        (self.build / "addon/gram.conf").write_text("[Addon]\nLibrary=libgramaddon\n")
        self.assertIn("candidate gram.conf", self.verify(2))
        self.assertFalse(self.out.exists())

    def test_helper_tree_and_shared_session_are_part_of_the_revision(self):
        editor = self.driver.with_name("editor.html")
        editor.write_text("page")
        args = self.complete_report()
        cache = self.driver.parent / "__pycache__"
        cache.mkdir()
        (cache / "drive.cpython-311.pyc").write_bytes(b"cache")
        other = self.driver.parents[1] / "macos"
        other.mkdir()
        (other / "desktop.py").write_text("# unrelated platform")
        (self.cli.parent / "unrelated.sh").write_text("# unrelated script")
        (self.build / "addon/build.ninja").write_text("# unrelated build file")
        self.invoke(0, *args)
        for file in (editor, self.shared):
            with self.subTest(changed=file.name):
                original = file.read_bytes()
                file.write_bytes(b"changed")
                self.assertIn("stale harness", self.invoke(2, *args))
                file.write_bytes(original)
        editor.rename(editor.with_name("new.html"))
        self.assertIn("stale harness", self.invoke(2, *args))
        editor.with_name("new.html").unlink()
        self.assertIn("stale harness", self.invoke(2, *args))
        editor.write_text("page")
        helper = self.driver.parent / "nested/drive.py"
        helper.parent.mkdir()
        helper.write_text("# new")
        self.assertIn("stale harness", self.invoke(2, *args))
        helper.unlink()
        self.invoke(0, *args)

    def test_complete_run_and_manual_evidence(self):
        summary = self.verify(0)
        self.assertIn(self.data["sha256"], summary)
        self.assertIn("slack", summary)
        self.assertIn("physical", summary)
        self.invoke(2, "report", self.out)
        manual = self.root / "manual"
        manual.mkdir()
        (manual / "proof").write_text("private observations")
        cases = [case(app, action, "app") for app in APPS for action in ACTIONS]

        def review(status, expected):
            cases[0]["status"] = status
            (manual / "results.json").write_text(json.dumps(dict(self.data, cases=cases)))
            self.invoke(expected, "report", self.out, "--manual", manual)

        review("review", 2)
        review("fail", 1)
        review("pass", 0)
        os.utime(manual / "proof", (1, 1))
        self.assertIn("stale evidence", self.invoke(2, "report", self.out, "--manual", manual))
        (manual / "proof").write_text("new observations")
        cases[0]["kind"] = "fixture"
        review("pass", 2)

    def macos_fixture(self):
        self.platform = self.data["platform"] = "macos"
        self.driver = self.driver.parents[1] / "macos/run.py"
        self.driver.parent.mkdir()
        self.build = self.root / "gram.app"
        binary = self.build / "Contents/MacOS/gram"
        binary.parent.mkdir(parents=True)
        shutil.copy(self.binary, binary)
        self.data["cases"] = [case("setup", "setup")] + [case("appkit", a) for a in ACTIONS]

    def test_macos_welcome_cue_per_attempt_keeps_driver_output_private(self):
        self.macos_fixture()
        self.flags = ["--macos-isolated-session"]
        attempt = dict(result=self.data, exit=0)
        summary = self.verify(0, attempt, attempt)
        cues = [line for line in summary.splitlines() if "title bar" in line]
        self.assertEqual(len(cues), 2)
        for index, cue in enumerate(cues, 1):
            self.assertIn("Welcome", cue)
            self.assertIn("25 seconds", cue)
            self.assertIn("when Gram opens", cue)
            log = (self.out / f"{index}.log").read_text()
            self.assertIn("private driver stdout", log)
            self.assertIn("private driver stderr", log)

    def test_macos(self):
        self.macos_fixture()
        self.assertIn("--macos-isolated-session", self.verify(2))
        self.assertFalse((self.out / "1.log").exists())
        self.out = self.root / "isolated"
        self.flags = ["--macos-isolated"]
        self.verify(2)
        self.assertFalse(self.out.exists())
        self.flags = ["--macos-isolated-session"]
        args = self.complete_report()
        self.assertEqual(self.invoke(2, "report", self.out, *self.flags), "")
        for name in ("editor.m", "model.py"):
            with self.subTest(added=name):
                self.driver.with_name(name).write_text("new helper")
                self.assertIn("stale harness", self.invoke(2, *args))
                self.driver.with_name(name).unlink()

    def test_macos_opt_in_on_linux_is_invalid(self):
        self.flags = ["--macos-isolated-session"]
        self.verify(2)
        self.assertFalse(self.out.exists())

    def test_missing_driver_and_unsafe_output(self):
        self.assertIn("missing platform driver", self.invoke(2, "verify", "--output", self.out))
        self.invoke(2, "verify", "--output", self.cli.parent / "inside")
        self.assertFalse((self.cli.parent / "inside").exists())

    def test_preserve_failure_and_block_reuse(self):
        failure = dict(self.data, cases=[case("electron", "fix") | {"status": "fail"}])
        self.verify(1, dict(result=failure, exit=1), dict(result=self.data, exit=0))
        self.assertTrue((self.out / "2/results.json").is_file())
        self.verify(2)
        self.invoke(1, "report", self.out)
        first = self.out
        self.out = self.root / "next"
        self.verify(0)
        self.invoke(1, "report", first, self.out)

    def test_no_result_stale_or_nonzero_exit(self):
        for i, (result, code, stale) in enumerate([
            (None, 0, False), (self.data, 2, False), (self.data, -1, False),
            (self.data, 0, True), ({"schema": True}, 0, False),
        ]):
            with self.subTest(i=i):
                self.out = self.root / str(i)
                self.verify(2, dict(result=result, exit=code, stale=stale))

    def test_fast_run_cannot_cover_balanced(self):
        self.model = self.data["model"] = "fast"
        self.verify(0)
        self.model = "balanced"
        self.assertIn("model mismatch", self.invoke(2, "report", self.out))

    def test_wrong_identity(self):
        for field, value in (("schema", True), ("version", " "), ("model", "fast"),
                             ("platform", "macos"), ("sha256", "0" * 64)):
            with self.subTest(field=field):
                self.out = self.root / field
                self.verify(2, dict(result=self.data | {field: value}, exit=0))

    def test_no_substitution_or_invalid_evidence(self):
        row = self.data["cases"][1]
        for i, edit in enumerate([
            dict(id="extra"), dict(editor="slack", kind="app"), dict(id="repeat"),
            dict(kind="simulation"), dict(input="cli"), dict(input="other"),
            dict(status="review"), dict(status="blocked"), dict(status="skip"),
            dict(status="ok"), dict(status=[]), dict(evidence=[]), dict(evidence="proof"),
            dict(evidence=["../proof"]), dict(evidence=["/etc/hosts"]),
            dict(evidence=["absent"]), dict(evidence=["results.json"]),
        ]):
            with self.subTest(edit=edit):
                self.out = self.root / str(i)
                self.data["cases"][1] = row | edit
                self.verify(2)

    def test_independent_builds_and_versions_cannot_mix(self):
        self.verify(0)
        old = self.out
        self.out = self.root / "other"
        self.data["version"] = "gram 2.0"
        self.verify(0)
        self.assertIn("inconsistent version", self.invoke(2, "report", old, self.out))
        self.out = self.root / "rebuilt"
        self.binary.write_bytes(b"rebuilt")
        self.data["sha256"] = hashlib.sha256(b"rebuilt").hexdigest()
        self.verify(0)
        self.assertIn("candidate or model mismatch", self.invoke(2, "report", old, self.out))

    def test_manifest_and_harness(self):
        self.verify(0)
        self.driver.write_text(DRIVER + "# changed")
        self.assertIn("stale harness", self.invoke(2, "report", self.out))
        self.driver.write_text(DRIVER)
        path = self.out / "run.json"
        data = json.loads(path.read_text())
        data["repeat"] += 1
        path.write_text(json.dumps(data))
        self.assertIn("missing attempts", self.invoke(2, "report", self.out))
        path.write_text('{"schema": 0, "schema": 1}')
        self.assertIn("duplicate JSON key", self.invoke(2, "report", self.out))

    def test_report_rechecks_files_and_candidate(self):
        self.verify(0)
        proof = self.out / "1/proof"
        proof.write_text("changed")
        self.assertIn("changed", self.invoke(2, "report", self.out))
        proof.unlink()
        proof.symlink_to(self.binary)
        self.assertIn("evidence", self.invoke(2, "report", self.out))
        (self.out / "1/results.json").write_bytes(b"\xff")
        self.invoke(2, "report", self.out)
        self.binary.write_bytes(b"different")
        self.assertIn("candidate", self.invoke(2, "report", self.out))


if __name__ == "__main__":
    unittest.main()
