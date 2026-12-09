"""Packaged native helper discovery keeps checkout precedence and opt-in."""
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, mock
import os

from rdc import native_terminal as native


class PackagedDiscoveryTests(TestCase):
    def setUp(self):
        temp=TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root=Path(temp.name).resolve()
        self.checkout=self.root.joinpath(*native._HELPER_PARTS)
        self.packaged=self.root/"rdc"/"native"/"rdc-terminal-bridge"
        self.packaged.parent.mkdir(parents=True)
        self.packaged.write_bytes(b"native fixture")
        self.packaged.chmod(0o700)
        for patch in (
            mock.patch.object(native,"package_root",return_value=self.root),
            mock.patch.object(native.sys,"platform","darwin"),
            mock.patch.dict(os.environ,{native.ENV_NAME:"1"}),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def make_checkout(self):
        self.checkout.parent.mkdir(parents=True,exist_ok=True)
        self.checkout.write_bytes(b"checkout fixture")
        self.checkout.chmod(0o700)

    def test_safe_packaged_helper_when_checkout_missing(self):
        self.assertEqual(native.validated_helper(),self.packaged)

    def test_checkout_precedence(self):
        self.make_checkout()
        self.assertEqual(native.validated_helper(),self.checkout)

    def test_unsafe_checkout_never_selects_package(self):
        self.make_checkout()
        self.checkout.chmod(0o777)
        self.assertIsNone(native.validated_helper())

    def test_checkout_dangling_symlink_never_selects_package(self):
        self.checkout.parent.mkdir(parents=True)
        self.checkout.symlink_to(self.root/"absent")
        self.assertIsNone(native.validated_helper())

    def test_checkout_symlink_never_selects_package(self):
        self.checkout.parent.mkdir(parents=True)
        self.checkout.symlink_to(self.packaged)
        self.assertIsNone(native.validated_helper())

    def test_nonregular_checkout_never_selects_package(self):
        self.checkout.mkdir(parents=True)
        self.assertIsNone(native.validated_helper())

    def test_unsafe_packaged_mode_rejected(self):
        self.packaged.chmod(0o777)
        self.assertIsNone(native.validated_helper())
        self.packaged.chmod(0o600)
        self.assertIsNone(native.validated_helper())

    def test_unsafe_packaged_directory_rejected(self):
        self.packaged.parent.chmod(0o777)
        self.assertIsNone(native.validated_helper())

    def test_packaged_symlink_rejected(self):
        other=self.root/"other"
        other.write_bytes(b"other")
        other.chmod(0o700)
        self.packaged.unlink()
        self.packaged.symlink_to(other)
        self.assertIsNone(native.validated_helper())

    def test_missing_both_rejected(self):
        self.packaged.unlink()
        self.assertIsNone(native.validated_helper())

    def test_opt_in_still_required(self):
        with mock.patch.dict(os.environ,{native.ENV_NAME:"0"}):
            self.assertIsNone(native.validated_helper())
        with mock.patch.object(native.sys,"platform","linux"):
            self.assertIsNone(native.validated_helper())
