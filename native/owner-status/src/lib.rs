//! Classify local tunnel diagnostics. No log text crosses back to the UI.
//! Only the official authenticated health check can establish success.
#[derive(Default)]
struct Diagnostic {
    tail: Vec<u8>,
    denial: i32,
}
impl Diagnostic {
    fn push(&mut self, bytes: &[u8]) -> i32 {
        const PATTERNS: &[(&[u8], i32)] = &[
            (b"401 unauthorized", 1),
            (b"invalid_api_key", 1),
            (b"api key has been invalidated", 5),
            (b"incorrect api key", 6),
            (b"\"status\":401", 1),
            (b"\"status\": 401", 1),
            (b"403 forbidden", 2),
            (b"insufficient permissions", 2),
            (b"insufficient_permissions", 2),
            (b"\"status\":403", 2),
            (b"\"status\": 403", 2),
            (b"tunnel not found", 3),
            (b"tunnel_not_found", 3),
            (b"429 too many requests", 4),
            (b"rate_limit_exceeded", 4),
        ];
        if self.denial != 0 && self.denial != 1 {
            return self.denial;
        }
        for part in bytes.chunks(4096) {
            self.tail.extend(part.iter().map(u8::to_ascii_lowercase));
            for &(pat, kind) in PATTERNS {
                if self.tail.windows(pat.len()).any(|w| w == pat) {
                    if kind == 1 {
                        self.denial = 1;
                        continue;
                    }
                    if self.denial == 0 || kind >= 5 {
                        self.denial = kind;
                        self.tail.clear();
                        return kind;
                    }
                }
            }
            let start = self.tail.len().saturating_sub(96);
            self.tail.drain(..start);
        }
        self.denial
    }
}

#[no_mangle]
pub extern "C" fn rdc_diag_new() -> *mut std::ffi::c_void {
    Box::into_raw(Box::<Diagnostic>::default()).cast()
}
/// # Safety
/// State must be live and exclusively owned. Nonempty input must be readable for len bytes.
#[no_mangle]
pub unsafe extern "C" fn rdc_diag_push(
    p: *mut std::ffi::c_void,
    bytes: *const u8,
    len: usize,
) -> i32 {
    let Some(d) = (unsafe { p.cast::<Diagnostic>().as_mut() }) else {
        return -1;
    };
    if len == 0 {
        return d.denial;
    }
    if bytes.is_null() || len > isize::MAX as usize {
        return -1;
    }
    d.push(unsafe { std::slice::from_raw_parts(bytes, len) })
}
/// # Safety
/// State must be null or a live rdc_diag_new allocation, freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn rdc_diag_free(p: *mut std::ffi::c_void) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p.cast::<Diagnostic>()) });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_at_every_byte_and_remember_denial() {
        for (message, expected) in [
            ("α response 401 Unauthorized", 1),
            ("Your API key has been invalidated.", 5),
            ("401 Unauthorized: Your API key has been invalidated.", 5),
            ("Incorrect API key provided", 6),
            (r#"{"status":403}"#, 2),
            ("insufficient permissions", 2),
            ("tunnel not found", 3),
            ("429 Too Many Requests", 4),
        ] {
            for i in 0..=message.len() {
                let mut d = Diagnostic::default();
                d.push(&message.as_bytes()[..i]);
                assert_eq!(d.push(&message.as_bytes()[i..]), expected);
                assert_eq!(d.push(b"local health OK"), expected);
            }
        }
    }
    #[test]
    fn no_inference_of_success_or_spurious_status() {
        let mut d = Diagnostic::default();
        for msg in [
            b"healthy".as_slice(),
            b"pid=401239",
            b"trace=403",
            b"",
            b"4\n01 unauthorized",
        ] {
            assert_eq!(d.push(msg), 0);
        }
    }
    #[test]
    fn large_and_non_utf8_output_is_bounded() {
        let mut d = Diagnostic::default();
        d.push(&vec![255; 1_000_000]);
        assert!(d.tail.len() <= 96);
        assert_eq!(d.push(b"HTTP 403 Forbidden"), 2);
    }
}
