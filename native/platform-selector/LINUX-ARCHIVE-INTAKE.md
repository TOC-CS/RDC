# Linux x64 direct offline archive intake kit

This development kit wraps the previously verified Linux x64 offline Core+v2
archive without changing its manifest, wheels, lock, or staging wrappers.
The new archive intake reader accepts an exact manifest-pinned long wheel
filename encoded as PAX path metadata. Other PAX field overrides, sparse
members, links, unexpected paths, duplicate members and mismatched hashes
are rejected. Archive metadata is never applied directly to the filesystem.

## Exact native qualification

Ubuntu 26.04 x86_64, kernel 7.0.0-38-generic, glibc 2.43, standard native
64-bit CPython 3.14.4. The existing interpreter and venv support must already
be available. The private offline fixture installs 30 runtime distributions
plus pinned pip 26.2.1. No system package installation, global Python changes,
service registration or gateway changes are performed.

Review the independent kit, inner archive, manifest and script digests
before unpacking the outer kit in an owner-controlled local directory.
Hashes supplied alongside a download do not establish publisher identity.
Keep the three reviewed Python scripts together. Do not run as root.

From the private directory containing the unpacked kit:

```sh
KIT="$PWD"
ARCHIVE="$KIT/RDC-Linux-x64-Offline-Core-V2-Atomic-Receipt-20261206.tar.gz"
ARCHIVE_PIN=12b7a32f49ffb46f6f03fb0ed750a2bf2d76cd1e70c04edfdd16d1794a0e31ad
MANIFEST_PIN=844507cae7a71880574a0bab2b8c423b9f7a142b023e2811a7b1365e6dbdc255

python3.14 -E -s -B "$KIT/stage_offline_archive.py" \
  --archive "$ARCHIVE" --archive-sha256 "$ARCHIVE_PIN" \
  --manifest-sha256 "$MANIFEST_PIN" --release baseline
```

Inspection verifies all 36 archive members and 32 manifest files without
writing a runtime. It does not establish native host compatibility. To
explicitly stage a new private development fixture on the exact host:

```sh
FIXTURE="$HOME/rdc-runtime-fixture-linux-archive-qa"
mkdir -m 700 "$FIXTURE"

python3.14 -E -s -B "$KIT/stage_offline_archive.py" \
  --archive "$ARCHIVE" --archive-sha256 "$ARCHIVE_PIN" \
  --manifest-sha256 "$MANIFEST_PIN" --release baseline \
  --stage --fixture-root "$FIXTURE"
```

Use absolute, non-symlink paths. Invalid archive or manifest pins fail
before fixture mutation. The intake creates a private copy of the verified
archive members and delegates to the existing reviewed offline stager.
The stage receipt is mode 0600. Reentry is refused and any failed or
interrupted attempt must be retained for original-operation recovery rather
than replayed or overwritten.

Native qualification covered ten archive intake contract methods, exact
installed versions, pip check, v2 imports, invalid pin rejection, and
receipt preservation. It did not repeat stdio MCP, rollback, physical
peer, or production lifecycle qualification. Prior native Debian archive
and lifecycle evidence remains separate. This kit is not a signed Linux
installer, does not bundle the interpreter, and provides no release
or installation authority.
