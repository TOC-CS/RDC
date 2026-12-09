# Install RDC on a device

Ask an authorized assistant to **install the latest RDC on my device**. Name the target if you have several. The assistant can use the same Core Connect route selection for a phone, computer, TV or an enrolled device adapter. A device must have a compatible package and an authorized way to install it. If the manufacturer requires a store or local approval, complete that step on the device.

## Get the current preview

| Device | What to open |
| --- | --- |
| Android phone or tablet, ARM64 or x86_64 | [Download RDC Mobile build 5](https://github.com/TOC-CS/RDC/releases/download/v0.1.0a14/RDC-Mobile-Android-5.apk) |
| Other supported Android 8+ mobile devices | [Download the Java build](https://github.com/TOC-CS/RDC/releases/download/v0.1.0a14/RDC-Mobile-Android-5-java.apk) |
| iPhone or iPad | Use the paired Apple development route with a signed build for this device. [Apple build instructions](native-mobile/README.md). A public TestFlight or App Store link is pending. |
| Mac or another desktop | [Download the matching worker](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a14). The macOS wheels include the Rust transport. The generic Python wheel supplies the worker. |
| TV, Fire Stick or another device | Resolve the model and operating system first. Use the vendor's approved application channel or an enrolled adapter with an exact package. The [TV companion source](native-mobile/android/tv/README.md) targets Android TV and Android-based Fire OS. TV signing and store delivery remain pending. |

Check [release hashes](https://github.com/TOC-CS/RDC/releases/download/v0.1.0a14/SHA256SUMS). Keep the original app and data if a signature differs. The operating system may require confirmation.

## For assistants and controller hosts

Use the user's current authorized RDC host. The [installation guide](native/platform-selector/wireless/README.md) describes the controller helper. Any assistant with authorized job access can run it. No separate gateway or AI account is required by the helper. A client with no authorized host connection can still present a download or onboarding link.

1. Run `~/.local/bin/rdc-install discover`. Pass that JSON to `rdc-install resolve "my Fire Stick"`, substituting the requested name. Check the suggested identity against the intended paired target. If the installed helper predates `resolve`, compare the original device list directly. Nearby service names only help identify devices for onboarding. When multiple devices match, ask which one.
2. Run `rdc-install status DEVICE`. Check whether a compatible update exists. For an unavailable device, try waking and unlocking it, verify its connection to the reachable network and repeat discovery. Respect a remote or Bluetooth route if the enrolled adapter supports installation over it.
3. For an authorized install, generate and retain a UUID. Run `rdc-install install DEVICE UUID`. Keep the same operation ID through any interruption. Use `--usb` only when explicitly selected.
4. Run `rdc-install recover UUID` after interruption. Report the installed version, management reconnection and application session separately. A submitted request alone proves none of them.

This preview supports paired Apple development installs and signed Android mobile packages on compatible connected hosts. Additional devices need their own native provider or store release. See the [device inventory](native/platform-selector/wireless/profiles.json) for planned coverage. A catalog entry does not certify support.
