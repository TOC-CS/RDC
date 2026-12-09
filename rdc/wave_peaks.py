"""Optional Rust peak reduction with a byte-identical portable fallback."""
from array import array
from pathlib import Path
import struct
import subprocess
import sys


def portable(pcm, width):
    samples = array('h', pcm)
    if sys.byteorder != 'little':
        samples.byteswap()
    n = len(samples)
    out = []
    for i in range(width):
        start = i*n//width
        part = samples[start:max(start+1,(i+1)*n//width)]
        out.append((min(part), max(part)))
    return out


def peaks(pcm, width):
    if not pcm or len(pcm) % 2 or len(pcm) > 4_000_000 or not 1 <= width <= 1600:
        raise ValueError('Invalid PCM length or preview width')
    # On the reference Mac, process startup outweighs native savings for
    # brief clips. Fifteen seconds at mono 16 kHz was the first median win.
    if len(pcm) < 480000:
        return portable(pcm, width), 'python'
    return _native_or_portable(pcm, width)


def _native_or_portable(pcm, width):
    binary = Path(sys.prefix)/'lib'/'rdc-native'/'v1'/'rdc-wave-peaks'
    if binary.is_file():
        try:
            raw = subprocess.run([str(binary),str(width)], input=pcm, check=True,
                                 stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,
                                 timeout=4,env={}).stdout
            if len(raw) == 4*width:
                return list(struct.iter_unpack('<hh',raw)), 'rust'
        except (OSError,subprocess.SubprocessError):
            pass
    return portable(pcm,width), 'python'
