"""Package the development handler and a Linux x86_64 static renderer."""
from pathlib import Path
import argparse
import hashlib
import struct
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("renderer", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    binary = args.renderer.read_bytes()
    if binary[:6] != b"\x7fELF\x02\x01" or binary[18:20] != b"\x3e\x00":
        parser.error("Expected a Linux x86_64 executable")
    offset, = struct.unpack_from("<Q", binary, 32)
    stride, count = struct.unpack_from("<HH", binary, 54)
    if not count or stride < 56 or offset + count * stride > len(binary):
        parser.error("Invalid program header table")
    if any(struct.unpack_from("<I", binary, offset + i * stride)[0] == 3 for i in range(count)):
        parser.error("Build the static musl target without an external interpreter")
    handler = Path(__file__).with_name("lambda_function.py").read_bytes()
    with zipfile.ZipFile(args.output, "x") as archive:
        for name, data, mode in (("lambda_function.py", handler, 0o644),
                                 ("rdc-alexa-render", binary, 0o755)):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o100000 | mode) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED)
    print(hashlib.sha256(args.output.read_bytes()).hexdigest(), args.output.name)


if __name__ == "__main__":
    main()
