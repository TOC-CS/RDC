# Read-only installer candidate catalog

This development component reviews local candidate package directories.
It is not a release service, downloader, updater, installer, or signature
verifier. The original compatibility planner and host observations are
unchanged. No result authorizes executing a package.

## Trust boundary

Supply the expected SHA-256 digest of exact catalog bytes independently from
a trusted, controlled source. A checksum obtained from the same untrusted
catalog or generated after an unreviewed change cannot establish provenance.
The catalog is not a signed release manifest. Production requires an
authenticated release catalog, signature and key lifecycle, revocation and
rollback policy, and verified package identity, OS/architecture compatibility,
dependency availability, installation/repair/uninstall and runtime evidence.
A valid candidate review does not prove that the contents are a working
installer or that a qualification claim is true.

The built-in planning manifest remains a proposed target matrix, not a
published OS support guarantee. Library callers must trust their planning
manifest separately. The initial candidate review accepts only the exact
observed OS version (normalized numeric components) recorded in the candidate,
and an existing compatible target. No cross-architecture fallback. A
reference_only entry, including a host-specific existing installer, cannot be
selected.

## Schema 1

Top-level JSON contains schema (1) and entries (up to 64). Each entry contains
id, target_id, full source revision, status (review_candidate or
reference_only), tested_version, files (1 to 32), and receipt. Each file
specification contains name (flat safe basename), bytes, and sha256.
The selected directory is PACKAGES_ROOT/ENTRY_ID. It must contain exactly
the listed files and receipt, all regular files, without symlink entries.
Catalog and package paths must be absolute, without parent traversal or
symlink ancestors. File sizes and streamed SHA-256 digests are checked; the
receipt is read from the same verified bytes and must bind these fields:

```json
{
  "schema": 1,
  "scope": "artifact_identity_review",
  "candidate_id": "example-candidate",
  "target_id": "macos-x86-64-compat",
  "revision": "1234567890123456789012345678901234567890",
  "tested_version": [12, 7, 6],
  "files": [
    {"name": "payload.fixture", "bytes": 4,
     "sha256": "replace-with-the-actual-64-character-lowercase-sha256"}
  ]
}
```

This identity record binds the candidate to exact bytes; it does not
certify QA conclusions. Unknown/duplicate receipt keys or mismatched
revision, target, version or ordered file set are rejected.

## macOS CLI

```sh
rdc-platform-selector --review-macos /absolute/catalog.json TRUSTED_SHA256 /absolute/packages /existing/local/install/directory
```

A compatible, verified candidate reports
candidate_files_and_receipt_binding_verified, the count of checked files,
receipt_binding_verified true, qualification_verified false,
release_signature_verified false and install_authorized false.
No compatible candidate is an explicit successful review with entry null.
Invalid input, mismatched pins, wrong file inventory, changed bytes and
identity mismatches return a nonzero error. No files are created, extracted
or executed by the reviewer. It is for an owner-controlled static directory.
It cannot protect against an adversary concurrently replacing filesystem
paths and provides no time-of-use guarantee for a later installer. A future
installer must stage immutable verified bytes and enforce its own policy.
Other OSes can use the library with independently observed host facts, but
native Windows/Linux probes and actual packages remain separate tasks.

## Native component metadata preflight

Use the independent [native macOS metadata review](NATIVE-MACOS-REVIEW.md)
for pinned thin ARM64/Intel component intake. Its output does not establish
component role, publisher identity, native execution or release qualification.
