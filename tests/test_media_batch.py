import io
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch
try:
    from PIL import Image
except ImportError:
    raise unittest.SkipTest("optional Pillow absent")
from rdc import media
from rdc.errors import RDCError


class Framing(unittest.TestCase):
    def test_exact_png_boundaries(self):
        buf = io.BytesIO()
        Image.new("RGB", (4, 3), "green").save(buf, "PNG")
        p = buf.getvalue()
        self.assertEqual(media._png_frames(p + p, 2), [p, p])
        for bad in (
            p,
            p + p[:-1],
            p + p + b"x",
            p + b"bad" + p,
            p + p[:8] + b"\xff" * 32,
        ):
            with self.assertRaises(ValueError):
                media._png_frames(bad, 2)


@unittest.skipUnless(
    shutil.which("ffmpeg") and shutil.which("ffprobe"), "FFmpeg required"
)
class Batch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.clip = Path(tmp.name) / "moving.mp4"
        subprocess.run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=24:d=3",
                "-c:v",
                "mpeg4",
                "-bf",
                "2",
                str(cls.clip),
            ],
            check=True,
            timeout=20,
        )

    def render(self, times, slow=False):
        with self.clip.open("rb") as src:
            deadline = time.monotonic() + 35
            meta = media._probe(src, deadline)
            if slow:
                meta.pop("_batch", None)
            with patch.object(media, "_decode", wraps=media._decode) as decoder:
                image, seeks = media._sheet(src, meta, times, 640, deadline)
                return (image.size, image.tobytes(), seeks), decoder.call_count

    def test_one_pass_matches_repeated_seeks(self):
        times = [2.5, 0, 0.25, 0.25, 1.01001, 0.333333]
        fast, n = self.render(times)
        self.assertEqual(n, 1)
        slow, n = self.render(times, True)
        self.assertEqual(n, len(set(times)))
        self.assertEqual(fast, slow)

    def test_late_window_matches_seeks_with_duplicates_and_reordering(self):
        self.clip = self.clip.parent / "late.mp4"
        subprocess.run(
            ["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
             "testsrc2=s=320x180:r=24:d=12", "-c:v", "mpeg4", "-bf", "2",
             str(self.clip)], check=True, timeout=20,
        )
        times = [10.25, 9.125, 9.125, 9.666667, 10.51]
        fast, count = self.render(times)
        self.assertEqual(count, 1)
        slow, _ = self.render(times, True)
        self.assertEqual(fast, slow)

    def test_incomplete_batch_retries_individual_seeks(self):
        original = media._decode

        def short(src, name, args, *rest):
            if "-fps_mode" in args:
                return b"truncated"
            return original(src, name, args, *rest)

        times = [0.1, 0.4, 1.5]
        expected, _ = self.render(times, True)
        with patch.object(media, "_decode", short):
            actual, n = self.render(times)
        self.assertEqual(n, len(times) + 1)
        self.assertEqual(actual, expected)

    def test_same_frame_and_final_interval(self):
        times = [0.001, 0.002, 2.999]
        self.assertEqual(self.render(times)[0], self.render(times, True)[0])

    def test_timeout_propagates(self):
        original = media._decode

        def timeout(src, name, args, *rest):
            if "-fps_mode" in args:
                raise RDCError("media_timeout", "expired")
            return original(src, name, args, *rest)

        with (
            patch.object(media, "_decode", timeout),
            self.assertRaises(RDCError) as exc,
        ):
            self.render([0.1, 0.4, 1.5])
        self.assertEqual(exc.exception.code, "media_timeout")

    def test_sparse_or_unreliable_timing_skips_batch(self):
        with self.clip.open("rb") as src:
            meta = media._probe(src, time.monotonic() + 20)
            video, origin = meta["_batch"]
            with patch.object(
                media, "_decode", side_effect=AssertionError("unexpected scan")
            ):
                for changes, start, times in [
                    ({}, origin, [0, 100, 200]),
                    ({}, 1, [0, 0.25, 0.5]),
                    ({"r_frame_rate": "30/1"}, origin, [0, 0.25, 0.5]),
                    ({"time_base": "0/0"}, origin, [0, 0.25, 0.5]),
                    ({}, origin, [0.001, 0.002, 1]),
                    ({}, origin, [0, 0.5, 2.999]),
                ]:
                    info = dict(meta, _batch=(dict(video, **changes), start))
                    self.assertIsNone(
                        media._batch_frames(
                            src, info, times, 640, time.monotonic() + 30
                        )
                    )

    def test_fractional_rate_and_frame_boundaries(self):
        p = self.clip.parent / "fractional.mp4"
        subprocess.run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30000/1001:d=2",
                "-c:v",
                "mpeg4",
                str(p),
            ],
            check=True,
            timeout=20,
        )
        self.clip = p
        times = [0, 1001 / 30000 - 0.000001, 4004 / 30000 + 0.000001, 0.51, 1.6]
        fast, n = self.render(times)
        self.assertEqual(n, 1)
        self.assertEqual(fast, self.render(times, True)[0])

    def test_compatible_decoder_failure_uses_existing_path(self):
        original = media._decode

        def unsupported(src, name, args, *rest):
            if "-fps_mode" in args:
                raise RDCError("media_decode_failed", "unsupported batch options")
            return original(src, name, args, *rest)

        times = [0.1, 0.4, 1.5]
        expected, _ = self.render(times, True)
        with patch.object(media, "_decode", unsupported):
            actual, n = self.render(times)
        self.assertEqual(n, len(times) + 1)
        self.assertEqual(actual, expected)

    def test_sparse_pair_uses_independent_offsets_and_preserves_order(self):
        import threading
        from rdc.config import Settings
        from rdc.files import Files
        files = Files(Settings(self.clip.parent/'state',[self.clip.parent]))
        times = [2.999, 0.5, 1.2, 0.5]
        original = media._frame
        seen = []
        barrier = threading.Barrier(2, timeout=4)

        def paired(src, *args):
            seen.append((src.fileno(),args[1]))
            if len(seen) <= 2:
                barrier.wait()
            return original(src, *args)

        with patch.object(media, '_frame', paired):
            actual = media.preview(files,str(self.clip),times_seconds=times,max_edge=640)
        self.assertNotEqual(seen[0][0],seen[1][0])
        self.assertEqual(sum(stamp == 0.5 for _,stamp in seen),1)
        self.assertEqual(len(seen),4)  # three distinct seeks and the final-frame retry
        self.assertEqual(actual['requested_seconds'],times)
        self.assertLess(actual['seek_seconds'][0],times[0])
        with patch.object(media, '_extra_decoder') as slot:
            slot.acquire.return_value = False
            serial = media.preview(files,str(self.clip),times_seconds=times,max_edge=640)
        self.assertEqual(actual,serial)

    def test_replacement_descriptor_is_rejected(self):
        from rdc.config import Settings
        from rdc.files import Files
        files = Files(Settings(self.clip.parent/'state',[self.clip.parent]))
        other = self.clip.parent/'other.mp4'
        shutil.copyfile(self.clip,other)
        with patch.object(files, '_open_regular',side_effect=[
                files._open_regular(self.clip), files._open_regular(other)]):
            with self.assertRaises(RDCError) as error:
                media.preview(files,str(self.clip),times_seconds=[0, .5, 2.999])
            self.assertEqual(error.exception.code, 'conflict')
