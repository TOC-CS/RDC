import random
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

from rdc.wave_peaks import peaks, portable, _native_or_portable


class PeakTests(unittest.TestCase):
    def test_missing_binary_timeout_or_wrong_length_uses_portable(self):
        expected = ([(-32768, -32768), (32767, 32767)], 'python')
        data = b'\x00\x80\xff\x7f'
        with patch.object(Path, 'is_file', return_value=False):
            self.assertEqual(_native_or_portable(data, 2), expected)
        with patch.object(Path, 'is_file', return_value=True):
            with patch('subprocess.run', side_effect=subprocess.TimeoutExpired('peaks', 4)):
                self.assertEqual(_native_or_portable(data, 2), expected)
            with patch('subprocess.run', return_value=subprocess.CompletedProcess([], 0, b'x')):
                self.assertEqual(_native_or_portable(data, 2), expected)

    def test_invalid_input(self):
        for data, width in [(b'',1),(b'x',1),(b'xx',0),(b'xx',1601),(bytes(4000002),8)]:
            with self.assertRaises(ValueError):
                peaks(data, width)

    def test_native_parity(self):
        binary = Path(sys.prefix)/'lib'/'rdc-native'/'v1'/'rdc-wave-peaks'
        if not binary.is_file():
            self.skipTest('optional Rust helper absent')
        rng = random.Random(392)
        for n, width in [(1,320),(3,1600),(1601,320),(479999,1280),(1920000,1600)]:
            data = rng.randbytes(2*n)
            self.assertEqual(_native_or_portable(data,width), (portable(data,width),'rust'))

    def test_short_audio_skips_process_startup(self):
        with patch.object(Path, 'is_file', return_value=True), patch('subprocess.run') as run:
            self.assertEqual(peaks(bytes(32000),320)[1],'python')
            self.assertEqual(run.call_count, 0)
