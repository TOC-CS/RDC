# Offline runtime development installation package

Reuse the existing unified RDC compatibility catalog and independently
qualified runtime artifacts. The current development bundle is macOS arm64
26.6.2 / native CPython 3.14.7, core plus v2 transport. It contains the
e8261a7 baseline pure wheel, the 23a8783 native wheel, 29 shared dependencies
and two exact hash-pinned locks. It is not a signed production installer,
a bundled Python interpreter, a complete desktop/mobile/Connect release,
or a package for every version of macOS.

The bundle's independently reviewed manifest digest and outer archive digest
must be obtained from the engineering receipt, not trusted merely because
they appear beside downloaded files. Review the source and verify the archive
before extraction. Use the matching existing Python. The staging entry point
requires a new release directory under an existing owner-private
rdc-runtime-fixture-* directory. It verifies exact host and release,
regular local inputs, selected wheel/lock bytes, exact lock inventory,
package metadata, isolated venv, installed versions, pip check and startup.
It uses only offline binary wheels and rejects arbitrary lock syntax.
Never relocate a staged venv. No global installation, existing worker
adoption, service registration, pairing or production activation occurs.

The development rehearsal creates two separate runtime installations and
launches them sequentially against one persistent disposable worker state.
The existing fixture lifecycle registry chooses the baseline, then the
native candidate, then the original baseline. It verifies real local MCP
commands, original results, exact package identity, persistent fixture
device identity, configuration and owner-state preservation. The native
route remains explicitly opt-in. This is a version-switch rehearsal, not
proof of production migration, active-session upgrade, power-loss durability
or a production uninstaller.

The standardized Intel development archive is independently qualified on
macOS Monterey 12.7.6 / native CPython 3.14.10. It reuses the verified
baseline and native Intel wheels, 28 shared core dependencies and two
hash-pinned locks. Its actual fresh staging tests passed for both runtime
versions. The normalized staging entry point derives the requested core or
core+v2 scope from the verified RDC lock entry and only checks v2 imports
for the latter. The Intel archive is core-only: it does not package v2,
browser, desktop or other optional feature dependencies. Its previously
qualified real runtime rollback is preserved, not repeated. The original
ARM64 core+v2 archive is byte-identical to its prior reviewed artifact.

## macOS interpreter preflight qualification

The refreshed `RDC-macOS-ARM64-Offline-Core-V2-ABI-Preflight-20261206.tar.gz`
adds the current reviewed staging and validation wrappers while preserving the
original manifest and all 33 wheel/lock files. The original archive remains
available at its prior digest. Obtain the new archive digest from its independent
engineering receipt.

Before creating a release directory, the macOS stager now requires native
64-bit CPython and rejects free-threaded builds. It accepts ordinary CPython
with `Py_GIL_DISABLED` absent or zero. Native ARM64 and Intel observations,
including universal2 platform tags, retain the existing host record. The
build flag determines this ABI decision; enabling the GIL at runtime does not
change a free-threaded build's compatibility. See the
[official Python build-identification guidance](https://docs.python.org/3.14/howto/free-threading-python.html).

Twelve new regression methods reproduce seven expected failing cases against
the old implementation. All 26 related tests pass with the three-line guard.
The fresh native ARM64 gate invokes the extracted archive's entry point and
stages the baseline core+v2 payload with 30 exact runtime packages. All 49
installed RDC source files match the selected wheel. Local stdio MCP preserves
the 70-tool catalogue, five exercised schemas and protocol 2025-11-25, verifies
one command and its same-session retry, and recovers the original identity and
output after reopening the worker.

This fresh qualification covers the baseline on the exact ARM64 host above.
Unsupported interpreter observations and native Intel variants are simulated
unit-test cases. Prior actual Intel, native runtime, rollback and retention
receipts keep their separate revisions and scope. No production registry,
service, physical-device permission or release authority changes.

Remaining: production publisher trust, complete optional feature closure,
self-contained runtime/GUI installer, safe production adoption, real
uninstall and platform-qualified updates, final integrated release content,
Windows/Linux native host probes and installers, legacy runtimes, mobile
companions and independently qualified connected-device adapters. Preserve
all 32 host targets, 76 device profiles and 16 device families, shared package
identity, RDC Connect Core and MCP, standalone/EQUIP adoption and the single
optional VPS.

## Atomic staging receipt publication

The refreshed `RDC-macOS-ARM64-Offline-Core-V2-Atomic-Receipt-20261206.tar.gz`
retains the exact previous manifest, 33 wheel/lock payload files and validator.
Only the staging wrapper and package README changed. The wrapper writes and
syncs a unique private temporary file before atomic no-replace publication
of `stage-receipt.json`, removes its temporary name and syncs the containing
directory. A failed write or file sync cannot publish a partial final receipt.
An existing regular receipt or symlink is never overwritten. A process exit
may leave a temporary sibling; that sibling is not a completion record. If a
post-publication operation fails, preserve the full final receipt as uncertain
evidence and inspect the original operation; do not repeat installation or
replace the receipt. Power-loss durability and hostile concurrent filesystem
replacement are outside this fixture's qualified scope.

Fresh native macOS ARM64 baseline staging verified 30 runtime distributions,
31 selected pinned files, mode 0600 final receipt, no temporary residue, and
rejection of a second stage command targeting the same existing release.
Earlier stdio/recovery and native/rollback evidence remains separately scoped;
this archive does not newly qualify those behaviors. Intel/Linux receipt-wrapper
qualification, production installation and publisher verification remain open.

## Cross-host receipt-wrapper refresh

The refreshed Linux x64 archive and version 0.1.0~a8+dev20261206.3 Debian
data package retain the exact earlier manifest and all 32 locked wheel/lock
payload files. Fresh native Ubuntu 26.04 x86_64, glibc 2.43 and CPython
3.14.4 qualification ran as an unprivileged fixture, including eight receipt
regression methods against the extracted wrapper and a complete baseline
core+v2 stage (30 runtime distributions plus pinned pip 26.2.1). All 32
selected files matched, invalid pin was rejected before creation, the receipt
was mode 0600, and reentry was rejected with the original receipt unchanged.
The Debian data archive has only control metadata, no maintainer scripts.
No system installation, fresh stdio/rollback, or power-loss claim is made.

The refreshed Intel archive retains its exact earlier manifest and all 32
payload files; only README and reviewed stager/validator changed. It is
sealed in a shared QA packet awaiting Session 1/2-directed Intel verification.
The previously qualified Intel archive remains the evidence-bearing baseline.
Do not advertise the refreshed Intel artifact as qualified or expose either
development archive through the production download route.

## Direct archive intake kit

The [direct archive intake kit](ARCHIVE-INTAKE.md) verifies the original
archive and all payloads before creating a private staging fixture. The
exact ARM64 archive has passed native direct staging and reentry rejection.
This preserves the existing independent pins and atomic receipt contract;
no manual extraction, production install or service activation is needed.

Native Linux direct archive intake is now verified with the exact prior
Linux payload and reviewed path-only PAX correction. See the
[Linux kit guide](LINUX-ARCHIVE-INTAKE.md). The earlier ARM64 kit and
all original archives are retained unchanged.

The prepared [Intel direct intake kit](INTEL-ARCHIVE-INTAKE.md) verifies both
release selections in portable read-only mode. Its native-only driver awaits
directed qualification. Preserve the original Intel atomic-receipt QA packet
and do not promote this candidate before the actual native gate passes.
