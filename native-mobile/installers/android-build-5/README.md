# RDC Mobile for Android 0.1.4, build 5

TOC Ministries signed both release candidates. They share the application ID `org.tocministries.rdc.mobile` and version code 5. Choose one package for Android 8.0 (API 26) or later.

| Download | When to use it |
| --- | --- |
| [Primary APK](RDC-Mobile-Android-5.apk) | ARM64 or x86_64 devices using the Rust status library |
| [Java APK](RDC-Mobile-Android-5-java.apk) | Devices that need the Java implementation without a bundled native library |

Both packages passed signature and alignment checks. Physical Android testing and audible playback remain deferred. These files are release candidates for direct installation.

## Check the download

Compare the SHA-256 of the APK with the corresponding entry in [SHA256SUMS](SHA256SUMS) or the [manifest](manifest.json). With Android SDK Build Tools, run the following command for the primary APK. Substitute the Java filename if you chose that variant.

```sh
apksigner verify --verbose --print-certs RDC-Mobile-Android-5.apk
```

The signer certificate SHA-256 should match the [TOC Ministries public certificate](TOC-Ministries-Android.der).

```text
8dcb7e45c95e20b2f124e31fdb0188de48bee6b18dd8905ac24d9c54b339682e
```

## Install or change versions

Open the verified APK on the intended device and follow Android's installation prompts. Both variants occupy the same app slot. The older development APKs used a different signer, so Android may refuse an in-place update. Preserve your data and review migration options before removing any existing installation.

See [native build instructions](../../README.md) and [Android speech behavior](../../android/SPEECH.md).
