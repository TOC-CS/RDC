# Use a device through the RDC plugin

Ask for the action and name the target, for example “Check storage on the engineering iPad.” A controller with an authorized native interface can read the device without opening or installing RDC Mobile there. The ChatGPT client can run on a different device. An ordinary chat connection does not identify or enroll the operating system hosting that chat.

## What each connection proves

| Observation | What it establishes |
| --- | --- |
| Plugin online | The assistant can reach the gateway. |
| Device listed | A directory, pairing or native profile knows a possible target. |
| Fresh capacity reading | That device answered the storage request through the reported interface. |
| Native screen action verified | The selected profile supports that action in its current session. |
| RDC Mobile shows gateway status | The app fetched relay status. This does not establish an inbound device session. |

For screen actions, use the authorized mobile profile and the corresponding native tools. For storage, use the following read-only helper through the existing controller job channel. Preserve the existing request ID on interruption. Device labels can overlap. Bind “this phone” only when the user or a verified interface identifies it.

```sh
~/.local/bin/rdc-device list
~/.local/bin/rdc-device storage DEVICE_ID
```

Core Connect selects a route for the same device. Already authorized wired diagnostics require explicit `--usb`. There is no install, pairing, arbitrary device command or second gateway in this path. Treat unavailable data as unknown. Total device bytes and data volume capacity may differ. The usage figure covers the data volume. It can differ from Settings.

## Controller setup

Build the controller tools from [the current wireless directory](../native/platform-selector/wireless/README.md) on the host. This addition postdates the alpha 14 archives. The host needs Python 3.11+, the current directory helper, the Rust route selector and the storage validator. From the repository root, after building those binaries, run

```sh
d="$HOME/.local/share/rdc/installer/bin"
install -m 700 native/platform-selector/wireless/device.py "$d/device.py"
install -m 700 target-install/release/rdc-storage "$d/rdc-storage"
ln -s "$d/device.py" "$HOME/.local/bin/rdc-device"
```

For profile matching, set RDC_DEVICE_CONFIG in the controller wrapper to the absolute path of that worker’s config.json. The helper locally compares each profile’s device identifier and platform. It returns matching profile names only. Check those names against the live plugin mobile list. An unknown storage transport can coexist with a configured screen profile. The two actions use different interfaces.

Apple diagnostics use the controller's existing trusted device service. Supply idevice_id and a reviewed pymobiledevice3 environment at ~/.local/share/uv/tools/pymobiledevice3/bin/python. Xcode supplies friendly names where available. Discovery and a live service session are separate. Automatic pairing stays off. Android uses an already authorized platform tools device and reports the data filesystem. Wireless Android selection requires an existing TLS service. These paths need no RDC process on the target.

An existing management integration may implement the optional local rdc-device-provider interface. Each enrolled discovery row supplies target, route, name, via, paired and can_read_storage. Permission to install apps is independent. For a storage request the provider must obtain a fresh reading and return the same target, route and request nonce with live and connected both true. Return available numeric total_bytes, data_capacity_bytes and free_bytes. Keep the provider responsible for identity verification and device authorization. Never return cached values as live. Adding a profile to a list does not provide an implementation.

## Current limits

The private ChatGPT integration can call this helper through its authorized job tool. There is no automatic mapping from a ChatGPT session to a physical phone. The reviewed iOS build 6 reads gateway status and offers a local terminal. Its direct developer mailbox is conditional on a debug build. The release app has no general inbound Core Connect command receiver. Neither this helper nor a gateway status check establishes unattended phone control.
