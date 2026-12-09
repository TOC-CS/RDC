"""Offline SDK admission for an independently pinned APK and QA signer.
No device execution, package mutation, publisher trust or install authority.
Use only locally reviewed SDK and Java runtime; never acquire tools here.
"""
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
from mobile_package_transport import ABIS, HEX, MAX_ARCHIVE, review_android, sha
from stage_offline_runtime import directory, read_regular, require

TOOLS=("aapt2","apksigner","zipalign","lib/apksigner.jar")
MAX_OUTPUT=1024*1024
MAX_TOOL=128*1024*1024
PACKAGE=re.compile(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+")

def lines(text):
    require(type(text) is str and 0<len(text)<=MAX_OUTPUT and "\x00" not in text,"SDK observation bounds")
    return text.splitlines()

def parse_badging(text,expected_package,device_api,native_abis):
    rows=lines(text)
    require(type(expected_package) is str and PACKAGE.fullmatch(expected_package)
            and type(device_api) is int and 24<=device_api<=999,"reviewed identity and API required")
    packages=[x for x in rows if x.startswith("package:")]
    require(len(packages)==1,"ambiguous package observation")
    m=re.match(r"^package: name='([^']+)' versionCode='([0-9]*)'(?: |$)",packages[0])
    require(m is not None and m.group(1)==expected_package,"Android package identity differs")
    v=m.group(2)
    require(len(v)<=18,"version code bound")
    def api(keys,optional=False):
        fields=[x for x in rows if any(x.startswith(k+":") for k in keys)]
        if optional and not fields:return None
        require(len(fields)==1,"missing or ambiguous API metadata")
        m=re.fullmatch(r"(?:minSdkVersion|sdkVersion|targetSdkVersion|maxSdkVersion):'([0-9]{1,3})'",fields[0])
        require(m is not None and int(m.group(1))>0,"invalid SDK metadata")
        return int(m.group(1))
    minimum=api(("minSdkVersion","sdkVersion"))
    target=api(("targetSdkVersion",))
    maximum=api(("maxSdkVersion",),True)
    require(minimum<=device_api and minimum<=target and (maximum is None or minimum<=maximum and device_api<=maximum),"device API outside package support")
    abi_rows=[x for x in rows if x.startswith("native-code:")]
    require(len(abi_rows)<=1,"ambiguous ABI metadata")
    observed=[]
    if abi_rows:
        tail=abi_rows[0].removeprefix("native-code:")
        require(re.fullmatch(r"(?: '[A-Za-z0-9_-]+')+",tail) is not None,"invalid SDK ABI metadata")
        observed=re.findall(r"'([^']+)'",tail)
    require(type(native_abis) is list and len(set(observed))==len(observed)
            and all(x in ABIS.values() for x in observed) and sorted(observed)==sorted(native_abis),"SDK and archive ABI differ")
    return {"package":expected_package,"version_code":int(v) if v else None,
            "release_version_present":bool(v) and int(v)>0,"minimum_api":minimum,
            "declared_target_api":target,"maximum_api":maximum,"target_api":device_api,
            "native_abis":sorted(observed),"metadata_compatible":True,"install_authorized":False}

def parse_signature(text,signer_pin):
    rows=lines(text)
    require(type(signer_pin) is str and HEX.fullmatch(signer_pin),"independent signer pin required")
    require(rows.count("Verifies")==1 and
            [x for x in rows if x.startswith("Number of signers:")]==["Number of signers: 1"],"single verified signer required")
    certs=[x for x in rows if re.match(r"^Signer #\d+ certificate SHA-256 digest:",x)]
    require(certs==["Signer #1 certificate SHA-256 digest: "+signer_pin],"certificate pin differs")
    schemes={}
    for line in rows:
        if line.startswith("Verified using "):
            m=re.fullmatch(r"Verified using (v[0-9]+(?:\.[0-9]+)?) scheme \([^\r\n]+\): (true|false)",line)
            require(m is not None and m.group(1) not in schemes,"ambiguous signature scheme")
            schemes[m.group(1)]=m.group(2)=="true"
    require(any(schemes.get(x) for x in ("v2","v3","v3.1")),"modern signature required")
    return {"signer_certificate_sha256":signer_pin,"schemes":sorted(k for k,v in schemes.items() if v),"single_pinned_signer_observed":True}

def verify_apk(path,artifact_pin,arch,device_api,expected_package,signer_pin,
               sdk_dir,sdk_pins,java_home,private_home,*,tv_profile=None,tv_activity=None):
    require((tv_profile is None)==(tv_activity is None),"paired TV profile and activity required")
    require(type(artifact_pin) is str and HEX.fullmatch(artifact_pin)
            and type(signer_pin) is str and HEX.fullmatch(signer_pin),"independent APK and signer pins required")
    raw=read_regular(path,MAX_ARCHIVE)
    structural=review_android(raw,artifact_pin,"apk",arch)
    directory(sdk_dir);directory(private_home)
    i=private_home.lstat()
    require(i.st_uid==os.getuid() and stat.S_IMODE(i.st_mode)==0o700,"private SDK review root required")
    require(type(sdk_pins) is dict and set(sdk_pins)==set(TOOLS)
            and all(type(x) is str and HEX.fullmatch(x) for x in sdk_pins.values()),"exact SDK tool pins required")
    def check_tools():
        for n in TOOLS:
            p=sdk_dir/n
            require(sha(read_regular(p,MAX_TOOL))==sdk_pins[n],"SDK tool pin differs")
            if not n.endswith(".jar"):require(os.access(p,os.X_OK),"SDK tool not executable")
    check_tools()
    java_home=java_home.resolve(strict=True);directory(java_home)
    require((java_home/"bin/java").is_file() and os.access(java_home/"bin/java",os.X_OK),"reviewed Java runtime unavailable")
    with tempfile.TemporaryDirectory(prefix=".apk-review-",dir=private_home) as scratch:
        root=Path(scratch);copy=root/"selected.apk"
        with copy.open("xb") as f:f.write(raw);f.flush();os.fsync(f.fileno())
        copy.chmod(0o400)
        env={"HOME":str(root),"TMPDIR":str(root),"PATH":str(java_home/"bin")+":/usr/bin:/bin",
             "JAVA_HOME":str(java_home),"JAVA_TOOL_OPTIONS":"-XX:ActiveProcessorCount=2 -Xmx512m",
             "LC_ALL":"C","LANG":"C"}
        def run(args):
            r=subprocess.run([str(x) for x in args],cwd=root,env=env,stdin=subprocess.DEVNULL,
                             capture_output=True,timeout=45)
            require(r.returncode==0 and len(r.stdout)<=MAX_OUTPUT and len(r.stderr)<=MAX_OUTPUT,"Android SDK review failed")
            return r.stdout.decode("utf-8","strict")
        # Verify the APK at the actual selected device API, not just the global default.
        sig=run([sdk_dir/"apksigner","verify","--verbose","--print-certs",
                 "--min-sdk-version",device_api,"--max-sdk-version",device_api,copy])
        signer=parse_signature(sig,signer_pin)
        badging=run([sdk_dir/"aapt2","dump","badging",copy])
        metadata=parse_badging(badging,expected_package,device_api,structural["native_abis"])
        tv=None
        if tv_profile is not None:
            from android_tv_package_admission import review_tv_metadata
            require(metadata["release_version_present"],"TV package version code required")
            tv=review_tv_metadata(badging,raw,tv_profile,expected_package,tv_activity)
        from android_native_elf import review_apk_libraries
        native=review_apk_libraries(raw,structural["native_abis"])
        from android_native_extraction import review_extraction
        tree=run([sdk_dir/"aapt2","dump","xmltree","--file","AndroidManifest.xml",copy])
        extraction=review_extraction(tree,raw,sorted(native["libraries"]))
        alignment=run([sdk_dir/"zipalign","-c","-P","16","-v","4",copy])
        require(alignment.splitlines()[-1:]==["Verification successful"],"APK alignment differs")
        require(sha(read_regular(copy,MAX_ARCHIVE))==artifact_pin,"reviewed copy changed")
    check_tools()
    require(sha(read_regular(path,MAX_ARCHIVE))==artifact_pin,"source APK changed")
    report={"scope":"android_sdk_verified_development_apk","structure":structural,
            "metadata":metadata,"signer":signer,"alignment_verified":True,
            "sdk_signature_verified":True,"archive_sha256":artifact_pin,
            "publisher_identity_verified":False,"device_install_verified":False,
            "production_release_qualified":False,"install_authorized":False}
    report["native_load_alignment"]=native
    report["native_extraction_policy"]=extraction
    if tv is not None:report["tv_package_metadata"]=tv
    return report
