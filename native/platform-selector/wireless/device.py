#!/usr/bin/env python3
"""Read live device storage through the controller, independently of any target app."""
import argparse
import asyncio
import datetime
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys
import uuid

P = pathlib.Path
HERE = P(__file__).resolve().parent
BIN = P(os.environ.get('RDC_BIN', HERE))
PMD = P.home()/'.local/share/uv/tools/pymobiledevice3/bin/python'
ERRORS = (OSError, ValueError, TypeError, AttributeError, KeyError, subprocess.SubprocessError)
KINDS = ('network', 'gateway', 'bluetooth', 'usb')
FIELDS = ('total_bytes', 'data_capacity_bytes', 'free_bytes')

def require(condition):
    if not condition:
        raise ValueError('Unavailable or conflicting device evidence')

def binary(name):
    return BIN/(name+'.exe' if os.name=='nt' else name)

def run(*argv, payload=None, timeout=10):
    p = subprocess.run(argv, input=payload or b'', capture_output=True, timeout=timeout, check=True)
    require(len(p.stdout)<=1048576)
    return p.stdout

def provider(action, **kw):
    return json.loads(run(binary('rdc-device-provider'), action, payload=json.dumps(kw).encode()))

def key(s):
    return hashlib.sha256(s.encode()).hexdigest()[:24]

def mux_ids(flag):
    if not shutil.which('idevice_id'):
        return set()
    return {s for s in run('idevice_id', flag, timeout=4).decode().splitlines()
            if re.fullmatch(r'[a-zA-Z0-9-]{8,128}', s)}

def inventory():
    from installer import apple_targets
    rows = []
    failures = []
    def collect(label, fn, fallback):
        try:
            return fn()
        except ERRORS:
            failures.append(label)
            return fallback
    apple = collect('Apple directory', lambda:list(apple_targets()), []) if shutil.which('xcrun') else []
    networks = collect('Apple network',lambda:mux_ids('-n'),set())
    wired = collect('Apple wired',lambda:mux_ids('-l'),set())
    known = {x['private'][1]:x['name'] for x in apple}
    for uid in sorted(set(known)|networks|wired):
        routes = (['network'] if uid in networks else []) + (['usb'] if uid in wired else [])
        for via in routes or ['unknown']:
            rows.append(dict(id=key(uid),name=known.get(uid,'Apple device'),platform='apple',
                             via=via,driver='apple',private=uid))
    if binary('rdc-device-provider').is_file():
        def registered():
            out=[]
            for x in provider('discover')[:64]:
                if x.get('paired') is not True or x.get('can_read_storage') is not True:
                    continue
                require(all(isinstance(x.get(k),str) and 0<len(x[k])<=128 and x[k].isprintable()
                            for k in ('target','route','name','via')))
                out.append(dict(id=key('provider:'+x['target']),name=x['name'],platform='provider',
                                family=x.get('family',''),via=x['via'],driver='provider',
                                private=(x['target'],x['route'])))
            return out
        rows.extend(collect('enrolled provider',registered,[]))
    if shutil.which('adb'):
        def android():
            out=[]
            for line in run('adb','devices','-l').decode().splitlines()[1:65]:
                parts=line.split()
                if len(parts)<2 or parts[1]!='device':continue
                serial=parts[0]
                via='network' if '._adb-tls-connect._tcp' in serial else ('usb' if 'usb:' in line else 'unknown')
                name=next((v[6:] for v in parts if v.startswith('model:')),'Android')
                out.append(dict(id=key('adb:'+serial),platform='android',name=name,
                                via=via,driver='android',private=serial))
            return out
        rows.extend(collect('Android directory',android,[]))
    if failures:
        print(json.dumps(dict(incomplete_inventory=failures)),file=sys.stderr)
        # Never guess from a partial inventory when resolving by name.
        raise ValueError('incomplete directory')
    return rows

async def apple_values(c,uid,via):
    require(c.udid==uid and c.service.mux_device.connection_type==via)
    require(c.paired and c.session_id)
    values=[]
    for field in ('TotalDiskCapacity','TotalDataCapacity','TotalDataAvailable'):
        v=await c.get_value('com.apple.disk_usage',field)
        values.append(v if type(v)==int else None)
    return values

async def apple_read(uid,via):
    from pymobiledevice3.lockdown import create_using_usbmux
    require(via in ('Network','USB') and re.fullmatch(r'[a-zA-Z0-9-]{8,128}',uid))
    async with await create_using_usbmux(serial=uid,connection_type=via,autopair=False,pair_timeout=0) as c:
        return await apple_values(c,uid,via)

def provider_values(row):
    target,route=row['private']
    request=str(uuid.uuid4())
    r=provider('storage',target=target,route=route,request=request)
    require(r.get('connected') is True and r.get('target')==target and r.get('route')==route
            and r.get('request')==request and r.get('live') is True)
    return [r.get(k) for k in FIELDS]

def android_values(output):
    rows=[s.split() for s in output.splitlines() if s.split() and s.split()[-1]=='/data']
    require(len(rows)==1 and len(rows[0])==6)
    return [None,int(rows[0][1])*1024,int(rows[0][3])*1024]

def measure(row):
    if row['driver']=='apple':
        via={'network':'Network','usb':'USB'}[row['via']]
        require(PMD.is_file())
        data=run(PMD,'-IB',str(P(__file__).resolve()),'_read_apple',row['private'],via,timeout=13)
        values=json.loads(data)
    elif row['driver']=='provider':
        values=provider_values(row)
    elif row['driver']=='android':
        values=android_values(run('adb','-s',row['private'],'shell','df','-k','/data').decode())
    else:
        raise ValueError('unavailable driver')
    require(len(values)==3 and all(v is None or type(v)==int for v in values))
    return json.loads(run(binary('rdc-storage'),*['?' if v is None else str(v) for v in values]))

def choose(rows,usb):
    paths=''.join(r['via']+' '+hashlib.sha256(json.dumps(r['private']).encode()).hexdigest()+'\n' for r in rows)
    n=int(run(binary('rdc-core-route'),platform.node(),rows[0]['id'],rows[0]['platform'],
              'usb' if usb else 'auto',payload=paths.encode(),timeout=4))
    require(0<=n<len(rows))
    return rows.pop(n)

def lookup(query,usb=False):
    from installer import match_devices
    rows=inventory()
    if re.fullmatch('[0-9a-f]{24}',query):
        matches=[r for r in rows if r['id']==query]
        if not matches:return dict(status='no_match')
        ident=query
    else:
        found=match_devices(query,rows)
        if found['status']!='candidate':return found
        ident=found['candidates'][0]['id']
    eligible=[r for r in rows if r['id']==ident and r['via'] in (('usb',) if usb else KINDS[:3])]
    if not eligible:return dict(status='no_storage_route',device=ident,live=False)
    require(len(eligible)<=8 and len({r['platform'] for r in eligible})==1)
    for _ in range(min(len(eligible),3)):
        row=choose(eligible,usb)
        try:
            values=measure(row)
        except ERRORS:
            continue
        return dict(status='measured' if all(k in values for k in FIELDS) else 'partial',
                    device=ident,name=row['name'],transport=row['via'],source=row['driver'],live=True,
                    observed_utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),**values)
    return dict(status='read_unavailable',device=ident,live=False)

def profile_directory():
    # An operator can point the controller at its own worker configuration.
    # Read locally. Never return driver capabilities, endpoints or raw device IDs.
    value=os.environ.get('RDC_DEVICE_CONFIG')
    if not value:return {}
    path=P(value)
    require(path.is_absolute() and path.is_file() and path.stat().st_size<=1048576)
    profiles=json.loads(path.read_bytes()).get('mobile_profiles',{})
    require(isinstance(profiles,dict))
    return profiles

def describe(rows,profiles):
    result=[]
    for row in rows:
        names=[]
        for name,profile in profiles.items():
            if not isinstance(profile,dict) or not isinstance(name,str) or not name.isprintable():
                continue
            platform_name={'apple':'ios','android':'android'}.get(row['driver'])
            caps=profile.get('capabilities',{})
            if (platform_name and str(profile.get('platformName','')).lower()==platform_name
                    and isinstance(caps,dict) and caps.get('appium:udid')==row['private']):
                names.append(name)
        result.append(dict(id=row['id'],name=row['name'],platform=row['platform'],
                           storage_transport=row['via'],native_profiles=sorted(names)))
    return result

def main():
    if sys.argv[1:2]==['_read_apple']:
        try:
            print(json.dumps(asyncio.run(asyncio.wait_for(apple_read(*sys.argv[2:]),10))))
            return 0
        except Exception:
            return 1
    parser=argparse.ArgumentParser(description=__doc__)
    sub=parser.add_subparsers(dest='action',required=True)
    sub.add_parser('list')
    q=sub.add_parser('storage')
    q.add_argument('device')
    q.add_argument('--usb',action='store_true',help='Use an explicitly selected existing wired connection')
    args=parser.parse_args()
    try:
        if args.action=='list':
            r=dict(devices=describe(inventory(),profile_directory()),
                   scope='Match native profiles with the live plugin directory. Profile mapping and possible storage transport are independent. Verify each action.')
        else:r=lookup(args.device,args.usb)
        print(json.dumps(r))
        return 0
    except ERRORS:
        print(json.dumps(dict(status='directory_or_route_error',live=False)))
        return 1

if __name__=='__main__':
    sys.exit(main())
