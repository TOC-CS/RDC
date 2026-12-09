#!/usr/bin/env python3
"""Native companion installer for authorized hosts. JSON output for any assistant."""
import argparse, platform, datetime, hashlib, json, os, pathlib, plistlib, re, shutil, subprocess, sys, tempfile, urllib.request, uuid
P = pathlib.Path
HERE = P(__file__).resolve().parent
APP = 'org.tocministries.rdc.mobile'
TV = 'org.tocministries.rdc.tv'
ROOT = P.home()/'.local/share/rdc/installer'
BASE = 'https://github.com/TOC-CS/RDC/releases/download/v0.1.0a14/'
APK = 'RDC-Mobile-Android-5.apk'
DIGEST = '0523ac9845ba7fb8dbfbbe8429daa6a99dcf32ed5fe7c305edf45cbe960ad619'
def require(ok, reason):
    if not ok: raise ValueError(reason)
def key(raw): return hashlib.sha256(raw.encode()).hexdigest()[:24]
def run(*args,timeout=12):
    return subprocess.run(args,capture_output=True,check=True,timeout=timeout).stdout
def apple(*args,timeout=10):
    with tempfile.TemporaryDirectory() as folder:
        out=P(folder)/'result.json'
        run('xcrun','devicectl',*args,'--timeout',str(timeout),'--json-output',out,timeout=timeout+5)
        return json.loads(out.read_bytes())['result']
def binary(name):
    return HERE/(name+'.exe' if os.name=='nt' else name)

def provider(action,**fields):
    # Only the locally installed provider can bind an enrolled target. No remote
    # caller supplies code, commands, package locations or driver paths.
    raw=subprocess.run([binary('rdc-device-provider'),action],input=json.dumps(fields).encode(),
                       capture_output=True,timeout=100 if action=='install' else 12,check=True).stdout
    require(len(raw)<=65536,'provider response too large')
    return json.loads(raw)

def external_targets():
    if not binary('rdc-device-provider').is_file():return
    for x in provider('discover')[:64]:
        require(all(isinstance(x.get(k),str) and 0<len(x[k])<=128 and x[k].isprintable()
                    for k in ('target','route','name','package','version','build','digest','family','via')),'invalid enrolled profile')
        require(re.fullmatch('[a-f0-9]{64}',x['digest']),'missing approved package digest')
        yield dict(platform='provider',name=x['name'],family=x['family'],id=key('provider:'+x['target']),
                   via=x['via'],paired=x.get('paired') is True and x.get('can_install') is True,
                   state=x.get('state','unknown'),package=x['package'],version=x['version'],build=x['build'],
                   digest=x['digest'],private=(x['target'],x['route']))

def targets():
    yield from external_targets()
    for tool,provider in [('xcrun',apple_targets),('adb',android_targets)]:
        if not shutil.which(tool):continue
        try:yield from provider()
        except (OSError,ValueError,KeyError,subprocess.SubprocessError):
            print(tool+' discovery unavailable',file=sys.stderr)
def apple_targets():
    if shutil.which('xcrun'):
        for d in apple('list','devices')['devices']:
            h=d.get('hardwareProperties',{}); c=d.get('connectionProperties',{})
            if not h.get('udid') or c.get('transportType')=='sameMachine': continue
            via={'wired':'usb','localNetwork':'network','wireless':'network','network':'network'}.get(c.get('transportType'),'unavailable')
            yield dict(platform='apple',name=h.get('marketingName','Apple'),id=key(h['udid']),via=via,
                       paired=c.get('pairingState')=='paired',state=c.get('tunnelState','unknown'),
                       private=(d['identifier'],h['udid']))
def android_targets():
    if shutil.which('adb'):
        for line in run('adb','devices','-l').decode().splitlines()[1:]:
            bits=line.split()
            if len(bits)<2 or bits[1]!='device':continue
            serial=bits[0]
            via='network' if '._adb-tls-connect._tcp' in serial else ('usb' if 'usb:' in line else 'unavailable')
            if via=='unavailable':continue
            hw=run('adb','-s',serial,'shell','getprop','ro.serialno').decode().strip()
            if not hw or hw=='unknown':continue
            features=run('adb','-s',serial,'shell','pm','list','features').decode()
            require('feature:' in features,'device capabilities unavailable')
            tv=any(label in features for label in ('android.software.leanback','android.hardware.type.television','amazon.hardware.fire_tv'))
            api=run('adb','-s',serial,'shell','getprop','ro.build.version.sdk').decode().strip()
            yield dict(platform='androidtv' if tv else 'android',api=int(api),name=next((v[6:] for v in bits if v.startswith('model:')),'Android'),
                       id=key(hw),via=via,paired=True,state='connected',private=(serial,hw))
def select(device,via):
    matches=[d for d in targets() if d['id']==device and d['paired'] and d['via'] in ('network','bluetooth','gateway','usb')]
    require(matches and len({d['platform'] for d in matches})==1,'No paired route. Wake the target, check wireless reachability or complete native onboarding, then discover again.')
    require(len(matches)<=64,'too many routes')
    rows=''.join(d['via']+' '+hashlib.sha256(json.dumps(d['private']).encode()).hexdigest()+'\n' for d in matches)
    result=subprocess.run([binary('rdc-core-route'),platform.node(),device,matches[0]['platform'],via],
                          input=rows,text=True,capture_output=True,timeout=5)
    require(result.returncode==0,'Core Connect found no unique eligible route. USB requires explicit selection.')
    return matches[int(result.stdout)]
def wanted(d):
    if d['platform']=='provider':return d['package'],(d['version'],d['build']),d['digest']
    if d['platform']=='androidtv':
        pin=ROOT/'approved-tv.sha256'
        return TV,('0.1.0','1'),pin.read_text().split()[0] if pin.is_file() else None
    return APP, (('0.1.3','6') if d['platform']=='apple' else ('0.1.4','5')),None
def installed(d):
    if d['platform']=='provider':
        target,route=d['private']
        x=provider('status',target=target,route=route,package=d['package'])
        require(x.get('connected') is True and x.get('target')==target and x.get('package')==d['package'],'unverified target')
        if x.get('installed') is False:return None
        require(x.get('installed') is True,'unknown installation state')
        pair=x['version'],x['build']
        require(all(isinstance(v,str) and v and v.isprintable() for v in pair),'invalid version')
        if pair==wanted(d)[1]:require(x.get('digest')==d['digest'],'installed package mismatch')
        return pair
    serial=d['private'][0]
    if d['platform']=='apple':
        apps=apple('device','info','apps','--device',serial,'--bundle-id',APP)['apps']
        rows=[(a['version'],str(a['bundleVersion'])) for a in apps if a.get('bundleIdentifier')==APP]
        require(len(rows)<=1,'ambiguous app inventory')
        return rows[0] if rows else None
    app=wanted(d)[0]
    raw=run('adb','-s',serial,'shell','dumpsys','package',app).decode()
    if 'versionCode=' not in raw:
        require('Unable to find package' in raw or 'not found' in raw,'Android inventory unavailable')
        return None
    if app==TV and wanted(d)[2]:
        path=run('adb','-s',serial,'shell','pm','path',TV).decode().strip()
        require(re.fullmatch(r'package:/[a-zA-Z0-9_./+=~-]+/base[.]apk',path),'unexpected installed TV package path')
        observed=run('adb','-s',serial,'shell','sha256sum',path[8:]).decode().split()[0]
        if re.search(r'versionCode=1\b',raw):require(observed==wanted(d)[2],'installed TV package digest mismatch')
    return re.search(r'versionName=(\S+)',raw)[1],re.search(r'versionCode=(\d+)',raw)[1]
class HTTPS(urllib.request.HTTPRedirectHandler):
    def redirect_request(self,req,fp,code,msg,headers,url):
        require(url.startswith('https://'),'insecure redirect')
        return super().redirect_request(req,fp,code,msg,headers,url)
def package(d,folder):
    if d['platform']=='provider':return d['digest']
    if d['platform']=='apple':
        app=ROOT/'RDCMobile.app'
        require(app.is_dir(),'No signed Apple build on this host. Use an approved store link or provision a development build for this device.')
        run('codesign','--verify','--deep','--strict',app)
        profile=plistlib.loads(run('security','cms','-D','-i',app/'embedded.mobileprovision'))
        require(d['private'][1] in profile.get('ProvisionedDevices',[]),'Apple registration or distribution required')
        require(profile['ExpirationDate']>datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None),'Renew Apple signing')
        info=plistlib.loads((app/'Info.plist').read_bytes())
        require(info['CFBundleIdentifier']==APP and info['CFBundleShortVersionString']=='0.1.3' and str(info['CFBundleVersion'])=='6','unexpected Apple build')
        require(hashlib.sha256((app/info['CFBundleExecutable']).read_bytes()).hexdigest()==(ROOT/'approved-apple.sha256').read_text().strip(),'Apple binary changed')
        return app
    require(d.get('api',0)>=26,'This device requires a different native package')
    if d['platform']=='androidtv':
        apk=ROOT/'RDC-TV-1.apk'
        pin=wanted(d)[2]
        require(pin and apk.is_file(),'The approved signed TV build or vendor store listing is required')
        data=apk.read_bytes()
        require(hashlib.sha256(data).hexdigest()==pin,'TV package changed')
        dest=P(folder)/apk.name
        dest.write_bytes(data)
        return dest
    abi=run('adb','-s',d['private'][0],'shell','getprop','ro.product.cpu.abilist').decode().strip().split(',')
    require(any(abi),'unknown Android ABI')
    native=bool({'arm64-v8a','x86_64'} & set(abi))
    filename=APK if native else 'RDC-Mobile-Android-5-java.apk'
    digest=DIGEST if native else 'e8d048d71d8230736fd16cd7ffbe59805fe687a781a8e6647f7efce7ffa9aab4'
    apk=P(folder)/filename
    with urllib.request.build_opener(HTTPS).open(BASE+filename,timeout=20) as r:
        data=r.read(3000001)
    require(hashlib.sha256(data).hexdigest()==digest,'Android release digest mismatch')
    apk.write_bytes(data)
    return apk
def reconnect(record):
    version,build=record['expected']
    with subprocess.Popen([HERE/('rdc-install-verify.exe' if os.name=='nt' else 'rdc-install-verify'),record['device'],record['package'],version,build],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True) as proc:
        try:
            for line in proc.stdout:
                if line.startswith('verified '):
                    require(proc.wait(timeout=3)==0,'verification failed')
                    return dict(operation=record['operation'],installed=True,version=version,build=build,
                                management_reconnected=True,rdc_app_session='unverified',transport=record['via'])
                require(line=='observe\n','unexpected verifier request')
                try:
                    d=select(record['device'],record['via'])
                    require(d['platform']==record['platform'] and wanted(d)==(record['package'],tuple(record['expected']),record['digest']),'target or package changed')
                    got=installed(d)
                    reply='\t'.join([d['id'],record['package'],*got,'connected']) if got else 'offline'
                except (ValueError,OSError,subprocess.SubprocessError,KeyError):reply='offline'
                proc.stdin.write(reply+'\n');proc.stdin.flush()
        finally:
            if proc.poll() is None:proc.kill()
    raise ValueError('Installation unconfirmed. Recover this operation without reinstalling.')
def match_devices(query, devices):
    """Suggest identities from an existing snapshot. Never choose a route."""
    import unicodedata

    def words(value):
        require(isinstance(value, str) and 0 < len(value) <= 256 and value.isprintable(),
                'invalid device label')
        value = unicodedata.normalize('NFC', value).casefold()
        value = ' '.join(re.sub(r'[-_]+', ' ', value).split())
        return re.sub(r'\bfire *(?:tv *)?stick\b', 'firestick', value)

    def labels(name, family):
        yield name
        if family:
            yield words(family)
        tokens = set(name.split())
        stick = 'firestick' in tokens
        fire = stick or bool(re.search(r'\bfire *tv\b', name))
        if stick:
            yield 'firestick'
        if fire:
            yield from ('fire tv', 'firetv')
        if (fire or tokens & {'tv', 'television'} or
                family in {'android_tv', 'tizen_tv', 'webos_tv', 'tvos'}):
            yield from ('tv', 'television')
        if family == 'tvos':
            yield 'apple tv'
        if family == 'android_tv':
            yield 'android tv'
        if family == 'roku_os':
            yield 'roku'
        if 'phone' in tokens:
            yield 'phone'
        if 'tablet' in tokens:
            yield 'tablet'
        if 'iphone' in tokens:
            yield from ('iphone', 'phone')
        if 'ipad' in tokens:
            yield from ('ipad', 'tablet')

    raw = words(query)
    phrase = re.sub(r'^(?:install|update) (?:the )?(?:latest )?rdc (?:on|onto|to) ', '', raw)
    wanted = re.sub(r'^(?:my|the) ', '', phrase)
    require(wanted and isinstance(devices, list) and len(devices) <= 1024,
            'provide a target and a bounded discovery list')
    seen, matches = {}, {}
    for device in devices:
        require(isinstance(device, dict), 'invalid device entry')
        ident = device.get('id')
        require(isinstance(ident, str) and re.fullmatch('[0-9a-f]{24}', ident),
                'invalid discovery ID')
        platform_name = device.get('platform')
        require(words(platform_name), 'invalid discovery platform')
        name = device.get('name')
        normalized = words(name)
        family = device.get('family', '')
        require(isinstance(family, str) and normalized, 'invalid device entry')
        identity = (platform_name, normalized, family)
        require(seen.setdefault(ident, identity) == identity, 'conflicting device identity')
        if normalized in (raw, phrase) or wanted in labels(normalized, family):
            matches[ident] = dict(id=ident, name=name, platform=platform_name)
    candidates = [matches[k] for k in sorted(matches)]
    status = 'no_match' if not candidates else 'candidate' if len(candidates) == 1 else 'ambiguous'
    return dict(status=status, candidates=candidates,
                scope='Name suggestions only. Confirm the intended identity and recheck its current route.')


def resolve_snapshot(query):
    limit = 1024 * 1024
    raw = sys.stdin.buffer.read(limit + 1)
    require(len(raw) <= limit, 'discovery snapshot too large')
    snapshot = json.loads(raw)
    require(isinstance(snapshot, dict), 'expected discovery output')
    # Nearby advertisements and catalogue entries cannot identify an enrolled device.
    return match_devices(query, snapshot.get('devices'))


def execute(a):
    if a.action=='resolve':return resolve_snapshot(a.query)
    if a.action=='catalog':return json.loads((HERE/'profiles.json').read_text())
    if a.action=='discover':
        import nearby
        return dict(onboarding=nearby.discover(),devices=[{k:v for k,v in d.items() if k!='private'} for d in targets()],
                    downloads='https://github.com/TOC-CS/RDC/blob/main/INSTALL.md',default_transport='Core Connect automatic, USB excluded')
    if a.action=='recover':
        op=str(uuid.UUID(a.operation))
        r=json.loads((ROOT/'receipts'/op).read_text())
        require(r['operation']==op,'receipt mismatch')
        return reconnect(r)
    via='usb' if a.usb else 'auto'
    if a.action=='install':
        prior=ROOT/'receipts'/str(uuid.UUID(a.operation))
        if prior.exists():
            saved=json.loads(prior.read_text())
            require(saved['operation']==a.operation and saved['device']==a.device and (saved['via']=='usb')==a.usb,'original request mismatch')
            return reconnect(saved)
    d=select(a.device,via)
    via=d['via']
    before=installed(d)
    if a.action=='status':return dict(device=d['id'],transport=via,installed_version=before)
    op=str(uuid.UUID(a.operation))
    app,expected,digest=wanted(d)
    if app==TV:require(digest,'TV signing and verification required')
    receipt=ROOT/'receipts'/op
    r=dict(operation=op,package=app,digest=digest,device=a.device,platform=d['platform'],via=via,expected=list(expected))
    if receipt.exists():
        require(json.loads(receipt.read_text())==r,'operation already belongs to another request')
        return reconnect(r)
    require(not before or before==expected or int(before[1])<int(expected[1]),'refusing downgrade or conflicting version')
    receipt.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
    require(re.fullmatch('[0-9a-f]{24}',a.device),'invalid device selector')
    guard=ROOT/'receipts'/('active-'+a.device)
    try:guard.mkdir()
    except FileExistsError:raise ValueError('Device already reserved. Recover the original before another update.')
    try:return dispatch(a,d,before,expected,via,receipt,r)
    finally:guard.rmdir()
def dispatch(a,d,before,expected,via,receipt,r):
    require((HERE/('rdc-install-verify.exe' if os.name=='nt' else 'rdc-install-verify')).is_file(),'Install the verification helper first')
    with tempfile.TemporaryDirectory() as tmp:
        artifact=package(d,tmp) if before!=expected else None
        fresh=select(a.device,via)
        require(wanted(fresh)==wanted(d) and fresh['private']==d['private'] and fresh['platform']==d['platform'] and installed(fresh)==before,'target changed before dispatch')
        with receipt.open('x') as out:
            json.dump(r,out);out.flush();os.fsync(out.fileno())
        if os.name=='posix':
            fd=os.open(receipt.parent,os.O_RDONLY)
            try:os.fsync(fd)
            finally:os.close(fd)
        if artifact:
            serial=d['private'][0]
            try:
                if d['platform']=='provider':
                    provider('install',target=serial,route=d['private'][1],operation=r['operation'],
                             package=r['package'],version=expected[0],build=expected[1],digest=artifact)
                elif d['platform']=='apple':apple('device','install','app',str(artifact),'--device',serial,timeout=90)
                else:run('adb','-s',serial,'install','-r',artifact,timeout=90)
            except (OSError,subprocess.SubprocessError,KeyError,ValueError):pass
    return reconnect(r)
def main():
    os.umask(0o077)
    parser=argparse.ArgumentParser(description=__doc__)
    sub=parser.add_subparsers(dest='action',required=True)
    sub.add_parser('discover')
    sub.add_parser('catalog')
    resolver = sub.add_parser(
        'resolve', help='Match names against discover JSON on stdin without contacting devices',
        description='Pipe the existing discovery JSON here. A candidate is a name match only. '
                    'For ambiguous results ask which device. Recheck the exact target before use.',
        epilog='Example: rdc-install discover | rdc-install resolve "my Fire Stick"')
    resolver.add_argument('query', help='device label or target phrase')
    for name in ('status','install'):
        p=sub.add_parser(name);p.add_argument('device');p.add_argument('--usb',action='store_true',help='explicit wired fallback')
        if name=='install':p.add_argument('operation',help='unique request UUID, retain for recovery')
    sub.add_parser('recover').add_argument('operation')
    a=parser.parse_args()
    try:print(json.dumps(execute(a)))
    except Exception as e:
        print(json.dumps(dict(operation=getattr(a,'operation',None),error=str(e) if type(e)==ValueError else type(e).__name__,verified=False)))
        return 1
if __name__=='__main__':sys.exit(main())
