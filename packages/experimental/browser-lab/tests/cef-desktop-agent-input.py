"""Verify assigned-tab browser input and takeover without switching the Windows input desktop."""

import importlib.util
from pathlib import Path
import sys

sys.dont_write_bytecode = True


if __name__ == '__main__':
    spec = importlib.util.spec_from_file_location('cef_desktop', Path(__file__).with_name('cef-desktop-site-permissions.py'))
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    sys.exit(fixture.main('agent-pointer'))
