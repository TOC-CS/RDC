"""Deployment-floor checks for the optional native macOS preview helper."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from rdc.desktop_preview import NativeDesktopBackend
from rdc.errors import RDCError
from rdc.desktop_preview_platform import native_preview_supported


class DesktopPreviewPlatformTests(unittest.TestCase):
    def test_unsupported_native_backend_refuses_before_compilation_or_state_write(self):
        cases=(('darwin','12.7.6','x86_64'),('darwin','13.6','arm64'),
               ('darwin','','arm64'),('darwin','unknown','x86_64'),
               ('linux','14.0','x86_64'))
        for system,version,arch in cases:
            with self.subTest(system=system,version=version,arch=arch), tempfile.TemporaryDirectory() as directory:
                state=Path(directory)/'state'
                with patch('sys.platform',system), patch('platform.mac_ver',return_value=(version,('','',''),arch)), patch('platform.machine',return_value=arch), patch('rdc.desktop_preview.subprocess.run',side_effect=AssertionError('Unsupported host must not compile')) as run:
                    with self.assertRaises(RDCError) as denied:
                        NativeDesktopBackend(state).prepare()
                    self.assertEqual(denied.exception.code,'platform_unavailable')
                    run.assert_not_called()
                    self.assertFalse(state.exists())

    def test_supported_floor_and_architectures_are_explicit(self):
        cases=(('darwin','14.0','arm64',True),
               ('darwin','14.0.1','x86_64',True),
               ('darwin','26.6.2','arm64',True),
               ('darwin','13.9.9','arm64',False),
               ('darwin','14.0','unknown',False),
               ('darwin','14.beta','arm64',False),
               ('darwin','','x86_64',False),
               ('linux','26.0','arm64',False))
        for system,version,arch,expected in cases:
            with self.subTest(system=system,version=version,arch=arch):
                with patch('sys.platform',system), patch('platform.mac_ver',return_value=(version,('','',''),arch)), patch('platform.machine',return_value=arch):
                    self.assertEqual(native_preview_supported(),expected)
