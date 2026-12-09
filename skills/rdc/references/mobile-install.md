# Install or update RDC on a phone or tablet

Use this procedure with any authorized assistant. For “install the latest RDC on my phone,” start with the native companion.

1. Resolve the intended device from the request and authorized device list. If “my phone” is ambiguous, ask which one. Preserve exclusions. Never substitute another reachable device.
2. Check the connected RDC tools and the selected device’s current network route. A saved pairing alone cannot confirm reachability. Look for a supported paired wireless installer or a verified native download. Use USB only when the owner explicitly selects it.
3. If neither wireless option is available, name the missing route, tool or signed build. For a paired phone with no active route, check the network connection and retry discovery on that phone. Offer the web companion separately if useful.
4. Resolve the latest compatible release in the selected channel. Verify the package against its trusted release record before delivery. Use the available authorized route and leave native approval prompts to the owner. If a request times out, recover its original operation and check device state before attempting another install.
5. Report discovery, delivery, native installation, installed version and reconnection separately. Read the actual app identity, version and build from the same device and compare them with the selected release. Confirm a fresh connection to that device. Mark missing observations unverified. A link, successful transfer or general gateway status cannot confirm completion.

If discovery finds a pairing but no route and no install was submitted, a useful update is “RDC recognizes your phone, but I can’t reach it over the network yet. Please check its Wi-Fi connection so I can retry. No installation has started.”

## Choose a package

For Android, the [build 5 catalogue](https://github.com/TOC-CS/RDC/tree/main/native-mobile/installers/android-build-5) lists two signed variants. Check the matching release before treating either as current. The older development APK uses a different signer.

For iPhone and iPad, use an eligible signed distribution or a provisioned build for that device through a supported network route. The public source alone supplies no installable Apple app. Share a download only when its distribution method supports the selected device.

Use the [companion source and build guide](https://github.com/TOC-CS/RDC/tree/main/native-mobile) for the matching release. For Android, select a compatible variant and verify its checksum and signer first. Keep an existing installation and its data intact if the signer differs. Apple targets require the owner's current provisioning and signing. A local plugin install supplies guidance only. Never collect signing material in chat.

## Native controls and password prompts

The companion does not install a control service. Host-side Appium requires
UiAutomator2 for Android or signed/provisioned WDA/XCUITest for iOS. Use an
owner-configured exact-device profile, loopback service and fresh observed
control handles. Check current catalog support before invoking tools.

Distinguish the prompt actually displayed. During this qualification,
an XCTest authentication sheet appeared inside the Mac iPhone Mirroring
window with a regular secure text field: it requested the Mac login password,
entered directly by the owner and submitted with Return. That observation
does not identify every future prompt. Read its title/message before giving
password guidance. A physical iPhone unlock prompt uses that device's own
authentication. Never request either password in chat or move/change the
screen while the owner is authenticating. Resume only after their handoff.
