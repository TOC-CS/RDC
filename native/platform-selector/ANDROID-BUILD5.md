# Android build 5 package selection

Use the reviewed `native-mobile/installers/android-build-5/manifest.json` from the public RDC release. Preserve its original bytes when copying it. Build 5 is the RDC Mobile release candidate. The separate MobileLab routes continue to select development fixtures.

1. On the catalogue host, pass the original manifest bytes to `android_build5.entries`. Append the returned rows to the existing mobile catalogue once. Keep the existing independent catalogue digest checks.
2. On the installer side, use `android_build5.request(arch, api, variant=None)` with the selected device's reported Android ABI and API level. The minimum is API 26. ARM64 and x86_64 default to Rust. The Java alternative covers all four known ABIs. Pass `"java"` to select it explicitly. Unknown targets and incompatible choices fail before transfer.
3. Use the existing `unified_selected_handoff.select` and `verify` operations. Deliver only the selected APK. The selector checks the reviewed archive identity, exact byte count and digest. The installer still owns authenticated delivery, native package validation and user-approved installation.
4. After the operating system reports the installed package, pass its package name, integer version code, version name and lowercase SHA-256 signer digest to `matches_release`. Both variants share this metadata. Keep the verified archive digest to identify the selected variant. Record transport, installation and reconnection evidence separately. Missing observations cannot establish a successful update.

For an offline check, run `python3 check_android_build5.py /path/to/android-build-5` from this directory. The check reads the real packages and their public certificate. It opens no network connection and installs nothing. For a future release, review the new package identities and add an explicit versioned route.
