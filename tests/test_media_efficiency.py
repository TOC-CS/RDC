import contextlib
import tempfile, unittest, time, shutil, subprocess
from pathlib import Path
from unittest.mock import patch
from PIL import Image
from rdc import media
from rdc.config import Settings
from rdc.engine import Engine


class Efficiency(unittest.TestCase):
    def test_info_validates_oriented_crop_without_render(self):
        with tempfile.TemporaryDirectory() as d, contextlib.ExitStack() as stack:
            root = Path(d).resolve()
            e = Engine(
                Settings(
                    root / "state",
                    [root],
                    allow_exec=False,
                    desktop_mode="disabled",
                    browser_backend="disabled",
                )
            )
            stack.callback(e.close)
            p = root / "turned.jpg"
            ex = Image.Exif()
            ex[274] = 6
            Image.new("RGB", (90, 45), "blue").save(p, exif=ex)

            def info(crop):
                return e.call(
                    "rdc_media_preview", dict(file_path=str(p), view="info", crop=crop)
                )

            with patch(
                "rdc.file_images._encode", side_effect=AssertionError("unneeded encode")
            ):
                r = info([0, 50, 30, 20])
                self.assertTrue(r["ok"], r)
                self.assertEqual((r["display_width"], r["display_height"]), (45, 90))
                self.assertFalse(
                    {"data", "preview_bytes", "mime_type", "preview", "width", "height"}
                    & r.keys()
                )
                self.assertFalse(info([40, 0, 20, 20])["ok"])
                p.write_bytes(p.read_bytes()[:100])
                self.assertFalse(info(None)["ok"])

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_frame_transfer_preserves_pixels(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "clip.mp4"
            subprocess.run(
                [
                    "ffmpeg",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=320x180:d=1",
                    "-c:v",
                    "mpeg4",
                    str(p),
                ],
                check=True,
            )
            old = media._decode

            def reference(source, name, args, *rest):
                self.assertIn("-compression_level", args)
                i = args.index("-compression_level")
                return old(source, name, args[:i] + args[i + 2 :], *rest)

            with p.open("rb") as src:
                args = (src, 0, 0.2, 240, time.monotonic() + 20)
                frame = media._frame(*args)
                with patch.object(media, "_decode", reference):
                    ref = media._frame(*args)
                self.assertEqual(frame.size, ref.size)
                self.assertEqual(frame.tobytes(), ref.tobytes())
