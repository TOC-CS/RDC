"""Portable and synthetic contracts; these are not native Windows execution."""
import hashlib
import io
import json
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch
import zipfile
import windows_offline_qa as qa


def sha(data):
    return hashlib.sha256(data).hexdigest()


def archive(entries):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, 'w') as z:
        for name, data in entries:
            z.writestr(name, data)
    return stream.getvalue()


def wheel(name, version, filename):
    return archive([(filename + '.dist-info/METADATA',
                    f'Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n\n'.encode())])


class WindowsQATests(unittest.TestCase):
    def setUp(self):
        self.wheels = {'rdc_agent_workspace-0.1.0a8-py3-none-any.whl':
                       wheel('rdc-agent-workspace', '0.1.0a8', 'rdc_agent_workspace-0.1.0a8'),
                       'pip-26.2.2-py3-none-any.whl': wheel('pip', '26.2.2', 'pip-26.2.2')}
        self.lock = ('rdc-agent-workspace[v2]==0.1.0a8 --hash=sha256:' + sha(next(iter(self.wheels.values()))) + '\n'
                     + 'pip==26.2.2 --hash=sha256:' + sha(self.wheels['pip-26.2.2-py3-none-any.whl']) + '\n').encode()
        self.locked = {'rdc-agent-workspace': {'version': '0.1.0a8', 'sha256': sha(next(iter(self.wheels.values())))},
                       'pip': {'version': '26.2.2', 'sha256': sha(self.wheels['pip-26.2.2-py3-none-any.whl'])}}

    def test_reject_windows_aliases_and_unsafe_member_names(self):
        self.assertEqual(qa.safe_member('payload/files/example.whl'), ('payload','files','example.whl'))
        for name in ('../x','a/../x','a//x','/absolute','C:/x','a\\x','a:stream','a/CON.txt', 'a/NUL', 'a/LPT1.exe','a/COM9','a/x.','a/x ','a/./x','a/CONIN$','a/x\x00y','a/é','a/x?'):
            with self.subTest(name=name), self.assertRaises(ValueError): qa.safe_member(name)

    def test_archive_rejects_casefold_aliases_prefix_conflicts_and_oversize(self):
        for entries in [[('A/x',b'a'),('a/X',b'b')], [('a',b'a'),('a/x',b'b')], [('a/x',b'a'),('A/y',b'b')], [('a/../x',b'a')]]:
            with self.subTest(entries=entries), self.assertRaises(ValueError): qa.zip_inventory(archive(entries))
        with self.assertRaises(ValueError): qa.zip_inventory(archive([('a',b'x'*32)]),max_total=16)
        with self.assertRaises(ValueError): qa.zip_inventory(archive([('a',b'x'),('b',b'x')]),max_entries=1)

    def test_archive_rejects_link_and_directory_entries(self):
        link=zipfile.ZipInfo('link');link.create_system=3;link.external_attr=(stat.S_IFLNK|0o777)<<16
        with self.assertRaises(ValueError): qa.zip_inventory(archive([(link,b'target')]))
        with self.assertRaises(ValueError): qa.zip_inventory(archive([('dir/',b'')]))
        self.assertEqual(qa.zip_inventory(archive([('a/b',b'one'),('a/c',b'two')])),{'a/b':b'one','a/c':b'two'})

    def test_strict_json_refuses_duplicate_or_nonfinite_values(self):
        for value in (b'{"a":1,"a":2}', b'{"a":NaN}',b'{"a":Infinity}', b'[]'):
            with self.subTest(value=value),self.assertRaises(ValueError): qa.strict_json(value)
        self.assertEqual(qa.strict_json(b'{"schema":1}'),{'schema':1})

    def test_exact_lock_binds_wheels_and_core_v2(self):
        self.assertEqual(qa.parse_lock(self.lock,self.wheels),self.locked)
        for value in (self.lock.replace(b'[v2]',b''), self.lock+b'\n',self.lock.replace(b'pip==',b'pip @ https://invalid/'), self.lock.replace(b'26.2.2',b'26.2.1'),self.lock+self.lock):
            with self.subTest(value=value),self.assertRaises(ValueError): qa.parse_lock(value,self.wheels)
        with self.assertRaises(ValueError): qa.parse_lock(self.lock,{**self.wheels,'extra.whl':b'wrong'})
        altered=dict(self.wheels);altered[next(iter(altered))]=b'bad'
        with self.assertRaises(ValueError): qa.parse_lock(self.lock,altered)

    def report(self):
        return {'version':'1','pip_version':'26.2.2','environment':{'implementation_name':'cpython','python_full_version':'3.14.10','python_version':'3.14','platform_machine':'AMD64','platform_system':'Windows','sys_platform':'win32','os_name':'nt'},'install':[{'metadata':{'name':k,'version':v['version']},'download_info':{'url':'file:///C:/local/'+k+'.whl','archive_info':{'hashes':{'sha256':v['sha256']}}}} for k,v in self.locked.items()]}

    def test_resolution_must_match_exact_hashes_versions_and_native_markers(self):
        qa.check_resolution(self.report(),self.locked)
        mutations=[lambda d:d['install'].pop(),lambda d:d['install'].append(d['install'][0]),lambda d:d['install'][0]['metadata'].update(version='0'),lambda d:d['install'][0]['download_info']['archive_info']['hashes'].update(sha256='0'*64),lambda d:d['environment'].update(platform_machine='ARM64'),lambda d:d['environment'].update(sys_platform='linux'),lambda d:d['install'][0]['download_info'].update(url='https://invalid.example/x.whl')]
        for change in mutations:
            d=self.report();change(d)
            with self.assertRaises(ValueError): qa.check_resolution(d,self.locked)

    def test_runtime_tree_requires_exact_regular_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp);(root/'python.exe').write_bytes(b'expected');(root/'Lib').mkdir();(root/'Lib'/'x.py').write_bytes(b'x')
            expected={'python.exe':b'expected','Lib/x.py':b'x'}
            qa.verify_runtime_tree(root,expected)
            (root/'extra').write_text('extra')
            with self.assertRaises(ValueError): qa.verify_runtime_tree(root,expected)
            (root/'extra').unlink();(root/'python.exe').write_bytes(b'wrong')
            with self.assertRaises(ValueError): qa.verify_runtime_tree(root,expected)
            (root/'python.exe').unlink();(root/'python.exe').symlink_to(root/'Lib'/'x.py')
            with self.assertRaises(ValueError): qa.verify_runtime_tree(root,expected)

    def test_stage_plan_is_offline_bounded_and_uses_private_interpreter(self):
        from pathlib import PureWindowsPath as W
        python=W('C:/QA/runtime/python.exe');root=W('C:/QA/rdc-runtime-fixture-example/baseline');lock=root/'verified-files'/'windows-x64-core-v2.lock'
        plan=qa.stage_commands(python,root,lock)
        self.assertEqual([name for name,_ in plan],['venv','pip-version','resolve','install','pip-check','imports'])
        cmds=dict(plan);self.assertEqual(cmds['venv'][0],str(python))
        self.assertIn(str(root/'venv'),cmds['venv'])
        for key in ('resolve','install'):
            command=cmds[key];self.assertEqual(command[0],str(root/'venv'/'Scripts'/'python.exe'))
            for arg in ('-I','--isolated','--no-index','--only-binary=:all:','--require-hashes','--no-cache-dir','--find-links',str(lock.parent),str(lock)): self.assertIn(arg,command)
        self.assertIn('--dry-run',cmds['resolve']);self.assertIn('--ignore-installed',cmds['resolve']);self.assertIn('--report',cmds['resolve']);self.assertNotIn('--dry-run',cmds['install'])

    def test_nonwindows_stage_refuses_before_any_filesystem_access(self):
        with patch.object(qa.sys if hasattr(qa,'sys') else __import__('sys'),'platform','darwin'):
            with self.assertRaises(ValueError):qa.native_stage(Path('missing'),Path('missing'),Path('missing'),acknowledged=True)


    def test_pinned_probe_loads_without_script_directory_import(self):
        raw = Path(__file__).with_name('windows_host_probe.py').read_bytes()
        probe = qa.load_pinned_probe(raw)
        self.assertTrue(callable(probe.observe_windows))
        self.assertTrue(callable(probe.normalize))
        with self.assertRaises(ValueError): qa.load_pinned_probe(raw + b'\n')
        import subprocess, sys
        code = ('import runpy,sys,pathlib; m=runpy.run_path(sys.argv[1]); '
                'p=m["load_pinned_probe"](pathlib.Path(sys.argv[2]).read_bytes()); '
                'assert callable(p.observe_windows); print("pinned-probe-ok")')
        result = subprocess.run([sys.executable,'-I','-B','-c',code,
            str(Path(qa.__file__).resolve()),str(Path(__file__).with_name('windows_host_probe.py').resolve())],capture_output=True)
        self.assertEqual(result.returncode,0,result.stderr)
        self.assertEqual(result.stdout.strip(),b'pinned-probe-ok')

    def test_direct_reference_dependencies_are_not_admitted(self):
        filename='rdc_agent_workspace-0.1.0a8-py3-none-any.whl'
        data=archive([('rdc_agent_workspace-0.1.0a8.dist-info/METADATA',
            b'Metadata-Version: 2.1\nName: rdc-agent-workspace\nVersion: 0.1.0a8\nRequires-Dist: example @ https://invalid.example/x.whl\n\n')])
        changed=dict(self.wheels);changed[filename]=data
        lock=self.lock.replace(sha(self.wheels[filename]).encode(),sha(data).encode())
        with self.assertRaises(ValueError):qa.parse_lock(lock,changed)

    def test_native_stage_requires_explicit_review_acknowledgment(self):
        with patch.object(qa.sys,'platform','win32'), patch.object(qa,'non_elevated_windows') as guard:
            with self.assertRaises(ValueError):qa.native_stage(Path('missing'),Path('missing'),Path('missing'),acknowledged=False)
            guard.assert_not_called()

    def test_runtime_and_fixture_roots_cannot_overlap(self):
        from pathlib import PureWindowsPath as W
        for runtime,fixture in [(W('C:/QA/runtime'),W('C:/QA/runtime')),(W('C:/QA/runtime'),W('C:/QA/runtime/fixture')),(W('C:/QA/fixture/runtime'),W('C:/QA/fixture'))]:
            with self.subTest(runtime=runtime,fixture=fixture),self.assertRaises(ValueError):qa.distinct_roots(runtime,fixture)
        qa.distinct_roots(W('C:/QA/runtime'),W('C:/QA/fixture'))
