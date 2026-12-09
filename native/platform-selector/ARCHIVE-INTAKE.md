# Direct offline archive intake kit

The installation kit provides one read-only archive review command and one
explicit native development staging command. Manual tar extraction is no
longer required. The existing exact-host validator and offline stager remain
the authority for fixture staging, and their reviewed bytes are pinned by
the intake script.

This development kit is for the exact previously observed Apple Silicon
host, macOS 26.6.2 and standard native CPython 3.14.7. The script also supports
the existing manifest schema for reviewed Linux and Intel archives using
these exact wrapper versions; this new intake path has only been exercised
natively on the Apple Silicon host. It does not bundle Python or install
a production worker.

Obtain the outer kit digest, original archive digest, manifest digest and
script digests from an independently reviewed engineering receipt. Hashes
supplied next to an untrusted download do not establish publisher trust.
Review the kit before unpacking it to a private local directory. Keep the
three Python scripts together. Use a clean native interpreter and absolute,
non-symlink paths. The following example assumes the reviewed kit has been
unpacked into a private local directory and the shell is in that directory.

```sh
KIT="$PWD"
ARCHIVE="$KIT/RDC-macOS-ARM64-Offline-Core-V2-Atomic-Receipt-20261206.tar.gz"
ARCHIVE_PIN=4fcb671ce30b0c19644c50cb0730a4d2d3c88ffb45f6048089e0f9a092a15c3b
MANIFEST_PIN=1cb258bb321a3b963b832f64b07d3b8bd88a03fcfe6eb67a7477dff1c04d0043

python3.14 -E -s -B "$KIT/stage_offline_archive.py" \
  --archive "$ARCHIVE" --archive-sha256 "$ARCHIVE_PIN" \
  --manifest-sha256 "$MANIFEST_PIN" --release baseline
```

Inspection verifies all original archive files, including unselected
release payloads, but does not claim native host verification or install
authority. For actual private staging, first create an unused, owner-private
fixture directory on a local filesystem; use the matching existing Python
and never run as root.

```sh
FIXTURE="$HOME/rdc-runtime-fixture-archive-qa"
mkdir -m 700 "$FIXTURE"

python3.14 -E -s -B "$KIT/stage_offline_archive.py" \
  --archive "$ARCHIVE" --archive-sha256 "$ARCHIVE_PIN" \
  --manifest-sha256 "$MANIFEST_PIN" --release baseline \
  --stage --fixture-root "$FIXTURE"
```

The stager verifies the actual host before writing, checks an independent
archive and manifest pin, bounds compressed and expanded bytes, rejects
nonregular members, unsafe names and duplicates, and verifies every
manifest payload plus both reviewed wrapper hashes. It copies only verified
bytes into `archive-input-baseline/bundle` and stages a new private
`baseline` runtime. The receipt must match the chosen release and be
mode 0600. The original archive is unchanged.

A failed or interrupted attempt may leave the intake, logs and partial
fixture. Preserve them and recover the original operation; never overwrite
or automatically repeat the attempt. The archive entry point refuses
reentry when either the input or release directory already exists. No
claim of power-loss durability, concurrent hostile filesystem safety,
uninstall, publisher trust, service registration, pairing, native peer
control, or final Core release is made.

Fresh native qualification: 37 archive members and 33 manifest payloads
verified, 30 runtime distributions installed offline, exact runtime versions
and v2 imports checked, invalid pin rejected before fixture mutation, and
duplicate staging rejected with the original receipt preserved. The kit is
a development-only wrapper around the earlier byte-identical archive.

The separately sealed [Linux x64 intake kit](LINUX-ARCHIVE-INTAKE.md)
now passes its own native staging gate with the narrowly corrected PAX path
reader. This original ARM64 kit remains unchanged; the corrected reader
was separately checked against its exact archive in read-only mode.

The prepared [Intel intake kit](INTEL-ARCHIVE-INTAKE.md) preserves the pending
atomic-receipt archive and provides portable inspection of both release choices.
Native Intel QA remains pending and requires directed admission. No native
execution or new lifecycle claim is made from the portable checks.
