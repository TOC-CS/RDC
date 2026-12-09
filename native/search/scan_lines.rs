use std::{slice, str};

#[repr(C)]
pub struct Hit {
    line: usize,
    start: usize,
    end: usize,
}

// Width in bytes of one Python splitlines boundary, including CRLF.
fn boundary(data: &[u8], pos: usize) -> usize {
    match data[pos] {
        b'\n' | 0x0b | 0x0c | 0x1c..=0x1e => 1,
        b'\r' => {
            if data.get(pos + 1) == Some(&b'\n') {
                2
            } else {
                1
            }
        }
        0xc2 if data.get(pos + 1) == Some(&0x85) => 2,
        0xe2 if data.get(pos + 1) == Some(&0x80)
            && matches!(data.get(pos + 2), Some(0xa8) | Some(0xa9)) =>
        {
            3
        }
        _ => 0,
    }
}

fn scan(text: &str, query: &str, out: &mut [Hit]) -> usize {
    let data = text.as_bytes();
    if query
        .as_bytes()
        .iter()
        .enumerate()
        .any(|(i, _)| boundary(query.as_bytes(), i) > 0)
    {
        return 0;
    }
    let mut line = 1;
    let mut start = 0;
    let mut count = 0;
    while start < data.len() && count < out.len() {
        let Some(offset) = text[start..].find(query) else {
            break;
        };
        let found = start + offset;
        let mut pos = start;
        while pos < found {
            let width = boundary(data, pos);
            if width > 0 {
                pos += width;
                start = pos;
                line += 1;
            } else {
                pos += 1;
            }
        }
        let mut end = found + query.len();
        while end < data.len() && boundary(data, end) == 0 {
            end += 1;
        }
        out[count] = Hit { line, start, end };
        count += 1;
        if end == data.len() {
            break;
        }
        start = end + boundary(data, end);
        line += 1;
    }
    count
}

/// # Safety
/// The synchronous caller must supply valid non-null buffers of the specified
/// lengths, with exclusive aligned storage for cap Hit values. No pointer escapes.
#[no_mangle]
pub unsafe extern "C" fn rdc_search_v1(
    data_ptr: *const u8,
    bytes: usize,
    query_ptr: *const u8,
    query_len: usize,
    hits: *mut Hit,
    cap: usize,
) -> isize {
    let Ok(text) = str::from_utf8(slice::from_raw_parts(data_ptr, bytes)) else {
        return -1;
    };
    let Ok(query) = str::from_utf8(slice::from_raw_parts(query_ptr, query_len)) else {
        return 0;
    };
    scan(text, query, slice::from_raw_parts_mut(hits, cap)) as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines<'a>(text: &'a str, query: &str, limit: usize) -> Vec<(usize, &'a str)> {
        let mut hits: Vec<_> = (0..limit)
            .map(|_| Hit {
                line: 0,
                start: 0,
                end: 0,
            })
            .collect();
        let n = scan(text, query, &mut hits);
        hits[..n]
            .iter()
            .map(|h| (h.line, &text[h.start..h.end]))
            .collect()
    }

    #[test]
    fn repeated_matches_in_one_line_and_unicode_boundaries() {
        let text = "start\r\nneedle needle\u{2028}x\u{85}needle";
        assert_eq!(
            lines(text, "needle", 10),
            [(2, "needle needle"), (4, "needle")]
        );
        assert_eq!(lines(text, "needle", 1), [(2, "needle needle")]);
        assert!(lines(text, "e\u{2028}x", 10).is_empty());
    }

    #[test]
    fn empty_query_uses_python_splitlines_semantics() {
        assert_eq!(lines("\r\nβ\n", "", 3), [(1, ""), (2, "β")]);
        assert!(lines("", "", 1).is_empty());
        assert!(lines("text", "", 0).is_empty());
    }
}

#[cfg(test)]
mod caller_contract {
    use super::*;

    fn call(data: &[u8], query: &[u8], out: &mut [Hit]) -> isize {
        // All storage stays alive for the synchronous call. The output slice
        // exclusively owns its capacity, even when that capacity is zero.
        unsafe {
            rdc_search_v1(
                data.as_ptr(),
                data.len(),
                query.as_ptr(),
                query.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        }
    }

    #[test]
    fn preserves_capacity_and_returns_byte_offsets() {
        let mut text = "α".repeat(151);
        text.push_str("\r\nneedle\nneedle");
        let mut hits = [
            Hit {
                line: 0,
                start: 0,
                end: 0,
            },
            Hit {
                line: 97,
                start: 98,
                end: 99,
            },
        ];
        assert_eq!(call(text.as_bytes(), b"needle", &mut hits[..1]), 1);
        assert_eq!((hits[0].line, hits[0].start, hits[0].end), (2, 304, 310));
        assert_eq!((hits[1].line, hits[1].start, hits[1].end), (97, 98, 99));
        assert_eq!(call(b"x", b"x", &mut []), 0);
    }

    #[test]
    fn reports_invalid_text_and_query_without_writing() {
        let mut hits = [Hit {
            line: 1,
            start: 2,
            end: 3,
        }];
        assert_eq!(call(&[255], b"x", &mut hits), -1);
        assert_eq!(call(b"x", &[255], &mut hits), 0);
        assert_eq!((hits[0].line, hits[0].start, hits[0].end), (1, 2, 3));
    }
}
