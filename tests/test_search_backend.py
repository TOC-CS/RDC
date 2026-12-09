import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from rdc.files import Files


class SearchBackendTests(unittest.TestCase):
    def test_real_search_delegates_only_eligible_bytes_and_preserves_truncation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "a").write_bytes(b"ignored\x00bytes")
            (root / "b").write_bytes("needle\r\nany\u2028needle".encode())
            (root / "z").symlink_to(root / "b")
            state = root / "private"
            state.mkdir()
            (state / "x").write_text("needle")
            files = Files(SimpleNamespace(roots=[root], state_dir=state,
                                         access_mode="workspace", max_read_bytes=512))
            from rdc.search_backend import matching_lines
            with patch("rdc.files.matching_lines", wraps=matching_lines) as scan:
                result = files.search(str(root), "needle", limit=1)
            scan.assert_called_once_with((root / "b").read_bytes(), "needle", 2)
            self.assertTrue(result["truncated"])
            self.assertEqual(result["matches"], [{"file_path": str(root / "b"), "line": 1, "text": "needle"}])
            self.assertEqual(result["files_skipped"], 1)

    def test_unicode_boundaries_preview_limits_and_invalid_inputs(self):
        from rdc.search_backend import matching_lines

        text = "head\r\n" + "魚" * 2100 + "\u0085needle\u2028needle"
        data = text.encode()
        self.assertEqual(list(matching_lines(data, "魚", 1)), [(2, "魚" * 2000)])
        self.assertEqual(list(matching_lines(data, "needle", 2)), [(3, "needle"), (4, "needle")])
        self.assertEqual(list(matching_lines(data, "\udcff", 3)), [])
        self.assertEqual(list(matching_lines(data, "e\u2028n", 3)), [])
        with self.assertRaises(UnicodeDecodeError):
            list(matching_lines(b"needle\n\xff", "needle", 1))
