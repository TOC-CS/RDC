import base64
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from rdc.config import Settings
from rdc.engine import Engine


class FilePages(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.engine = Engine(Settings(self.root / "state", [self.root]))
        self.addCleanup(self.engine.close)
        self.path = self.root / "fixture"
        self.raw = "aé水🙂z".encode() + bytes([0, 255])
        self.path.write_bytes(self.raw)

    def page(self, **args):
        return self.engine.call("rdc_file_read", dict(file_path=str(self.path), **args))

    def test_every_split_reassembles_exact_source(self):
        digest = hashlib.sha256(self.raw).hexdigest()
        for split in range(1, len(self.raw)):
            a = self.page(mode="bytes", limit=split)
            self.assertTrue(a["ok"], a)
            self.assertEqual(a["next_offset"], split)
            self.assertEqual(a["sha256"], digest)
            self.assertTrue(a["truncated"])
            b = self.page(mode="bytes", offset=a["next_offset"], expected_sha256=a["sha256"])
            self.assertTrue(b["ok"], b)
            self.assertFalse(b["truncated"])
            self.assertNotIn("text", b)
            data = b"".join(base64.b64decode(p["data_base64"], validate=True) for p in (a,b))
            self.assertEqual(data, self.raw)
            self.assertEqual(hashlib.sha256(data).hexdigest(), b["sha256"])

    def test_replacement_between_pages_is_a_conflict(self):
        a = self.page(mode="bytes", limit=1)
        self.assertTrue(a["ok"], a)
        self.path.write_bytes(b"x" * len(self.raw))
        b = self.page(mode="bytes", offset=1, expected_sha256=a["sha256"])
        self.assertEqual(b["error"]["code"], "conflict")
        self.assertNotIn("data_base64", b)

    def test_same_size_replacement_during_read_fails_closed(self):
        original = hashlib.sha256
        replaced = False
        def change(data=b"", *args, **kwargs):
            nonlocal replaced
            if data == self.raw and not replaced:
                replaced = True
                other = self.root / "other"
                other.write_bytes(b"x" * len(self.raw))
                other.replace(self.path)
            return original(data, *args, **kwargs)
        with patch("rdc.files.hashlib.sha256", change):
            result = self.engine.files
            from rdc.errors import RDCError
            with self.assertRaises(RDCError) as exc:
                result.read(str(self.path), mode="text")
            self.assertEqual(exc.exception.code, "conflict")
        self.assertTrue(replaced)

    def test_full_text_hash_uses_returned_bytes_and_preserves_schema(self):
        self.path.write_bytes(b"hello")
        with patch("rdc.files.hashlib.file_digest", side_effect=AssertionError("second pass")):
            reply = self.page()
        self.assertEqual(reply["text"], "hello")
        self.assertEqual(reply["sha256"], hashlib.sha256(b"hello").hexdigest())
        self.assertNotIn("data_base64", reply)

    def test_large_file_resume_and_empty_end(self):
        raw = bytes(range(256)) * 2050
        self.path.write_bytes(raw)
        digest = hashlib.sha256(raw).hexdigest()
        for offset in [0, 262143, len(raw)]:
            reply = self.page(mode="bytes", offset=offset, expected_sha256=digest)
            self.assertTrue(reply["ok"], reply)
            self.assertEqual(base64.b64decode(reply["data_base64"]),raw[offset:offset+262144])
            self.assertEqual(reply["sha256"],digest)

    def test_denied_path_and_partial_batch(self):
        private = self.root / "state" / "private.txt"
        private.write_bytes(b"private")
        denied = self.engine.call("rdc_file_read",dict(file_path=str(private),mode="bytes"))
        self.assertEqual(denied["error"]["code"], "path_denied")
        self.assertNotIn("data_base64", denied)
        batch = self.engine.call("rdc_file_read_many",dict(file_paths=[str(self.path),str(private)]))
        self.assertEqual([v["ok"] for v in batch["results"]],[True,False])

    def test_text_and_image_contracts_remain_separate(self):
        wrong = self.page(mode="text", expected_sha256="a" * 64)
        self.assertEqual(wrong["error"]["code"], "invalid_arguments")
        past = self.page(mode="bytes", offset=len(self.raw) + 1)
        self.assertEqual(past["error"]["code"], "invalid_arguments")
        self.path.write_bytes(b"")
        empty = self.page(mode="bytes")
        self.assertEqual(empty["data_base64"], "")
        self.assertEqual(empty["sha256"], hashlib.sha256(b"").hexdigest())
        self.assertFalse(empty["truncated"])

    def test_canonical_grant_does_not_resolve_every_parent_again(self):
        nested = self.root / "one" / "two" / "three"
        nested.mkdir(parents=True)
        target = nested / "item"
        target.write_bytes(self.raw)
        calls = []
        resolve = Path.resolve

        def counted(path, *args, **kwargs):
            calls.append(path)
            return resolve(path, *args, **kwargs)

        with patch.object(Path, "resolve", counted):
            self.assertEqual(self.engine.files.resolve(str(target)), target)
        self.assertEqual(calls.count(target), 1)
        self.assertNotIn(nested, calls)

    def test_text_pages_preserve_complete_unicode_characters(self):
        text = "Aé水🙂" * 7 + "z"
        raw = text.encode()
        self.path.write_bytes(raw)
        for mode in ("auto", "text"):
            for limit in range(4, 14):
                pos = 0
                chunks = []
                while pos < len(raw):
                    page = self.page(mode=mode, offset=pos, limit=limit)
                    self.assertTrue(page["ok"], page)
                    self.assertGreater(page["next_offset"], pos)
                    self.assertLessEqual(page["next_offset"] - pos, limit)
                    self.assertEqual(page["text"].encode(), raw[pos:page["next_offset"]])
                    self.assertEqual(page["sha256"], hashlib.sha256(raw).hexdigest())
                    pos = page["next_offset"]
                    self.assertEqual(page["truncated"], pos < len(raw))
                    chunks.append(page["text"])
                self.assertEqual("".join(chunks), text)

    def test_too_small_text_page_explains_how_to_progress(self):
        self.path.write_text("🙂end", encoding="utf-8")
        page = self.page(mode="text", limit=2)
        self.assertFalse(page["ok"])
        self.assertEqual(page["error"]["code"], "invalid_arguments")
        self.assertIn("bytes", page["error"]["message"])
        self.assertEqual(self.page(mode="text", limit=4)["text"], "🙂")

    def test_incomplete_sequence_at_eof_keeps_replacement_behavior(self):
        self.path.write_bytes(bytes([65, 255, 226, 130]))
        page = self.page(mode="text")
        self.assertEqual(page["text"], "A\ufffd\ufffd")
        self.assertEqual(page["next_offset"], 4)

    def test_one_item_batch_avoids_pool_and_retains_errors(self):
        with patch("rdc.engine.ThreadPoolExecutor", side_effect=AssertionError("unexpected pool")):
            def read(path):
                return self.engine.call("rdc_file_read_many", dict(file_paths=[str(path)]))["results"][0]
            self.path.write_text("hello", encoding="utf-8")
            self.assertEqual(read(self.path)["text"], "hello")
            denied = read(self.root / "state" / "denied")
            self.assertFalse(denied["ok"])
            self.assertEqual(denied["error"]["code"], "path_denied")

    def test_one_file_context_reads_in_place(self):
        self.path.write_text("context", encoding="utf-8")
        with patch("rdc.engine.ThreadPoolExecutor", side_effect=AssertionError("unexpected pool")):
            reply = self.engine.call("rdc_code_context",
                                     dict(path=str(self.root), file_paths=[self.path.name]))
        self.assertTrue(reply["ok"], reply)
        self.assertEqual(reply["reads"][0]["text"], "context")
