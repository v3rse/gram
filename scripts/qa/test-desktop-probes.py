#!/usr/bin/env python3
"""Exercise the warm capsule pixel probe and typing arguments without a desktop."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from PIL import Image

HERE = Path(__file__).resolve().parent


class WarmPixelsTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.scratch = Path(temp.name)
        Image.new('RGB', (10, 3), (240, 180, 90)).save(self.scratch / 'warm.png')
        Image.new('RGB', (10, 3)).save(self.scratch / 'cold.png')
        grim = self.scratch / 'grim'
        grim.write_text('''#!/bin/sh
set -eu
attempts="$FIXTURE_DIR/attempts"
printf 'capture\n' >>"$attempts"
case $(sed -n "$(wc -l <"$attempts")p" "$FIXTURE_DIR/control") in
    fail) cp "$FIXTURE_DIR/warm.png" "$1"; exit 7 ;;
    missing) exit 0 ;;
    empty) : >"$1" ;;
    invalid) printf 'not an image' >"$1" ;;
    hang) exec sleep 20 ;;
    warm) cp "$FIXTURE_DIR/warm.png" "$1" ;;
    cold) cp "$FIXTURE_DIR/cold.png" "$1" ;;
esac
''')
        grim.chmod(0o755)
        self.env = dict(os.environ, PATH=f'{self.scratch}:{os.environ["PATH"]}',
                        FIXTURE_DIR=str(self.scratch), HYPRLAND_INSTANCE_SIGNATURE='fixture',
                        XDG_RUNTIME_DIR=str(self.scratch / 'runtime'))

    def probe(self, *captures):
        (self.scratch / 'control').write_text('\n'.join(captures) + '\n')
        shot = self.scratch / 'shot.png'
        # A leftover warm frame must not be used when grim writes nothing.
        shot.write_bytes((self.scratch / 'warm.png').read_bytes())
        done = subprocess.run([sys.executable, str(HERE / 'warm-pixels.py'), str(shot)],
                              env=self.env, capture_output=True, text=True, timeout=10)
        attempts = (self.scratch / 'attempts').read_text().splitlines()
        return done, len(attempts)

    def test_painted_capsule(self):
        done, attempts = self.probe('warm')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.strip(), '30')
        self.assertEqual(attempts, 1)

    def test_retries_capture_errors(self):
        done, attempts = self.probe('fail', 'empty', 'warm')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.strip(), '30')
        self.assertEqual(attempts, 3)

    def test_retries_a_capture_that_times_out(self):
        done, attempts = self.probe('hang', 'warm')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn('timed out', done.stderr)
        self.assertEqual(done.stdout.strip(), '30')
        self.assertEqual(attempts, 2)

    def test_stops_after_three_capture_errors(self):
        done, attempts = self.probe('fail', 'missing', 'invalid', 'warm')
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertEqual(done.stdout, '')
        self.assertIn('Screenshot capture failed after 3 attempts', done.stderr)
        self.assertEqual(attempts, 3)

    def test_does_not_retry_a_valid_unpainted_frame(self):
        done, attempts = self.probe('empty', 'cold', 'warm')
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.strip(), '0')
        self.assertEqual(attempts, 2)


class TypingArgumentsTest(unittest.TestCase):
    def test_bad_argument_counts(self):
        env = dict(os.environ)
        env.pop('HYPRLAND_INSTANCE_SIGNATURE', None)
        for args in ([], ['config'], ['config', 'surface'], ['config', 'surface', 'state', 'extra']):
            with self.subTest(args=args):
                done = subprocess.run([sys.executable, str(HERE / 'typing-feel.py'), *args],
                                      env=env, capture_output=True, text=True, timeout=5)
                self.assertEqual(done.returncode, 2, done.stderr)
                self.assertEqual(done.stderr.strip(), 'Usage: typing-feel.py CONFIG SURFACE_LOG STATE_LOG')
                self.assertEqual(done.stdout, '')

    def test_valid_arguments_still_require_a_private_session(self):
        env = dict(os.environ)
        env.pop('HYPRLAND_INSTANCE_SIGNATURE', None)
        done = subprocess.run([sys.executable, str(HERE / 'typing-feel.py'), 'config', 'surface', 'state'],
                              env=env, capture_output=True, text=True, timeout=5)
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn('runs only inside scripts/lib/private-session.sh', done.stderr)


if __name__ == '__main__':
    unittest.main()
