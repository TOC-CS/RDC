"""Read-only Windows host observation for the existing RDC planner.

Requires a native, non-emulated Windows interpreter and supported Win32
APIs. This module does not select a release or install/activate anything.
Physical Windows execution remains an independent qualification gate.
"""
import argparse
import ctypes
import json
import platform
from pathlib import Path
import re
import shutil
import struct
import sys
import sysconfig

_MACHINES={0x8664:("x86_64",64,"win-amd64"),
           0xaa64:("aarch64",64,"win-arm64"),
           0x14c:("x86",32,"win32")}

def require(condition):
    if not condition:raise ValueError("unsupported or invalid native Windows observation")

def uint(value,maxval):
    return type(value) is int and 0<=value<=maxval

def triple(value):
    return type(value) is tuple and len(value)==3 and all(uint(n,2**32-1) for n in value)

def normalize(*,native_machine,process_machine,bits,version,reported_version,
              memory_bytes,disk_bytes,python_version,python_platform,
              implementation,free_threaded):
    require(type(native_machine) is int and native_machine in _MACHINES)
    require(type(process_machine) is int and process_machine==0)
    arch,width,tag=_MACHINES[native_machine]
    require(type(bits) is int and bits==width and python_platform==tag)
    require(triple(version) and triple(reported_version) and version==reported_version and version[0]>0 and version[2]>0)
    require(uint(memory_bytes,2**64-1) and memory_bytes>0 and uint(disk_bytes,2**64-1))
    require(triple(python_version) and implementation=="cpython" and free_threaded is False)
    host={"os":"windows","arch":arch,"version":list(version),"bits":width,
          "abi":"win32","abi_version":None,"ram_mib":memory_bytes//1048576,"disk_mib":disk_bytes//1048576}
    return {"schema":1,"scope":"native_windows_host_observation",
            "host":host,"python":list(python_version),"python_platform":python_platform,
            "matches_windows_x64_qualification_kit_abi":arch=="x86_64" and python_version[:2]==(3,14),
            "native_host_execution_verified":False,
            "install_authorized":False,"production_release_qualified":False}

class MemoryStatus(ctypes.Structure):
    _fields_=[("length",ctypes.c_uint32),("load",ctypes.c_uint32)]+[
        (n,ctypes.c_uint64) for n in ("total_phys","avail_phys","total_page","avail_page","total_virtual","avail_virtual","avail_extended_virtual")]

def observe_windows(destination):
    require(sys.platform=="win32" and platform.system()=="Windows")
    require(isinstance(destination,Path) and destination.is_absolute() and ".." not in destination.parts)
    # Reject UNC/extended paths before touching the destination. No network
    # discovery, registry inventory or credential reads.
    require(re.fullmatch(r"[A-Za-z]:\\",destination.anchor) is not None)
    kernel=ctypes.WinDLL("kernel32.dll",use_last_error=True,winmode=0x800)
    drive=kernel.GetDriveTypeW
    drive.argtypes=[ctypes.c_wchar_p];drive.restype=ctypes.c_uint32
    require(drive(destination.anchor)==3)
    dest=destination.resolve(strict=True)
    require(dest.is_dir() and re.fullmatch(r"[A-Za-z]:\\",dest.anchor) is not None and drive(dest.anchor)==3)
    get_current=kernel.GetCurrentProcess
    get_current.argtypes=[];get_current.restype=ctypes.c_void_p
    try:machine=kernel.IsWow64Process2
    except AttributeError:raise ValueError("native Windows architecture API unavailable") from None
    machine.argtypes=[ctypes.c_void_p,ctypes.POINTER(ctypes.c_uint16),ctypes.POINTER(ctypes.c_uint16)]
    machine.restype=ctypes.c_int32
    process=ctypes.c_uint16();native=ctypes.c_uint16()
    require(bool(machine(get_current(),ctypes.byref(process),ctypes.byref(native))))
    info=MemoryStatus();info.length=ctypes.sizeof(info)
    memory=kernel.GlobalMemoryStatusEx
    memory.argtypes=[ctypes.POINTER(MemoryStatus)];memory.restype=ctypes.c_int32
    require(bool(memory(ctypes.byref(info))))
    # Cross-check two standard library version observations; do not treat a
    # version string as a feature-detection API or a release support claim.
    actual=tuple(sys.getwindowsversion().platform_version)
    match=re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)",platform.win32_ver()[1])
    require(match is not None)
    return normalize(native_machine=native.value,process_machine=process.value,
        bits=struct.calcsize("P")*8,version=actual,reported_version=tuple(map(int,match.groups())),
        memory_bytes=info.total_phys,disk_bytes=shutil.disk_usage(dest).free,
        python_version=tuple(sys.version_info[:3]),python_platform=sysconfig.get_platform(),
        implementation=sys.implementation.name,free_threaded=bool(sysconfig.get_config_var("Py_GIL_DISABLED")))

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("--destination",required=True,type=Path)
    args=p.parse_args()
    try:result=observe_windows(args.destination)
    except (ValueError,OSError,AttributeError):print("Windows native host probe unavailable; no setup authorized.",file=sys.stderr);return 2
    print(json.dumps(result,indent=2));return 0

if __name__=="__main__":raise SystemExit(main())
