"""Short, read-only Bonjour browsing. Advertisements can only suggest onboarding."""
import concurrent.futures, shutil, subprocess, re

SERVICES=('_rdc._tcp','_airplay._tcp','_googlecast._tcp','_adb-tls-connect._tcp','_adb-tls-pairing._tcp','_apple-mobdev2._tcp')
def browse(kind):
    try:
        out=subprocess.run(['dns-sd','-B',kind,'local.'],capture_output=True,timeout=1.5).stdout
    except subprocess.TimeoutExpired as exc:out=exc.stdout or b''
    except OSError:return []
    rows=[]
    for line in out[:32768].decode(errors='replace').splitlines():
        m=re.search(r'\bAdd\s+\d+\s+(\d+)\s+local\.\s+\S+\s+(.+)',line)
        if m and m[2].isprintable():
            rows.append(dict(name=m[2][:96],service=kind,interface=int(m[1]),medium='local IP',authority='onboarding hint only'))
    return rows[:16]
def discover():
    if not shutil.which('dns-sd'):return []
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        return [hint for group in pool.map(browse,SERVICES) for hint in group]
