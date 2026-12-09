"""Build and install the optional scanner into this Python environment."""
from pathlib import Path
from shutil import copyfileobj
from tempfile import NamedTemporaryFile
import json
import os
import subprocess
import sys


def main():
    manifest = Path(__file__).resolve().parents[1] / "native" / "search" / "Cargo.toml"
    build = subprocess.run(["cargo", "build", "--release", "--locked", "--offline",
                            "--manifest-path", str(manifest), "--message-format=json"],
                           check=True, stdout=subprocess.PIPE, text=True)
    artifacts = [json.loads(line) for line in build.stdout.splitlines()]
    libraries = [Path(name) for item in artifacts if item.get("reason") == "compiler-artifact"
                 and item["target"]["name"] == "scan" for name in item["filenames"]
                 if Path(name).suffix in {".dylib", ".so", ".dll"}]
    if len(libraries) != 1:
        raise RuntimeError("Expected one native search library")
    library, = libraries
    destination = Path(sys.prefix) / "lib" / "rdc-native" / "v1" / library.name
    destination.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=destination.parent, delete=False) as out:
        staging = Path(out.name)
    try:
        with library.open("rb") as source, staging.open("wb") as out:
            copyfileobj(source, out)
        # Use the prefix's normal read permissions; the source contains no credentials.
        staging.chmod(0o755)
        # Check the loading interpreter's architecture and ABI before replacing a working copy.
        subprocess.run([sys.executable, "-I", "-c",
                        "import ctypes, sys; ctypes.CDLL(sys.argv[1]).rdc_search_v1", str(staging)],
                       check=True)
        os.replace(staging, destination)
    finally:
        staging.unlink(missing_ok=True)
    print(destination)


if __name__ == "__main__":
    main()
