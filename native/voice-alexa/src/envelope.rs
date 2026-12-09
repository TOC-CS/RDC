use serde::Deserialize;
use serde_json::value::RawValue;

const MAX_BODY_LEN: usize = 256 * 1024;

#[derive(Deserialize)]
struct Envelope<'a> {
    version: String,
    #[serde(borrow)]
    request: &'a RawValue,
}

pub(crate) fn request(body: &[u8]) -> Option<&[u8]> {
    if body.len() > MAX_BODY_LEN || !has_object_delimiters(body) {
        return None;
    }

    let envelope: Envelope<'_> = serde_json::from_slice(body).ok()?;
    if envelope.version != "1.0" {
        return None;
    }
    let raw_request = envelope.request.get().as_bytes();

    has_object_delimiters(raw_request).then_some(raw_request)
}

fn has_object_delimiters(bytes: &[u8]) -> bool {
    let mut non_whitespace = bytes
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace());

    non_whitespace.next() == Some(b'{') && non_whitespace.next_back() == Some(b'}')
}

#[cfg(test)]
mod tests {
    use super::{request, MAX_BODY_LEN};

    #[test]
    fn returns_request_verbatim() {
        let body = br#"{"version":"1.0","session":{"sessionId":"s"},"request":{"type":"IntentRequest","requestId":"r","locale":"en-US","intent":{"name":"StatusIntent","slots":{}}}}"#;
        let expected = br#"{"type":"IntentRequest","requestId":"r","locale":"en-US","intent":{"name":"StatusIntent","slots":{}}}"#;

        assert_eq!(request(body), Some(expected.as_slice()));
    }

    #[test]
    fn accepts_unknown_fields_and_preserves_request_formatting() {
        let body = br#"{
    "context": {"anything": [1, true, null]},
    "request":{ "z": 1e+09, "type": "IntentRequest", "nested": {"b": 2, "a": 1} },
    "future": "ignored",
    "version": "1.0"
}"#;
        let expected = br#"{ "z": 1e+09, "type": "IntentRequest", "nested": {"b": 2, "a": 1} }"#;

        assert_eq!(request(body), Some(expected.as_slice()));
    }

    #[test]
    fn rejects_malformed_and_trailing_input() {
        let invalid: &[&[u8]] = &[
            b"",
            b"\xff",
            br#"{"version":"1.0","request":{"x":}}"#,
            br#"{"version":"1.0","request":{}} {"trailing":true}"#,
        ];

        for &body in invalid {
            assert!(request(body).is_none(), "{body:?}");
        }
    }

    #[test]
    fn rejects_duplicate_version_or_request() {
        let invalid: &[&[u8]] = &[
            br#"{"version":"1.0","version":"1.0","request":{}}"#,
            br#"{"version":"1.0","request":{},"request":{}}"#,
        ];

        for &body in invalid {
            assert!(request(body).is_none(), "{body:?}");
        }
    }

    #[test]
    fn rejects_invalid_envelope_version_and_request_shapes() {
        let invalid: &[&[u8]] = &[
            br#"["1.0",{}]"#,
            br#"{"version":"2.0","request":{}}"#,
            br#"{"version":1.0,"request":{}}"#,
            br#"{"version":{"1.0":null},"request":{}}"#,
            br#"{"version":"1.0"}"#,
            br#"{"request":{}}"#,
            br#"{"version":"1.0","request":[]}"#,
            br#"{"version":"1.0","request":"{}"}"#,
            br#"{"version":"1.0","request":null}"#,
        ];

        for &body in invalid {
            assert!(request(body).is_none(), "{body:?}");
        }
    }

    #[test]
    fn enforces_length_bound() {
        const RAW_REQUEST: &[u8] = br#"{"type":"IntentRequest"}"#;

        let prefix = br#"{"version":"1.0","request":{"type":"IntentRequest"},"padding":""#;
        let suffix = br#""}"#;

        let mut body = Vec::with_capacity(MAX_BODY_LEN);
        body.extend_from_slice(prefix);
        body.resize(MAX_BODY_LEN - suffix.len(), b'a');
        body.extend_from_slice(suffix);

        assert_eq!(body.len(), MAX_BODY_LEN);
        assert_eq!(request(&body), Some(RAW_REQUEST));

        body.insert(MAX_BODY_LEN - suffix.len(), b'a');
        assert_eq!(body.len(), MAX_BODY_LEN + 1);
        assert!(request(&body).is_none());
    }
}
