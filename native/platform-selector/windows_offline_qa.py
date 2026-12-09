"""Pinned Windows x64 offline development QA, not a production installer.

Portable review never executes or extracts package code. Native staging requires
an independently reviewed, already-extracted official interpreter, an authorized
non-elevated Windows session, and a pre-created private local QA directory.
Publisher trust and ACL review remain external, explicit prerequisites. The
static owner-controlled fixture is not an adversarial filesystem sandbox.
"""
import argparse
from email.parser import BytesParser
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import zipfile

ARCHIVE_SHA = '5478f9372e6e93a579a31c20274dbb82f0ed6295cf9b0504f88dd075159a8890'
MANIFEST_SHA = '2e8e8a451331f061cd6c072147509a9dde62bcca2f1bf6aa3f56a14d267e9dc8'
RUNTIME_SHA = 'cc28026a650970cc1570bb127312f1f9634eb67abfe157ae6ca1acbbc627d091'
PROBE_SHA = '437e72359169180b518a75774778880f84a2eab379381d9ff8dfb092f89ea03f'
RUNTIME_NAME = 'runtime/python-3.14.10-amd64.zip'
LOCK_NAME = 'payload/files/windows-x64-core-v2.lock'
MAX_ARCHIVE = 64 * 1024 * 1024
MAX_TOTAL = 160 * 1024 * 1024
LOCK_LINE = re.compile(r'([a-z0-9][a-z0-9-]*)(\[v2\])?==([0-9A-Za-z.+!_-]+) --hash=sha256:([0-9a-f]{64})')
RESERVED = {'CON','PRN','AUX','NUL','CONIN$','CONOUT$'} | {f'{p}{i}' for p in ('COM','LPT') for i in range(1,10)}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def safe_member(name):
    require(type(name) is str and 0 < len(name) <= 512 and name.isascii(), 'invalid archive name')
    parts = tuple(name.split('/'))
    for part in parts:
        require(0 < len(part) <= 255 and part not in ('.','..') and not part.endswith(('.', ' ')), 'invalid archive component')
        require(not any(ord(c) < 32 or ord(c) == 127 or c in '<>:"\\|?*' for c in part), 'unsafe archive component')
        require(part.split('.',1)[0].upper() not in RESERVED, 'reserved Windows name')
    return parts


def zip_inventory(archive, *, max_entries=3000, max_total=MAX_TOTAL):
    require(type(archive) is bytes and 0 < len(archive) <= MAX_ARCHIVE, 'archive size')
    try:
        with zipfile.ZipFile(io.BytesIO(archive)) as z:
            rows = z.infolist()
            require(0 < len(rows) <= max_entries and sum(x.file_size for x in rows) <= max_total, 'archive bounds')
            names, directories, files = {}, set(), set()
            for row in rows:
                parts = safe_member(row.orig_filename)
                mode = stat.S_IFMT(row.external_attr >> 16)
                require(not row.is_dir() and not row.flag_bits & 1 and mode in (0, stat.S_IFREG) and not row.external_attr & 0x10, 'nonregular archive member')
                for i in range(1, len(parts)+1):
                    original = '/'.join(parts[:i]); folded = original.casefold()
                    require(names.setdefault(folded, original) == original, 'case-insensitive archive alias')
                    if i < len(parts):
                        require(folded not in files, 'file/directory collision')
                        directories.add(folded)
                    else:
                        require(folded not in files and folded not in directories, 'duplicate or conflicting member')
                        files.add(folded)
            return {row.filename: z.read(row) for row in rows}
    except (zipfile.BadZipFile, RuntimeError, NotImplementedError, OSError) as exc:
        raise ValueError('invalid ZIP payload') from exc


def strict_json(raw):
    require(type(raw) is bytes and len(raw) <= 2*1024*1024, 'invalid JSON input')
    def pairs(items):
        out = {}
        for key,value in items:
            require(key not in out, 'duplicate JSON member')
            out[key] = value
        return out
    def reject_constant(_):
        raise ValueError('nonfinite JSON value')
    try:
        result = json.loads(raw.decode('utf-8'), object_pairs_hook=pairs, parse_constant=reject_constant)
    except (UnicodeError, RecursionError) as exc:
        raise ValueError('invalid JSON') from exc
    require(type(result) is dict, 'expected JSON object')
    return result


def canonical(name):
    require(type(name) is str and re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*', name) is not None, 'invalid package name')
    return re.sub(r'[-_.]+','-',name).lower()


def parse_lock(raw, wheels):
    require(type(raw) is bytes and len(raw) <= 65536 and 0 < len(wheels) <= 128, 'lock bounds')
    try:
        lines = raw.decode('ascii').splitlines()
    except UnicodeError as exc:
        raise ValueError('non-ASCII lock') from exc
    by_hash = {}
    for filename,data in wheels.items():
        require(len(safe_member(filename)) == 1 and filename.endswith('.whl'), 'invalid wheel name')
        h = sha(data)
        require(h not in by_hash, 'ambiguous wheel digest')
        by_hash[h] = data
    locked = {}
    used = set()
    for line in lines:
        m = LOCK_LINE.fullmatch(line)
        require(m is not None, 'unsupported lock syntax')
        name,extra,version,h = m.groups()
        require(name not in locked and h in by_hash and h not in used, 'lock inventory mismatch')
        require(bool(extra) == (name == 'rdc-agent-workspace'), 'unexpected feature scope')
        try:
            with zipfile.ZipFile(io.BytesIO(by_hash[h])) as wheel:
                metadata = [row for row in wheel.infolist() if row.filename.endswith('.dist-info/METADATA')]
                require(len(metadata)==1 and metadata[0].file_size <= 524288, 'invalid wheel metadata')
                record = BytesParser().parsebytes(wheel.read(metadata[0]))
        except (zipfile.BadZipFile, RuntimeError, OSError) as exc:
            raise ValueError('invalid wheel') from exc
        names = record.get_all('Name') or []; versions = record.get_all('Version') or []
        require(all('@' not in value and '://' not in value for value in (record.get_all('Requires-Dist') or [])), 'direct-reference dependency is not offline-qualified')
        require(len(names)==len(versions)==1 and canonical(names[0])==name and versions[0]==version, 'wheel identity mismatch')
        locked[name] = {'version':version,'sha256':h}; used.add(h)
    require(used==set(by_hash) and locked.get('rdc-agent-workspace',{}).get('version')=='0.1.0a8' and locked.get('pip',{}).get('version')=='26.2.2','incomplete exact lock')
    return locked


def check_resolution(report, locked, *, python_version='3.14.10'):
    require(type(report) is dict and report.get('version')=='1' and report.get('pip_version')=='26.2.2', 'wrong resolver report')
    env = report.get('environment')
    require(type(env) is dict and all(env.get(k)==v for k,v in {'implementation_name':'cpython','python_full_version':python_version,'python_version':'3.14','platform_system':'Windows','sys_platform':'win32','os_name':'nt'}.items()) and isinstance(env.get('platform_machine'),str) and env['platform_machine'].lower()=='amd64', 'native marker mismatch')
    rows = report.get('install'); require(type(rows) is list and len(rows)==len(locked), 'resolution count mismatch')
    resolved = {}
    for row in rows:
        try:
            name=canonical(row['metadata']['name']); version=row['metadata']['version']; info=row['download_info']; h=info['archive_info']['hashes']['sha256']; url=info['url']
        except (KeyError,TypeError) as exc:
            raise ValueError('malformed resolution row') from exc
        require(name not in resolved and type(version) is str and type(h) is str and type(url) is str and url.startswith('file:///') and not row.get('is_yanked',False), 'invalid local resolution')
        resolved[name]={'version':version,'sha256':h}
    require(resolved==locked,'resolved lock mismatch')


def regular(info):
    return stat.S_ISREG(info.st_mode) and not getattr(info,'st_file_attributes',0) & 0x400


def ordinary_directory(info):
    return stat.S_ISDIR(info.st_mode) and not getattr(info,'st_file_attributes',0) & 0x400


def read_regular(path, limit):
    before=path.lstat();require(regular(before) and before.st_size<=limit,'invalid regular input')
    with path.open('rb') as f:
        opened=os.fstat(f.fileno());require(regular(opened) and os.path.samestat(before,opened),'input replaced')
        data=f.read(limit+1); after=os.fstat(f.fileno())
    require(len(data)==before.st_size and len(data)<=limit and (before.st_size,before.st_mtime_ns)==(after.st_size,after.st_mtime_ns) and os.path.samestat(before,path.lstat()),'input changed')
    return data


def verify_runtime_tree(root, expected):
    require(ordinary_directory(root.lstat()), 'invalid runtime root')
    stack=[root]; seen=set(); seen_dirs=set()
    required_dirs={'/'.join(safe_member(n)[:i]) for n in expected for i in range(1,len(safe_member(n)))}
    while stack:
        parent=stack.pop()
        for path in parent.iterdir():
            relative=path.relative_to(root).as_posix();safe_member(relative);info=path.lstat()
            if ordinary_directory(info):
                require(relative in required_dirs and relative not in seen_dirs,'unexpected runtime directory');seen_dirs.add(relative);stack.append(path)
            else:
                require(regular(info) and relative in expected and relative not in seen and read_regular(path,len(expected[relative]))==expected[relative], 'runtime file mismatch')
                seen.add(relative)
    require(seen==set(expected) and seen_dirs==required_dirs,'incomplete runtime tree')


def review_payload(path):
    raw=read_regular(path,MAX_ARCHIVE);require(sha(raw)==ARCHIVE_SHA,'outer archive pin mismatch')
    entries=zip_inventory(raw,max_entries=42,max_total=64*1024*1024)
    require(len(entries)==42 and sha(entries.get('manifest.json',b''))==MANIFEST_SHA,'manifest pin mismatch')
    manifest=strict_json(entries['manifest.json'])
    require(manifest.get('scope')=='windows_x64_full_runtime_offline_qualification_payload' and manifest.get('schema')==1 and manifest.get('python_version')=='3.14.10' and manifest.get('bootstrap_pip')=='26.2.2' and manifest.get('feature_scope')=='core+v2' and manifest.get('runtime_wheel_count')==31 and manifest.get('exact_observed_windows_host') is None,'manifest contract mismatch')
    require(all(manifest.get(k) is False for k in ('install_authorized','native_execution_verified','production_release_qualified','publisher_signature_verified')),'unexpected authority')
    members=manifest.get('members');require(type(members) is dict and len(members)==41 and set(entries)==set(members)|{'manifest.json'},'outer member inventory')
    for name,record in members.items():
        data=entries[name];require(type(record) is dict and set(record)=={'bytes','sha256'} and len(data)==record['bytes'] and sha(data)==record['sha256'],'member pin mismatch')
    require(sha(entries[RUNTIME_NAME])==RUNTIME_SHA==manifest.get('official_python_runtime_sha256'),'runtime pin mismatch')
    runtime=zip_inventory(entries[RUNTIME_NAME]);require(len(runtime)==2208 and {'python.exe','python314.dll','LICENSE.txt','Lib/ensurepip/_bundled/pip-26.2.2-py3-none-any.whl'}<=set(runtime),'runtime inventory mismatch')
    wheels={n.removeprefix('payload/files/'):data for n,data in entries.items() if n.startswith('payload/files/') and n.endswith('.whl')}
    locked=parse_lock(entries[LOCK_NAME],wheels)
    require(len(locked)==32 and sha(runtime['Lib/ensurepip/_bundled/pip-26.2.2-py3-none-any.whl'])==locked['pip']['sha256'],'bootstrap identity mismatch')
    require(sha(entries['payload/windows_host_probe.py'])==PROBE_SHA,'host probe pin mismatch')
    return entries,runtime,locked


def stage_commands(python, root, lock):
    venv=root/'venv'; py=str(venv/'Scripts'/'python.exe');base=[py,'-I','-B','-m','pip','--isolated','--disable-pip-version-check']; install=[*base,'install','--no-index','--only-binary=:all:','--require-hashes','--no-cache-dir','--find-links',str(lock.parent),'-r',str(lock)]
    imports='import json,sys,sysconfig,site,importlib.metadata as m; import win32api,win32security,win32process,cffi,cryptography,pydantic_core,rpds,websockets.asyncio.server,rdc.gateway_standalone,rdc.relay_v2; assert sys.prefix!=sys.base_prefix and not site.ENABLE_USER_SITE; print(json.dumps({"site":sysconfig.get_paths()["purelib"],"prefix":sys.prefix,"versions":{d.metadata["Name"]:d.version for d in m.distributions()}}))'
    return [('venv',[str(python),'-I','-B','-m','venv',str(venv)]),('pip-version',[py,'-I','-B','-c','from importlib.metadata import version; print(version("pip"))']),('resolve',[*install,'--dry-run','--ignore-installed','--report',str(root/'resolution.json')]),('install',install),('pip-check',[*base,'check']),('imports',[py,'-I','-B','-c',imports])]


def load_pinned_probe(raw):
    """Reuse the exact reviewed probe under isolated Python, without sys.path changes."""
    import types
    require(type(raw) is bytes and sha(raw)==PROBE_SHA,'host probe pin mismatch')
    probe=types.ModuleType('rdc_verified_windows_host_probe')
    exec(compile(raw,'<pinned-windows-host-probe>','exec'),probe.__dict__)
    return probe


def distinct_roots(runtime, fixture):
    require(not runtime.is_relative_to(fixture) and not fixture.is_relative_to(runtime),'runtime and QA roots overlap')


def windows_local_directory(path):
    import ctypes
    require(path.is_absolute() and re.fullmatch(r'[A-Za-z]:\\',path.anchor) is not None and '..' not in path.parts,'local absolute path required')
    kernel=ctypes.WinDLL('kernel32.dll',use_last_error=True,winmode=0x800)
    drive=kernel.GetDriveTypeW;drive.argtypes=[ctypes.c_wchar_p];drive.restype=ctypes.c_uint32
    require(drive(path.anchor)==3,'fixed local drive required')
    for part in (path,*path.parents):
        require(ordinary_directory(part.lstat()),'nonlocal or reparse directory')
    resolved=path.resolve(strict=True)
    require(re.fullmatch(r'[A-Za-z]:\\',resolved.anchor) is not None and drive(resolved.anchor)==3,'resolved drive is not fixed local')
    return resolved


def non_elevated_windows():
    import ctypes
    from ctypes import wintypes
    kernel=ctypes.WinDLL('kernel32.dll',use_last_error=True,winmode=0x800)
    advapi=ctypes.WinDLL('advapi32.dll',use_last_error=True,winmode=0x800)
    shell=ctypes.WinDLL('shell32.dll',use_last_error=True,winmode=0x800)
    kernel.GetCurrentProcess.argtypes=[];kernel.GetCurrentProcess.restype=wintypes.HANDLE
    kernel.CloseHandle.argtypes=[wintypes.HANDLE];kernel.CloseHandle.restype=wintypes.BOOL
    advapi.OpenProcessToken.argtypes=[wintypes.HANDLE,wintypes.DWORD,ctypes.POINTER(wintypes.HANDLE)];advapi.OpenProcessToken.restype=wintypes.BOOL
    advapi.GetTokenInformation.argtypes=[wintypes.HANDLE,ctypes.c_int,ctypes.c_void_p,wintypes.DWORD,ctypes.POINTER(wintypes.DWORD)];advapi.GetTokenInformation.restype=wintypes.BOOL
    shell.IsUserAnAdmin.argtypes=[];shell.IsUserAnAdmin.restype=wintypes.BOOL
    token=wintypes.HANDLE();require(bool(advapi.OpenProcessToken(kernel.GetCurrentProcess(),8,ctypes.byref(token))),'token observation failed')
    try:
        elevated=wintypes.DWORD();returned=wintypes.DWORD()
        require(bool(advapi.GetTokenInformation(token,20,ctypes.byref(elevated),ctypes.sizeof(elevated),ctypes.byref(returned))) and returned.value==ctypes.sizeof(elevated) and elevated.value==0 and not shell.IsUserAnAdmin(),'non-elevated user required')
    finally:
        kernel.CloseHandle(token)


def native_stage(archive,runtime_root,fixture_root,*,acknowledged=False):
    require(sys.platform=='win32' and acknowledged is True,'native Windows and external publisher/ACL review required')
    # The acknowledgment is a prerequisite, not evidence of authenticity.
    non_elevated_windows()
    windows_local_directory(archive.parent);runtime_root=windows_local_directory(runtime_root);fixture_root=windows_local_directory(fixture_root)
    distinct_roots(runtime_root,fixture_root)
    require(re.fullmatch(r'rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}',fixture_root.name) is not None,'dedicated private fixture required')
    require(sys.implementation.name=='cpython' and tuple(sys.version_info[:3])==(3,14,10) and sys.flags.isolated and sys.dont_write_bytecode,'run the reviewed interpreter with -I -B')
    require(Path(sys.executable).resolve()==(runtime_root/'python.exe').resolve() and sys.prefix==sys.base_prefix,'wrong interpreter')
    entries,runtime,locked=review_payload(archive);verify_runtime_tree(runtime_root,runtime)
    observation=load_pinned_probe(entries['payload/windows_host_probe.py']).observe_windows(fixture_root)
    host=observation['host'];require(host['arch']=='x86_64' and host['bits']==64 and observation['python']==[3,14,10] and host['version'][0]>=10 and host['ram_mib']>=2048 and host['disk_mib']>=4096,'unsupported QA host or resources')
    systemroot=windows_local_directory(Path(os.environ['SystemRoot']));windows_local_directory(systemroot/'System32')
    destination=fixture_root/'baseline';require(not os.path.lexists(destination),'new release directory required')
    # Only the verified wheel/lock bytes enter the new fixture. No runtime ZIP extraction or execution is automatic.
    destination.mkdir();files=destination/'verified-files';files.mkdir();logs=destination/'logs';logs.mkdir();temp=destination/'temp';temp.mkdir();home=destination/'home';home.mkdir()
    for name,data in entries.items():
        if name.startswith('payload/files/'):
            target=files/name.removeprefix('payload/files/')
            with target.open('xb') as f:f.write(data)
            require(read_regular(target,len(data))==data,'staged bytes mismatch')
    env={'SystemRoot':str(systemroot),'WINDIR':str(systemroot),'PATH':str(systemroot/'System32'),'HOME':str(home),'USERPROFILE':str(home),'APPDATA':str(home),'LOCALAPPDATA':str(home),'TEMP':str(temp),'TMP':str(temp),'PIP_CONFIG_FILE':os.devnull,'PIP_NO_INDEX':'1','PIP_DISABLE_PIP_VERSION_CHECK':'1','PYTHONNOUSERSITE':'1','PYTHONDONTWRITEBYTECODE':'1'}
    for label,argv in stage_commands(runtime_root/'python.exe',destination,files/'windows-x64-core-v2.lock'):
        result=subprocess.run(argv,cwd=destination,env=env,capture_output=True,check=False,timeout=180)
        with (logs/(label+'.log')).open('xb') as f:f.write(result.stdout+result.stderr)
        require(result.returncode==0,'QA subprocess failed: '+label)
        if label=='venv':
            windows_local_directory(destination/'venv');windows_local_directory(destination/'venv'/'Scripts');require('include-system-site-packages = false' in (destination/'venv'/'pyvenv.cfg').read_text().lower(),'venv not isolated')
        if label=='pip-version':require(result.stdout.strip()==b'26.2.2','wrong bundled pip')
        if label=='resolve':check_resolution(strict_json(read_regular(destination/'resolution.json',2*1024*1024)),locked)
        if label=='imports':
            observed=strict_json(result.stdout);versions=observed['versions'];actual={canonical(n):v for n,v in versions.items()};require(len(actual)==len(versions) and actual=={n:r['version'] for n,r in locked.items()},'installed inventory mismatch');require(Path(observed['prefix']).resolve()==(destination/'venv').resolve() and Path(observed['site']).resolve().is_relative_to((destination/'venv').resolve()),'runtime path mismatch')
    return {'scope':'native_windows_offline_development_stage','host':observation,'archive_sha256':ARCHIVE_SHA,'manifest_sha256':MANIFEST_SHA,'locked_distributions':len(locked),'offline_resolution_verified':True,'native_imports_verified':True,'publisher_signature_verified':False,'acl_verified':False,'production_release_qualified':False,'install_authorized':False,'service_activated':False,'durable_stage_receipt_qualified':False,'fresh_stdio_mcp_qualification':False}


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--archive',type=Path,required=True);p.add_argument('--stage',action='store_true');p.add_argument('--runtime-root',type=Path);p.add_argument('--fixture-root',type=Path);p.add_argument('--acknowledge-reviewed-private-fixture',action='store_true');args=p.parse_args()
    try:
        if args.stage:
            require(args.runtime_root is not None and args.fixture_root is not None,'missing native fixture inputs');result=native_stage(args.archive,args.runtime_root,args.fixture_root,acknowledged=args.acknowledge_reviewed_private_fixture)
        else:
            require(args.runtime_root is None and args.fixture_root is None and not args.acknowledge_reviewed_private_fixture,'stage arguments require --stage');entries,runtime,locked=review_payload(args.archive);result={'scope':'windows_offline_payload_read_only_review','archive_sha256':ARCHIVE_SHA,'manifest_sha256':MANIFEST_SHA,'archive_members':len(entries),'runtime_members':len(runtime),'locked_distributions':len(locked),'native_execution_verified':False,'publisher_signature_verified':False,'install_authorized':False,'production_release_qualified':False}
    except (ValueError,OSError,KeyError,TypeError,AttributeError,subprocess.SubprocessError,zipfile.BadZipFile) as exc:
        print('Windows offline QA rejected: '+str(exc),file=sys.stderr);return 2
    print(json.dumps(result,indent=2));return 0


if __name__=='__main__':raise SystemExit(main())
