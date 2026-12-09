# Target-specific package size and speed optimization

Development scope only; no production installation authority or publisher signing.

## Windows x64 compact transport

Schema 2 is distinct from the historical V1 archive and verifier. The pinned
historical package is preserved. The compact central projector excludes only
optional HTML manual content (629 entries); root Python license, documentation
license and copyright are preserved. Exact retained runtime file bytes are
checked against the original 2,208-member runtime. The embedded ensurepip
wheel is independently matched against the duplicate transport wheel and
exact lock; reconstruction restores all 32 locked distributions.

The default compact fast profile stores already compressed inner ZIP/wheel
members instead of recompressing them. Explicit --minimum-size selects
outer DEFLATE. Exact source comparison validates the reconstructed wheelhouse.

Local iMac measurements, three repetitions per profile:

| Profile | Archive bytes | Median outer encode ms | Median outer decode ms |
|---|---:|---:|---:|
| Historical selected archive | 54115141 | not measured | 164.676 |
| Compact fast | 39347972 | 20.676 | 26.285 |
| Compact DEFLATE | 38988045 | 2934.769 | 117.787 |

The fast archive is 27.29% smaller than the historical selected
archive; its 359,927-byte premium over compact
DEFLATE avoids repeated compression. These are local outer-archive CPU
and byte-size results, not native Windows end-to-end installation timings.

## POSIX target projection

The original level-9 gzip default stays intact for existing deterministic
package contracts. New explicit --compression-level 1 through 9 applies only
to central target projection; the missing-only request path does not accept it.
The same exact tar content and manifest are independently verified at every
level. Existing archives and archive pins are unchanged.

Benchmarks against three actual previously qualified tar.gz inputs show
the level-1 versus level-9 tradeoff below. Identical decompressed tar bytes
were verified in all repetitions.

| Target | Extra bytes level 1 | Level 9 encode ms | Level 1 encode ms |
|---|---:|---:|---:|
| macos-arm64 | 8756 | 865.340 | 349.612 |
| macos-intel | 10431 | 1146.799 | 1123.606 |
| linux-x64 | 11497 | 1124.948 | 933.367 |

A fresh real ARM64 single-release projection additionally confirmed
byte-identical decompressed tar data, same manifest SHA-256, 35 archive
members, and no catalogue. Level 9: 10,030,014 bytes.
Level 1: 10,039,192 bytes.

## Release boundary

Windows compact V2 has passed central exact-source verification only. It
requires a distinct signed descriptor/native verifier and a qualified
native Windows staging and runtime-health test before deployment.
The historical V1 verifier and stager remain unchanged; no implicit
fallback or authority escalation is introduced. Intel and Linux
compression measurements were run on the iMac, not their native endpoints.
Existing target-only downloads, hash verification, cache reuse, and
installation approval boundaries remain unchanged.
