import contextlib
import hashlib
import json
import os
from pathlib import Path
import platform
import struct
import sys
import sysconfig
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock

import stage_offline_runtime as runtime


_SYSCTL_COMMAND = ['/usr/sbin/sysctl', '-n', 'sysctl.proc_translated']


class _Overlay:
    def __init__(self, base, **overrides):
        self._base = base
        self.__dict__.update(overrides)

    def __getattr__(self, name):
        return getattr(self._base, name)


class _Sysctl:
    def __init__(self, returncode=0, stdout=b'0\n', stderr=b''):
        self.result = SimpleNamespace(
            returncode=returncode,
            stdout=stdout,
            stderr=stderr,
        )
        self.calls = []

    def run(self, argv, **kwargs):
        self.calls.append((list(argv), kwargs))
        if list(argv) != _SYSCTL_COMMAND:
            raise AssertionError(
                'unexpected subprocess: {!r}'.format(argv)
            )
        expected = {
            'capture_output': True,
            'env': {'LC_ALL': 'C', 'LANG': 'C'},
            'check': False,
        }
        if kwargs != expected:
            raise AssertionError(
                'unexpected sysctl arguments: {!r}'.format(kwargs)
            )
        return self.result


@contextlib.contextmanager
def _host_environment(
    *,
    arch='arm64',
    mac_version='26.6.2',
    python=(3, 14, 7),
    implementation='cpython',
    pointer_size=8,
    gil_disabled=0,
    runtime_gil=True,
    universal2=False,
    sysctl=None,
):
    if sysctl is None:
        sysctl = _Sysctl()
    fake_sys = _Overlay(
        sys,
        platform='darwin',
        version_info=tuple(python),
        implementation=SimpleNamespace(name=implementation),
        _is_gil_enabled=mock.Mock(return_value=runtime_gil),
    )

    def get_config_var(name):
        if name == 'Py_GIL_DISABLED':
            return gil_disabled
        if universal2 and name == 'MULTIARCH':
            return 'universal2'
        return sysconfig.get_config_var(name)

    if universal2:
        platform_tag = 'macosx-11.0-universal2'
    else:
        platform_tag = 'macosx-26.0-{}'.format(arch)
    fake_sysconfig = _Overlay(
        sysconfig,
        get_config_var=get_config_var,
        get_platform=mock.Mock(return_value=platform_tag),
    )
    fake_platform = _Overlay(
        platform,
        system=lambda: 'Darwin',
        machine=lambda: arch,
        mac_ver=lambda: (mac_version, ('', '', ''), arch),
    )
    fake_struct = _Overlay(
        struct,
        calcsize=lambda fmt: (
            pointer_size if fmt == 'P' else struct.calcsize(fmt)
        ),
    )
    replacements = {
        'platform': fake_platform,
        'struct': fake_struct,
        'sys': fake_sys,
        'sysconfig': fake_sysconfig,
        'subprocess': SimpleNamespace(run=sysctl.run),
    }
    with contextlib.ExitStack() as stack:
        for name, replacement in replacements.items():
            stack.enter_context(
                mock.patch.object(runtime, name, replacement)
            )
        yield SimpleNamespace(sysctl=sysctl)


def _snapshot(root):
    entries = {}
    for path in sorted(root.rglob('*')):
        info = path.lstat()
        name = str(path.relative_to(root))
        if path.is_dir():
            entries[name] = ('dir', info.st_mode & 0o777)
        elif path.is_file():
            entries[name] = (
                'file',
                info.st_mode & 0o777,
                path.read_bytes(),
            )
        else:
            entries[name] = ('other', info.st_mode)
    return root.lstat().st_mode & 0o777, entries


def _prepare_fixture(tmp):
    fixture = Path(tmp).resolve() / 'rdc-runtime-fixture-hostabi'
    fixture.mkdir(mode=0o700)
    bundle = fixture / 'bundle'
    (bundle / 'files').mkdir(parents=True)
    fixture.chmod(0o700)

    payload = b'x'
    payload_hash = hashlib.sha256(payload).hexdigest()
    manifest = {
        'schema': 1,
        'scope': 'offline_runtime_development_candidate',
        'host': {
            'os': 'macos',
            'arch': 'arm64',
            'version': [26, 6, 2],
            'python': [3, 14, 7],
        },
        'files': [
            {
                'name': 'rdc.whl',
                'bytes': 1,
                'sha256': payload_hash,
            },
            {
                'name': 'core.lock',
                'bytes': 1,
                'sha256': payload_hash,
            },
        ],
        'releases': [
            {
                'id': 'baseline',
                'revision': 'a' * 40,
                'wheel': 'rdc.whl',
                'lock': 'core.lock',
                'files': ['rdc.whl', 'core.lock'],
            },
        ],
        'publisher_identity_verified': False,
        'production_release_qualified': False,
    }
    raw = json.dumps(
        manifest,
        sort_keys=True,
        separators=(',', ':'),
    ).encode('utf-8')
    (bundle / 'manifest.json').write_bytes(raw)
    for name in ('rdc.whl', 'core.lock'):
        (bundle / 'files' / name).write_bytes(payload)
    pin = hashlib.sha256(raw).hexdigest()
    return bundle, pin, fixture / 'baseline'


class MacOSActualHostTests(unittest.TestCase):
    def test_standard_native_cpython_variants_preserve_host(self):
        for arch in ('arm64', 'x86_64'):
            for gil_disabled in (None, 0):
                for universal2 in (False, True):
                    with self.subTest(
                        arch=arch,
                        gil_disabled=gil_disabled,
                        universal2=universal2,
                    ):
                        with _host_environment(
                            arch=arch,
                            gil_disabled=gil_disabled,
                            universal2=universal2,
                        ):
                            self.assertEqual(
                                runtime.actual_host(),
                                {
                                    'os': 'macos',
                                    'arch': arch,
                                    'version': [26, 6, 2],
                                    'python': [3, 14, 7],
                                },
                            )

    def test_free_threaded_build_rejected_for_either_runtime_gil_state(self):
        for runtime_gil in (True, False):
            with self.subTest(runtime_gil=runtime_gil):
                with _host_environment(
                    gil_disabled=1,
                    runtime_gil=runtime_gil,
                ):
                    with self.assertRaises(ValueError) as caught:
                        runtime.actual_host()
                self.assertIn('free-threaded', str(caught.exception))

    def test_runtime_gil_state_does_not_override_standard_build(self):
        with _host_environment(gil_disabled=0, runtime_gil=False):
            host = runtime.actual_host()
        self.assertEqual(
            host,
            {
                'os': 'macos',
                'arch': 'arm64',
                'version': [26, 6, 2],
                'python': [3, 14, 7],
            },
        )

    def test_non_cpython_is_rejected(self):
        with _host_environment(implementation='pypy'):
            with self.assertRaises(ValueError) as caught:
                runtime.actual_host()
        self.assertIn('CPython', str(caught.exception))

    def test_non_64_bit_interpreter_is_rejected(self):
        with _host_environment(pointer_size=4):
            with self.assertRaises(ValueError) as caught:
                runtime.actual_host()
        self.assertIn('64-bit', str(caught.exception))

    def test_translated_process_rejection_is_preserved(self):
        sysctl = _Sysctl(stdout=b'1\n')
        with _host_environment(sysctl=sysctl) as env:
            with self.assertRaises(ValueError) as caught:
                runtime.actual_host()
        self.assertEqual(
            str(caught.exception),
            'translated or unknown process',
        )
        self.assertEqual(len(env.sysctl.calls), 1)

    def test_old_intel_unknown_translation_sysctl_is_accepted(self):
        sysctl = _Sysctl(
            returncode=1,
            stdout=b'',
            stderr=b'sysctl: unknown oid sysctl.proc_translated\n',
        )
        with _host_environment(
            arch='x86_64',
            mac_version='15.5',
            sysctl=sysctl,
        ):
            host = runtime.actual_host()
        self.assertEqual(
            host,
            {
                'os': 'macos',
                'arch': 'x86_64',
                'version': [15, 5, 0],
                'python': [3, 14, 7],
            },
        )

    def test_linux_dispatch_is_unchanged(self):
        sentinel = object()
        with contextlib.ExitStack() as stack:
            stack.enter_context(
                mock.patch.object(
                    runtime,
                    'sys',
                    SimpleNamespace(platform='linux'),
                )
            )
            linux_host = stack.enter_context(
                mock.patch.object(
                    runtime,
                    'linux_actual_host',
                    return_value=sentinel,
                )
            )
            self.assertIs(runtime.actual_host(), sentinel)
        linux_host.assert_called_once_with()


class _ReachedCopy(Exception):
    pass


class StageInterpreterRejectionTests(unittest.TestCase):
    def test_fixture_reaches_copy_for_standard_native_host(self):
        with contextlib.ExitStack() as stack:
            tmp = stack.enter_context(tempfile.TemporaryDirectory())
            bundle, pin, destination = _prepare_fixture(tmp)
            stack.enter_context(_host_environment())
            copied = stack.enter_context(
                mock.patch.object(
                    runtime,
                    'copy_pinned',
                    side_effect=_ReachedCopy(),
                )
            )
            with self.assertRaises(_ReachedCopy):
                runtime.stage(bundle, pin, 'baseline', destination)
            copied.assert_called_once()

    def _assert_stage_rejected(self, reason, **host_options):
        with contextlib.ExitStack() as stack:
            tmp = stack.enter_context(tempfile.TemporaryDirectory())
            bundle, pin, destination = _prepare_fixture(tmp)
            stack.enter_context(_host_environment(**host_options))
            copied = stack.enter_context(
                mock.patch.object(
                    runtime,
                    'copy_pinned',
                    side_effect=AssertionError(
                        'copy_pinned reached for rejected interpreter'
                    ),
                )
            )
            parent = destination.parent
            before = _snapshot(parent)
            with self.assertRaises(ValueError) as caught:
                runtime.stage(bundle, pin, 'baseline', destination)
            self.assertIn(reason, str(caught.exception))
            self.assertFalse(os.path.lexists(destination))
            self.assertEqual(_snapshot(parent), before)
            copied.assert_not_called()

    def test_stage_rejects_free_threaded_with_runtime_gil_enabled(self):
        self._assert_stage_rejected(
            'free-threaded',
            gil_disabled=1,
            runtime_gil=True,
        )

    def test_stage_rejects_non_cpython(self):
        self._assert_stage_rejected(
            'CPython',
            implementation='pypy',
        )

    def test_stage_rejects_non_64_bit_interpreter(self):
        self._assert_stage_rejected(
            '64-bit',
            pointer_size=4,
        )


if __name__ == '__main__':
    unittest.main()
