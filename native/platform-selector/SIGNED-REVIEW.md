# Signed candidate catalog review (development)

This optional Python 3.11+ review wrapper calls the already qualified Rust
platform selector. It uses the established cryptography Ed25519 implementation;
no custom cryptography, new product runtime requirement or installer side effect
is introduced. The ordinary planner and artifact-review CLI are unchanged.

The wrapper accepts an independently trusted SHA-256 pin of a raw 32-byte
Ed25519 public key, a raw 64-byte detached signature over the exact bytes
`RDC-CANDIDATE-CATALOG-V1\0` followed by the catalog bytes, and an independently
trusted SHA-256 pin of the native selector executable. It verifies the key and
signature, then passes the verified catalog digest into the existing
`--review-macos` Rust path. That path checks actual host observations, compatible
candidate selection, exact file inventory and artifact identity receipt.
The wrapper rejects invalid or contradictory child results.

The result distinguishes signature verification under the supplied pinned key
from publisher identity, release qualification and installation authorization.
The latter remain false. There is no automatic installation.

Example for a private development candidate review:

```sh
python3 review_signed_catalog.py \
  --selector /absolute/path/rdc-platform-selector \
  --selector-sha256 TRUSTED_SELECTOR_SHA256 \
  --catalog /absolute/path/catalog.json \
  --signature /absolute/path/signature.bin \
  --public-key /absolute/path/public-key.bin \
  --trusted-key-sha256 TRUSTED_PUBLIC_KEY_SHA256 \
  --packages-root /absolute/path/packages \
  --destination /existing/local/directory
```

The pins must be obtained separately from a trusted review record. A valid
signature under an arbitrary self-supplied key is not proof of TOC publisher
identity. The development fixture key is ephemeral; only its public key and
signature are retained. Production needs a separately approved release trust
root, key protection, revocation/rollback policy, immutable staged bytes,
package signatures and actual install/upgrade/recovery qualification. Review
only owner-controlled static directories: this point-in-time verifier does not
eliminate adversarial concurrent filesystem replacement.

The private engineering receipts bind the actual ARM64 and Intel candidate
wheel bytes to the earlier package audit and physical-host runtime evidence.
These are review candidates, not published or notarized installers. Existing
Mini installer and GUI remain reference-only. No legacy minimum OS claim is
established from a wheel tag or a verified catalog alone.
