# Windows x64 full-runtime offline qualification payload

## Completed scope
Assembled RDC-Windows-x64-Full-Runtime-Offline-Qualification-20261206.zip,
54,601,395 bytes, 42 exact archived members. All files were read back from the
finished ZIP and compared with the manifest. Archive SHA256:
5478f9372e6e93a579a31c20274dbb82f0ed6295cf9b0504f88dd075159a8890.
Manifest SHA256:
2e8e8a451331f061cd6c072147509a9dde62bcca2f1bf6aa3f56a14d267e9dc8.

The package contains the unchanged official standard CPython 3.14.10 x64 runtime
ZIP, the existing 31-wheel RDC core+v2 dependency closure, its exact hash lock,
the read-only Windows host probe, existing planner targets and provenance.
The RDC runtime source remains e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3.
The separate integrated desktop candidate remains held by its relay import gate.

## Provenance and validation
The official Python install-manager index was acquired over HTTPS and pinned:
https://www.python.org/ftp/python/index-windows.json
SHA256 da13c723601f95eeb8e96f5fbcf7814e800caa0510d5a7a71d088329faa607f9.
The exact selected entry points to:
https://www.python.org/ftp/python/3.14.10/python-3.14.10-amd64.zip
Runtime ZIP 32,987,388 bytes; SHA256
cc28026a650970cc1570bb127312f1f9634eb67abfe157ae6ca1acbbc627d091.

Runtime ZIP checks covered 2,208 entries, CRC, path traversal, case collisions,
symlink exclusion, extraction-size bounds, required interpreter/venv/ensurepip
components and preserved license. Of 45 PE components, 41 require AMD64. Four
exact original pip/distlib launcher-template paths require their shipped x86
or ARM64 machine values; they are data templates in an x64 interpreter package.

The initial inspection rejected those four template architectures. The downloaded
archive and original failed job were retained. Inspection of the bundled distlib
selector established their role. A revised inspector classified only those exact
four paths and retained AMD64 checks for every other PE component. No archive was
changed or downloaded again, and no Windows binary was executed.

The original QA kit and all of its member hashes were reverified. Its 31 runtime
wheels were revalidated against Python 3.14.10 using the existing synthetic Windows
target marker facts and exact dependency-closure checker. The standard runtime
bundles pip 26.2.2, so this payload uses that exact ensurepip wheel and hash:
fd7f4dfa8190e014013b9f08f3e973f4e4c26ffd179a204895533a7254813a70.
The previous pip 26.2.1 kit is preserved. The new flat payload lock verifies
32 distributions in total, including pip, with core+v2 feature scope.

## Independent review correction
The independent review identified two AMD64 pip launcher templates that were
described as x64 runtime components. Their roles are now labeled consistently
with the other four pip templates. All six pip launcher templates are identified;
the four non-x64 resource count and every machine check remain unchanged.
Only the packaged inspection JSON and its enclosing manifest changed. All
interpreter, wheel, lock, probe, planner and README bytes remain identical.
The original archive is retained with SHA256
1f40d1f0fabd0ffdaadbb97baa13aeeb45088bd2b537ea019d98784f87e7fb85.
The final archive is under the reviewed/ checkpoint subdirectory.

## Original operation records
- Acquire/initial inspection: 7e8b1a66-499d-4ae0-92ea-3852e5dd0376,
  completed exit 1 after download due to the template-role assumption.
- Corrected read-only inspection: 74fb7586-1334-4f99-b439-ae56d2e2cc89,
  completed exit 0 against the same pinned runtime ZIP.
- Assembly script staging: 886873b7-1225-4d11-89e9-fe025263cf79, exit 0.
  A truncated tool response was recovered through its original request record;
  the staging mutation was not repeated.
- Full payload assembly: 36e88482-1b9b-4c66-bf1f-43b7256ee347, exit 0.
- Independent read-only review: ae7b4e56-ffc5-4a07-9e2a-7625e01a27e8.
- First correction submission: 19d5836f-7554-4372-bc3d-8769fda00372,
  exit 2 at build-lane admission while Session 1's original build was active;
  correction script did not execute. That original Session 1 build completed.
- Separate correction assembly: 81409b56-839c-47d9-964d-655b3961afa5,
  rebuilt only the descriptive evidence and enclosing archive.
- Correction recipe SHA256:
  10ee07626f6a451d265f151fc7df5919795bf9ba59e55fc661585a7b3092f6cb.
- Assembly script SHA256:
  3026d6a5033155fcf9b45f3d9637a76d8d29cd1b088609a5c69f3beaa813c0fa.

## Remaining gates
No native Windows interpreter, Win32 API, extension import, installer, publisher
signature or runtime lifecycle test has been executed. The closure uses synthetic
Windows 10.0.19045 marker facts, not an observed Windows machine. The 32 host/76
device planning records and all production/install flags remain unchanged.

Next: an actual authorized x64 Windows host; publisher-signature checks; exact
host/ABI observation and dependency-marker revalidation; private non-admin staging
at permanent paths; native imports and MCP tool contracts; original job/result
recovery; upgrade/rollback/uninstall; ACL, reparse-point and inherited-elevation
checks; finally a signed native installer. ARM64, x86, emulation, legacy Windows,
actual hardware adapters and the final integrated desktop runtime need their own
qualification. This is a prepared development payload with no release authority.

Official extraction/venv references:
https://docs.python.org/3.14/using/windows.html#offline-installs
https://docs.python.org/3.14/library/venv.html#how-venvs-work
https://github.com/mhammond/pywin32#installing-via-pip

The existing single RDC runtime, optional single gateway and EQUIP package
contract are preserved. No new paid inference, toolchain, service, credential,
permission or production state change was made.

## Shared verified archive
Private qualification record retained by the maintainer.

Shared SHA256SUMS: 3f2a9d0ac3a6768e7dda24e7200c5faf3f43decf5f2ef8f1f32ee107068b66ab

## Portable QA driver checkpoint

The internal `windows_offline_qa.py` verifies the exact pinned original ZIP,
42 outer members, 2,208 nested interpreter members and 32 locked distributions.
It provides a native-only isolated staging procedure after independent publisher
and ACL review, requiring a non-elevated native Windows x64 session and the exact
reviewed interpreter. It refuses non-Windows staging. Thirteen synthetic driver
tests and 53 related Python tests passed on ARM64 macOS. No Windows executable,
Win32 API, native installation or publisher signature was verified by this gate.
Preserve the original archive and the sealed QA driver checkpoint; defer native
Windows work and broader platform expansion until the current Core milestone
is fully qualified under the owner's directive. The acknowledgment flag is not
a trust or ACL verifier. No production download or installation authority.
