# RDC download and installation advisory

## Status and intended experience

One primary **Download RDC** action should recommend the target platform before
any download, with **Other platforms and manual downloads** available for another
computer, mobile device, companion, legacy system or adapter. This development
component returns a read-only advisory; production installers, URLs and download
buttons must stay unavailable until an independently authenticated release
catalog and actual package qualification are integrated. Do not use the
planning catalog as a signed release manifest. No device pairing, permissions,
installation, service activation, browser fingerprinting or background download
is performed. The existing native selector and signed artifact review remain
separate and authoritative within their tested scope.

## Advisory input and output

`rdc-platform-selector --download-advice` reads at most 4096 bytes of JSON.
Use only normalized, coarse OS and architecture hints, or null when unavailable.
Do not collect raw user-agent strings, hardware identifiers or exact OS/ABI from
browser fingerprints. The downloading browser's architecture can be translated;
never use its hint to select a binary automatically. Unknown normalized browser
OS signals return manual platform choices. The target is independently chosen.

Example browser-based recommendation:

```json
{"browser":{"os":"macos","arch":"x86_64"},"target":{"kind":"this_device"}}
```

This returns all planned macOS targets, including both native CPU families; the
x86_64 hint is advisory, and local native preflight is still required. Manual
selection can independently specify a target platform and architecture:

```json
{"browser":{"os":"macos","arch":"aarch64"},"target":{"kind":"platform","os":"windows","arch":"x86_64"}}
```

Use a null manual architecture to show all planned choices for that OS. Explicit
unsupported OS/architecture combinations return no planned target rather than
substituting an incompatible binary. Unknown manual IDs or malformed requests
fail closed. Use an explicit profile ID from the existing device planning
registry for a remote target, for example:

```json
{"browser":{"os":"windows","arch":"x86_64"},"target":{"kind":"device_profile","id":"android-tv-controller-adapter"}}
```

The response distinguishes adapter-only, native-install candidate, companion,
developer-test-only and restricted routes. The manual platform and family lists
are derived from the existing host and unified device plans, not another catalog.
Profile selection never enrolls hardware or approves control. A native peer needs
qualified RDC on that peer; an adapter-only device uses a qualified RDC host
and a supported authorized device interface. A companion/bridge needs its own
compatible component and independent downstream target enrollment. A restricted
or developer-test-only route cannot be made a production route by a browser hint.

All responses currently include `mode=download_planning_only`,
`production_download_available=false`, `download_url=null`,
`install_authorized=false`, and `pairing_authorized=false`. Display the platform
or route as a planning recommendation, not a compatible released download.
Only the existing authoritative local host/target observations can establish
actual OS/build, native CPU/bitness, ABI, dependencies, resources, model/firmware,
permitted distribution and compatibility. This CLI is an internal development
tool: embedded planning inputs must not be distributed as a public binary.
A future production service must use an appropriately reviewed public projection
and separately authenticated release catalog. Do not expose internal artifacts,
receipt IDs, private storage paths or test packages through the public UI.

## Current package qualification guide (engineering use only)

Use the existing `plans/unified-device-packaging-v1/installer-coverage-inventory.json`
as the sole coverage inventory, including exact archive filenames, hashes,
manifest digests and qualification scope. Do not infer publisher trust from a
checksum that accompanies a download. Obtain independently trusted pins before
extracting any archive, and inspect its members before extraction. The four
primary current baseline QA routes are:

| Candidate record ID | Exact tested/prepared scope | Recommended next engineering gate |
| --- | --- | --- |
| `arm64-offline-direct-archive-intake-kit` | macOS 26.6.2 ARM64, existing standard native CPython 3.14.7; direct verified archive staging with no manual tar extraction; original atomic receipt archive and earlier stdio/recovery evidence retained | Complete integrated runtime, bundled interpreter, publisher trust and actual production lifecycle |
| `intel-offline-core` | macOS Monterey 12.7.6 x86_64, existing native CPython 3.14.10; isolated core-only development staging and prior rollback | Refreshed `intel-offline-direct-archive-intake-kit` is prepared and portable-verified; native Intel QA remains pending; prior atomic-receipt input retained; complete integrated runtime and publisher/lifecycle gates |
| `linux-x64-offline-direct-archive-intake-kit` | Ubuntu 26.04 x86_64, glibc 2.43, CPython 3.14.4; direct offline staging, 31 locked distributions including pinned pip; original archive and prior Debian evidence preserved | Final integrated runtime, publisher trust and production lifecycle; no system install |
| `windows-x64-full-runtime-qualification` | Standard CPython 3.14.10 x64 offline payload and dependency closure; no real Windows execution yet | Verify publisher signatures and actual OS/ABI/marker observations on authorized Windows, then qualify native installation and recovery |

On the exact previously tested POSIX host, use the existing reviewed package
README and independently verified archive/manifest digests. Stage only in a new
owner-private local `rdc-runtime-fixture-*` directory with absolute nonsymlink
ancestors. Use the matching native standard CPython interpreter, a new release
subdirectory named for the selected release ID, and the extracted stager:

```sh
/path/to/matching/python -B /absolute/bundle/stage_offline_runtime.py \
  --bundle /absolute/bundle \
  --manifest-sha256 INDEPENDENTLY_VERIFIED_PIN \
  --release baseline \
  --destination /absolute/rdc-runtime-fixture-example/baseline
```

Replace placeholders with verified local values. This rehearses isolated
staging; it must never modify an existing RDC installation. Do not move a staged
venv or activate services. ARM and Intel archives retain separate baseline and
native releases; Intel's archive is core-only. Linux baseline archive includes
pinned pip bootstrap; do not change system Python/pip or install the DEB globally.
Windows' full-runtime archive is an input for a native QA gate, not an approved
EXE/MSI; follow [WINDOWS-FULL-RUNTIME-QUALIFICATION.md](WINDOWS-FULL-RUNTIME-QUALIFICATION.md)
and verify publisher signatures before executing any bundled runtime.

The `linux-x64-integrated-desktop-held` archive remains blocked by the previously
observed relay/v2 import mismatch and must not be offered. Other artifact records
are historical, dependency-only, or reference-only as identified in the existing
coverage inventory. Mobile, legacy and all connected-device planning profiles
remain individually unqualified. Preserve manual/official-store routes only
when actually permitted and qualified; do not offer a generic appliance binary.
RDC and EQUIP continue to share one compatible installation and reference-aware
lifecycle. Final composition and release authorization remain Session 1-owned.

## Verification

Run `cargo test --locked --offline --test download_advice` and the existing
coverage inventory gate. Full Rust tests and Clippy remain required after source
changes. Tests verify every planned host/profile route and the real bounded CLI;
this does not qualify a browser UI, an installable package, or a production
release. See [ARTIFACT-CATALOG.md](ARTIFACT-CATALOG.md),
[MACOS-INSTALLER.md](MACOS-INSTALLER.md) and
[PORTABLE-HOST-AND-LINUX-BUNDLE.md](PORTABLE-HOST-AND-LINUX-BUNDLE.md).

## Explicit package-route advice

Device-profile responses now include device_profile.package_route. It is a
planning-only description of the installation location: selected native
host, profile-specific companion, qualified controller host, or qualified
external bridge. The output names planned host target references, planned
package formats, required observation names, target native installation
requirement and the next review action. These are not observed host facts,
qualified package availability or an executable command. All authority
flags remain false.

An empty host reference list returns requires_explicit_host_binding; never
use it to select a generic binary or the downloading browser's OS. Restricted
and developer-test-only routes return no production installation location,
formats or host references. The existing top-level requires_native_preflight
is the legacy advisory indicator; the nested route describes whether a
production-route installation-host qualification is required.

The [universal installation operational audit](UNIVERSAL-INSTALLATION-OPERATIONS.md)
documents the 40 eligible unresolved bindings and future delivery backlog.

## Target-only download boundary

The full catalogue and central selector stay on the distribution side.
See [target-only downloads](TARGET-ONLY-DOWNLOADS.md) for the verified
single-host, single-release archive projection. Do not bundle the central
selector, other releases or unrelated platform payloads with a device kit.
