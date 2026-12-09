"""Check production Swift frame decisions against Rust timing cases on macOS."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests" / "fixtures"
sys.path[:0] = [str(ROOT), str(ROOT / "tests")]

import rdc.desktop_preview as preview
from test_desktop_preview import frame


def main():
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory).resolve()
        oracle = tmp / "oracle"
        subprocess.run(["rustc", "-Dwarnings", FIXTURES / "preview_clock.rs",
                        "-o", oracle], check=True, timeout=60)
        cases = tmp / "cases"
        with cases.open("wb") as out:
            subprocess.run([oracle], stdout=out, check=True, timeout=10)
        source = ROOT / "rdc" / "native" / "DesktopPreview.swift"
        viewer, marker, _ = source.read_text().partition("@main")
        if not marker:
            raise RuntimeError("Missing viewer entry point")
        native = tmp / "native"
        native.mkdir()
        (native / source.name).write_text(
            viewer + (FIXTURES / "preview_clock.swift").read_text()
        )
        with patch.object(preview, "__file__", str(tmp / "desktop_preview.py")):
            binary = preview.NativeDesktopBackend(tmp).prepare()
        packet = dict(frame("session"), preview_id="preview", status="frame")
        result = subprocess.run([binary, cases], input=json.dumps(packet), text=True,
                                capture_output=True, check=True, timeout=30)
        if result.stdout.strip() != "verified 1024":
            raise RuntimeError("Incomplete clock comparison")
        print(result.stdout.strip())


if __name__ == "__main__":
    main()
