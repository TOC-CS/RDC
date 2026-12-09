# Core Connect installation on an authorized controller

Use [Install RDC](../../../INSTALL.md) for the user-facing steps. This source component is installed separately from the alpha 14 worker wheels. The same command works for any assistant permitted to submit jobs to that controller.

The controller passes exact paired device observations to the Connect Core route directory. Core selects a usable network, existing gateway or Bluetooth adapter route. USB requires explicit selection. The host checks the device and package again before invoking the native installer. The controller records the operation UUID first. After the attempt it opens fresh management requests and verifies the target, package, version and build. Recovery reads only. A running RDC application session needs separate evidence. The retry loop is bounded. Keep the original receipt when verification times out.

## Match a request to a device

When the user says “install RDC on my Fire Stick,” pass the target phrase and the existing discovery JSON to `resolve`. If discovery has already run, reuse its output. To start from a fresh inventory, run

```sh
rdc-install discover | rdc-install resolve "my Fire Stick"
```

`resolve` reads standard input and never contacts a device. It matches full names and reported device families, with common aliases such as TV and Firestick. Keep room names and model details in the request. Opaque model codes may require the user to identify the device.

| Result | Next step |
| --- | --- |
| `candidate` | Check that the suggested identity matches the intended device. Use its exact ID for the existing status and installation steps. |
| `ambiguous` | Ask which device the user means. Keep offline matches in the choice. |
| `no_match` | Check the original inventory for an unfamiliar model name or an onboarding requirement. |

Multiple transports for one ID count once. Nearby advertisements remain onboarding hints. A match establishes neither pairing nor reachability. Recheck the current route and compatible package before installation. Keep the original operation ID when recovering a pending update.

For direct device actions without target installation, see [Read live storage](../../../docs/DIRECT-DEVICE.md).

## Build

Run from the repository root with Rust 1.89 or later and Python 3.11 or later. Use the organization's existing build admission and dependency review process. The example installs for one Unix account.

```sh
set -eu
export CARGO_BUILD_JOBS=1
export CARGO_TARGET_DIR="$PWD/target-install"
w=native/platform-selector/wireless
cargo build --locked --release --manifest-path native/connect-core/Cargo.toml --bin rdc-core-route
cargo build --locked --release --manifest-path "$w/Cargo.toml"
RDC_BIN="$CARGO_TARGET_DIR/release" python3 -m unittest discover -s "$w"
d="$HOME/.local/share/rdc/installer/bin"
mkdir -p "$d" "$HOME/.local/bin"
cp "$CARGO_TARGET_DIR/release/rdc-core-route" "$CARGO_TARGET_DIR/release/rdc-install-verify" "$w/installer.py" "$w/nearby.py" "$w/profiles.json" "$d/"
chmod 700 "$d/installer.py"
ln -s "$d/installer.py" "$HOME/.local/bin/rdc-install"
"$HOME/.local/bin/rdc-install" discover
```

Keep the directory private to the controller owner. The helper never starts a server. Local Bonjour names may repeat across interfaces. The operating system can report IP without identifying Wi-Fi versus Ethernet. A pairing record, Bluetooth visibility or an AirPlay announcement alone grants no installation rights.

For Apple development, place the reviewed signed RDCMobile.app and the independently approved main executable digest in approved-apple.sha256 under ~/.local/share/rdc/installer. The Mac must have Xcode, a trusted network pairing and a current provisioning profile covering the target. Never distribute the private profile or signing material. CoreDevice manages the final link and can change it. For strict wireless qualification keep external wired transports disconnected during the test and verify the observed route. Public Apple distribution needs a separate approved channel.

For Android, complete native Wireless debugging pairing on a supported device with the platform tools. The helper recognizes an already connected TLS service. It selects the signed build by ABI, verifies the pinned download digest and invokes the OS package manager with data preservation. Classic unencrypted network debugging is excluded. A wired connection requires explicit selection.

## Other devices

A controller can install a trusted native provider beside the helper as rdc-device-provider. The provider is local code installed and reviewed by the owner. Requests contain no shell commands, arbitrary URLs or credentials. Its three operations accept one JSON object on stdin and return JSON on stdout. Providers must enforce their own identity, authority, resource budget, transport continuity, package signature, version ordering and approval rules. Keep secrets in native storage.

* discover returns up to 64 entries with target, route, name, family, via, package, version, build, digest, state, paired and can_install. Use stable opaque identifiers, a reviewed SHA-256 digest, numeric build order and a current capability check. Supported route labels are network, gateway, bluetooth and usb. Report a management route only when the underlying transport is usable.
* status receives target, route and package. Return those identities, connected, installed, version, build and the verified installed digest. Unknown results must remain unresolved. A provider can handle a vendor store approval and use later status reads to resume.
* install receives those target fields plus the original operation UUID, version, build and digest. Use the existing authenticated Core peer or approved native installer. Bind the original to the exact operation and refuse replay. The controller independently requests status afterward.

The adapter contract is portable. Shipping a new platform still requires an actual provider, vendor-supported distribution and verification. Never treat the inventory or synthetic tests as installed-device evidence.
