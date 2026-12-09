# Mobile installation for RDC development

For Android 0.1.4, open `native-mobile/installers/android-build-5/README.md` in the matching source release. It lists both signed packages and their checksums. The older development APK uses a different signer.

## Choose a package

Use the [companion source and build guide](https://github.com/TOC-CS/RDC/tree/main/native-mobile) for the matching release. Install the signed Android build 5 variant appropriate for the device. Verify its checksum and signer first. Keep an existing installation and its data intact if the signer differs. Apple targets require the owner's current provisioning and signing. A local plugin install supplies guidance only. Never collect signing material in chat.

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
