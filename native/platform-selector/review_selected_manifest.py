"""Development-only signature review for a single selected manifest.

No central catalogue, signing key, network service or release authority.
The caller independently supplies the approved manifest and review-key pins.
"""
import hashlib
import hmac
import re

DOMAIN = b"RDC-SELECTED-MANIFEST-V1\x00"
HEX64 = re.compile(r"[0-9a-f]{64}")
MAX_MANIFEST = 524288


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def review_manifest(raw, pin, release, host, signature, public_key, trusted_key_sha256):
    """Check exact Ed25519-signed bytes and the existing selected manifest contract."""
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    from offline_payload_reuse import selected_manifest

    require(type(raw) is bytes and 0 < len(raw) <= MAX_MANIFEST,
            "invalid selected manifest size")
    require(type(pin) is str and HEX64.fullmatch(pin)
            and hmac.compare_digest(hashlib.sha256(raw).hexdigest(), pin),
            "independent selected manifest digest mismatch")
    require(type(signature) is bytes and len(signature) == 64
            and type(public_key) is bytes and len(public_key) == 32,
            "invalid detached signature or review key")
    require(type(trusted_key_sha256) is str and HEX64.fullmatch(trusted_key_sha256)
            and hmac.compare_digest(hashlib.sha256(public_key).hexdigest(), trusted_key_sha256),
            "independent review-key digest mismatch")
    try:
        Ed25519PublicKey.from_public_bytes(public_key).verify(signature, DOMAIN + raw)
    except (InvalidSignature, ValueError):
        raise ValueError("selected manifest signature rejected") from None
    selected_manifest(raw, pin, release, host)
    return {
        "scope": "signed_selected_manifest_development_review",
        "manifest_sha256": pin,
        "trusted_key_sha256": trusted_key_sha256,
        "signature_verified_under_pinned_key": True,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
    }


def load_review_inputs(signature_path, public_key_path, trusted_key_sha256):
    """All or none; no fallback from an explicitly requested signed review."""
    from stage_offline_runtime import read_regular
    values = (signature_path, public_key_path, trusted_key_sha256)
    if all(v is None for v in values):
        return None
    require(all(v is not None for v in values),
            "signature, public key and independent key pin are all required")
    return {
        "signature": read_regular(signature_path, 64),
        "public_key": read_regular(public_key_path, 32),
        "trusted_key_sha256": trusted_key_sha256,
    }
