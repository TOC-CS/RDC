# RDC installer platform planner

Development-only standalone Rust selector for possible installer targets.
It never installs, downloads, starts, upgrades, or authorizes software.
It does not detect the host: the caller supplies observations. Every result
contains mode planning_only and install_authorized false.

The 32 entries in planned-targets.json are initial planning assumptions, not
qualified OS or CPU support claims. Some explicitly cover end-of-support
systems; these require separate secure local/offline legacy qualification.
Minimum OS, ABI and resource bounds remain subject to actual dependency and
hardware testing. The Lite/Compatibility names do not prove a runnable build.

Host version uses numeric components; Windows uses OS major/minor/build,
Linux uses kernel version separately from libc version. Bits means OS
bitness and must match the native CPU architecture for this initial planner.
Mixed-architecture OSes, translation and emulation are not yet supported.
The planner never guesses missing ABI versions or substitutes architecture.

Input JSON is an object containing host and manifest. Example:

```json
{"host":{"os":"macos","arch":"x86_64","version":[10,13,6],"bits":64,"abi":"darwin","abi_version":null,"ram_mib":2048,"disk_mib":1024},"manifest":{"schema":1,"targets":[]}}
```

Insert the contents of planned-targets.json as manifest. Build using:

```sh
cargo build --locked --offline --release --manifest-path native/platform-selector/Cargo.toml
```

Read the request from standard input. Invalid input returns a nonzero exit
code. A valid request with no matching planned target is not an error.
The JSON CLI normalizes input using serde_json; it is not a signed release
manifest validator. A separate authenticated artifact catalog, real OS
probes, signature/hash checks, capability and security gates, rollback,
and actual installation tests are mandatory before any installation.

This crate deliberately has no installation or update side effects. Its
cross-target checks establish source portability only, not actual runnable
installers or native feature parity.

## Native macOS host observation

On macOS, the planning CLI can obtain read-only host facts and use its
embedded planned target matrix:

```sh
rdc-platform-selector --plan-macos /existing/local/install/directory
```

The directory must already exist, be accessible, and resolve to a local
disk device. The probe uses fixed macOS system utilities, distinguishes
native CPU architecture from a translated Intel process, reads the
actual OS product version, RAM and available disk, and rejects ambiguous
CPU/OS facts or unexpected probe errors. Older Intel hosts may lack the
Apple silicon and translation-specific sysctl keys. Matching missing-key
diagnostics are accepted for those optional probes.

The result contains the observed host and the same planning-only
selection, with install_authorized false. It does not create directories,
select released packages, change permissions or install anything. The
original stdin JSON interface is unchanged. Other OSes still use the
caller-supplied observation interface until their native probes are
qualified. A simulated translated-process test is not evidence of actual
Rosetta execution.

## Read-only candidate catalog review

See [ARTIFACT-CATALOG.md](ARTIFACT-CATALOG.md) for the pinned catalog,
exact file inventory and receipt identity review. It never authorizes
installation. Actual release signatures and package qualification remain
separate requirements.

## Detached candidate signature review

See [SIGNED-REVIEW.md](SIGNED-REVIEW.md) for the optional development-only
Ed25519 wrapper and independently pinned selector/key review. It does not
authorize installation or establish publisher identity.

## Shared installation lifecycle fixture

See [SHARED-LIFECYCLE-FIXTURE.md](SHARED-LIFECYCLE-FIXTURE.md) for the pure
Rust metadata transition and disposable durable ownership/recovery harness.
This development gate never installs or activates an actual release.

## Automotive and EV setup

See [AUTOMOTIVE-SETUP.md](AUTOMOTIVE-SETUP.md) for the unified DEV-15
profiles, provider-neutral MCP command mapping, vehicle/console selection
and separate OEM/diagnostic authorization and qualification boundaries.

## Aerial cinematography and production setup

See [AERIAL-PRODUCTION-SETUP.md](AERIAL-PRODUCTION-SETUP.md) for DEV-16,
existing camera/production family extensions, qualified SDK/driver selection
requirements and Session 1's separate flight-policy and execution boundary.

## Download and installation advisory

See [DOWNLOAD-ADVICE.md](DOWNLOAD-ADVICE.md) for the internal read-only
platform and target-device recommendation, current package QA routes and
production download hold. The existing selector/review contracts are unchanged.
