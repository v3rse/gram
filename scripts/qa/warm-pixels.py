#!/usr/bin/env python3
"""Count warm pixels in a screenshot of the private Always-on fixture."""

import os
from pathlib import Path
import subprocess
import sys
import time

from PIL import Image

CAPTURE_ATTEMPTS = 3
CAPTURE_TIMEOUT = 2
RETRY_DELAY = 0.1


def main(args):
    if len(args) != 1:
        print('Usage: warm-pixels.py SCREENSHOT', file=sys.stderr)
        return 2
    path = Path(args[0])
    if (os.environ.get('XDG_RUNTIME_DIR') != str(path.parent / 'runtime')
            or not os.environ.get('HYPRLAND_INSTANCE_SIGNATURE')):
        print('FAIL: warm-pixels.py runs only inside scripts/lib/private-session.sh.', file=sys.stderr)
        return 1

    for attempt in range(1, CAPTURE_ATTEMPTS + 1):
        try:
            path.unlink(missing_ok=True)
            subprocess.run(['grim', str(path)], stdout=subprocess.DEVNULL,
                           timeout=CAPTURE_TIMEOUT, check=True)
            with Image.open(path, formats=('PNG',)) as screenshot:
                data = screenshot.convert('RGB').tobytes()
        except (OSError, subprocess.SubprocessError) as error:
            if attempt == CAPTURE_ATTEMPTS:
                print(f'Screenshot capture failed after {attempt} attempts: {error}', file=sys.stderr)
                return 1
            print(f'Screenshot capture attempt {attempt} failed: {error}', file=sys.stderr)
            time.sleep(RETRY_DELAY)
            continue

        # A decodable frame is evidence even if it has no warm pixels.
        count = sum(
            1
            for i in range(0, len(data), 3)
            if data[i] > 220 and 165 < data[i + 1] < 205 and 80 < data[i + 2] < 115
        )
        print(count)
        return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
