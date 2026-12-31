#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

const MAX_INPUT: usize = 1024 * 1024;
const MAX_TARGET: usize = 8192;
const MAX_ROWS: usize = 512;
const MAX_ID: u32 = 2_147_483_647;
const MAX_DNS_HOST: usize = 253;
const MAX_DNS_LABEL: usize = 63;

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Match(u32, u32),
    Missing,
    Ambiguous,
    Invalid,
}

fn main() {
    let stdin = io::stdin();
    let mut bytes = Vec::new();
    let mut limited = stdin.lock().take(MAX_INPUT as u64 + 1);
    let read_ok = limited.read_to_end(&mut bytes).is_ok();
    let outcome = if read_ok {
        outcome_from_bytes(bytes)
    } else {
        Outcome::Invalid
    };

    let stdout = io::stdout();
    let mut out = stdout.lock();
    match outcome {
        Outcome::Match(window, tab) => {
            let _ = writeln!(&mut out, "{window}\t{tab}");
        }
        Outcome::Missing => {
            let _ = out.write_all(b"MISSING\n");
        }
        Outcome::Ambiguous => {
            let _ = out.write_all(b"AMBIGUOUS\n");
        }
        Outcome::Invalid => {
            let _ = out.write_all(b"INVALID\n");
        }
    }
}

fn outcome_from_bytes(bytes: Vec<u8>) -> Outcome {
    if bytes.len() > MAX_INPUT {
        return Outcome::Invalid;
    }
    match String::from_utf8(bytes) {
        Ok(input) => evaluate(&input),
        Err(_) => Outcome::Invalid,
    }
}

fn evaluate(input: &str) -> Outcome {
    let body = input.strip_suffix('\n').unwrap_or(input);
    let mut lines = body.split('\n');
    let target = lines.next().unwrap_or("");
    if !valid_target(target) {
        return Outcome::Invalid;
    }

    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut matches = 0usize;
    let mut found = (0u32, 0u32);

    for line in lines {
        if pairs.len() == MAX_ROWS {
            return Outcome::Invalid;
        }

        let mut fields = line.split('\t');
        let window = match parse_id(fields.next().unwrap_or("")) {
            Some(value) => value,
            None => return Outcome::Invalid,
        };
        let tab = match parse_id(fields.next().unwrap_or("")) {
            Some(value) => value,
            None => return Outcome::Invalid,
        };
        let url = match fields.next() {
            Some(value) => value,
            None => return Outcome::Invalid,
        };

        if fields.next().is_some() || url.chars().any(char::is_control) {
            return Outcome::Invalid;
        }
        if pairs.contains(&(window, tab)) {
            return Outcome::Invalid;
        }

        pairs.push((window, tab));
        if url.as_bytes() == target.as_bytes() {
            matches += 1;
            found = (window, tab);
        }
    }

    match matches {
        0 => Outcome::Missing,
        1 => Outcome::Match(found.0, found.1),
        _ => Outcome::Ambiguous,
    }
}

fn parse_id(field: &str) -> Option<u32> {
    if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    let mut value = 0u32;
    for byte in field.bytes() {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
        if value > MAX_ID {
            return None;
        }
    }

    if value == 0 {
        None
    } else {
        Some(value)
    }
}

fn valid_target(target: &str) -> bool {
    if target.is_empty()
        || target.len() > MAX_TARGET
        || !target.bytes().all(|byte| byte.is_ascii_graphic())
        || target.contains('\\')
    {
        return false;
    }

    let rest = match target.strip_prefix("https://") {
        Some(rest) => rest,
        None => return false,
    };
    let slash = match rest.find('/') {
        Some(slash) => slash,
        None => return false,
    };

    valid_host(&rest[..slash])
}

fn valid_host(host: &str) -> bool {
    if !host.contains('.') || host.len() > MAX_DNS_HOST {
        return false;
    }

    for label in host.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty()
            || bytes.len() > MAX_DNS_LABEL
            || !bytes[0].is_ascii_alphanumeric()
            || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
            || !bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            return false;
        }
    }

    !is_ip_literal(host)
}

fn is_ip_literal(host: &str) -> bool {
    host.split('.')
        .all(|label| is_decimal(label) || is_hex_number(label))
}

fn is_decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_hex_number(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0] == b'0'
        && (bytes[1] == b'x' || bytes[1] == b'X')
        && bytes[2..].iter().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = "https://example.com/";

    #[test]
    fn target_accepts_only_the_conservative_subset() {
        let valid = [
            "https://example.com/",
            "https://Example.COM/a/b;c?d=e#f",
            "https://a-b.example-c.com/path",
            "https://123.example/",
            "https://example.123/",
            "https://1.2.3.4.example/path",
            "https://example.com/!$&'()*+,;=:@-._~%",
            "https://example.com/search?q=a+b&x=%20#frag",
            "https://example.com//double//slashes",
            "https://example.com/?",
            "https://example.com/#",
            "https://example.com/redirect?next=https://other.test/a?b#c",
        ];
        for target in valid {
            assert!(valid_target(target));
        }

        let invalid = [
            "https://localhost/",
            "",
            "http://example.com/",
            "HTTPS://example.com/",
            "https://example.com",
            "https://example.com?query",
            "https://user@example.com/",
            "https://user:pass@example.com/",
            "https://example.com:443/",
            "https://127.0.0.1/",
            "https://127.1/",
            "https://2130706433/",
            "https://0x7f000001/",
            "https://0x7f.0.0.1/",
            "https://[::1]/",
            "https://-bad.example/",
            "https://bad-.example/",
            "https://bad..example/",
            "https://.bad.example/",
            "https://bad.example./",
            "https://bad_host.example/",
            "https://example.com\\@evil.test/",
            "https://example.com/a\\b",
            "https://example.com/a b",
            "https://example.com/a\u{7f}",
            "https://éxample.com/",
        ];
        for target in invalid {
            assert!(!valid_target(target));
        }
    }

    #[test]
    fn target_length_and_dns_label_limits_are_enforced() {
        let mut target = String::from("https://example.com/");
        target.push_str(&"a".repeat(MAX_TARGET - target.len()));
        assert_eq!(target.len(), MAX_TARGET);
        assert!(valid_target(&target));
        target.push('a');
        assert!(!valid_target(&target));

        let target = format!("https://{}.example/", "a".repeat(MAX_DNS_LABEL));
        assert!(valid_target(&target));
        let target = format!("https://{}.example/", "a".repeat(MAX_DNS_LABEL + 1));
        assert!(!valid_target(&target));
    }

    #[test]
    fn evaluates_match_missing_and_ambiguous() {
        let target = "https://example.com/a?b#c";
        assert_eq!(evaluate(target), Outcome::Missing);
        assert_eq!(evaluate(&format!("{target}\n")), Outcome::Missing);

        let one = format!("{target}\n7\t9\t{target}");
        assert_eq!(evaluate(&one), Outcome::Match(7, 9));
        assert_eq!(evaluate(&format!("{one}\n")), Outcome::Match(7, 9));

        let one_later = format!("{target}\n1\t2\thttps://other.test/\n8\t10\t{target}");
        assert_eq!(evaluate(&one_later), Outcome::Match(8, 10));

        let nonmatches = format!(
            "{target}\n7\t9\thttps://other.test/\n8\t10\t\n11\t12\tftp://example.com/a?b#c"
        );
        assert_eq!(evaluate(&nonmatches), Outcome::Missing);

        let ambiguous = format!("{target}\n7\t9\t{target}\n8\t10\t{target}\n");
        assert_eq!(evaluate(&ambiguous), Outcome::Ambiguous);

        let near = format!("{target}\n7\t9\t{target}x");
        assert_eq!(evaluate(&near), Outcome::Missing);

        let case = format!("{target}\n7\t9\tHTTPS://EXAMPLE.COM/a?b#c");
        assert_eq!(evaluate(&case), Outcome::Missing);
    }

    #[test]
    fn validates_ids_and_row_shape() {
        let bad_rows = [
            "1\t2",
            "1\t2\turl\textra",
            "\t2\turl",
            "1\t\turl",
            "0\t2\turl",
            "2147483648\t2\turl",
            "+1\t2\turl",
            "-1\t2\turl",
            "1\t2147483648\turl",
            "1\t0\turl",
            " 1\t2\turl",
            "1\t2\turl\r",
            "1\t2\tbad\u{7f}",
            "1\t2\tbad\u{85}",
            "1\t2\tbad\u{0b}",
        ];
        for row in bad_rows {
            assert_eq!(evaluate(&format!("{TARGET}\n{row}")), Outcome::Invalid);
        }

        assert_eq!(evaluate(&format!("{TARGET}\n1\t2\t")), Outcome::Missing);
        assert_eq!(
            evaluate(&format!("{TARGET}\n0001\t0002\t{TARGET}")),
            Outcome::Match(1, 2)
        );
        assert_eq!(
            evaluate(&format!("{TARGET}\n2147483647\t2147483647\t{TARGET}")),
            Outcome::Match(MAX_ID, MAX_ID)
        );
    }

    #[test]
    fn rejects_duplicates_and_bad_framing() {
        assert_eq!(evaluate(""), Outcome::Invalid);
        assert_eq!(evaluate("\n"), Outcome::Invalid);
        assert_eq!(evaluate("\n1\t2\turl"), Outcome::Invalid);
        assert_eq!(evaluate(&format!("{TARGET}\n\n")), Outcome::Invalid);
        assert_eq!(evaluate(&format!("{TARGET}\r\n")), Outcome::Invalid);
        assert_eq!(
            evaluate(&format!("{TARGET}\n1\t2\turl\r\n")),
            Outcome::Invalid
        );
        assert_eq!(
            evaluate(&format!("{TARGET}\n1\t2\turl\n\n")),
            Outcome::Invalid
        );

        let duplicate = format!("{TARGET}\n1\t2\t{TARGET}\n1\t2\t{TARGET}");
        assert_eq!(evaluate(&duplicate), Outcome::Invalid);

        let duplicate_values = format!("{TARGET}\n1\t2\t{TARGET}\n01\t002\tother");
        assert_eq!(evaluate(&duplicate_values), Outcome::Invalid);

        let distinct = format!("{TARGET}\n1\t2\t{TARGET}\n1\t3\tother");
        assert_eq!(evaluate(&distinct), Outcome::Match(1, 2));
    }

    #[test]
    fn enforces_row_limit() {
        let mut input = String::from(TARGET);
        input.push('\n');
        for n in 1..=MAX_ROWS {
            input.push_str(&format!("{n}\t{n}\t\n"));
        }
        assert_eq!(evaluate(&input), Outcome::Missing);

        input.push_str("513\t513\t\n");
        assert_eq!(evaluate(&input), Outcome::Invalid);
    }

    #[test]
    fn enforces_input_limit_and_utf8() {
        let mut input = format!("{TARGET}\n1\t2\t").into_bytes();
        input.resize(MAX_INPUT, b'a');
        assert_eq!(outcome_from_bytes(input.clone()), Outcome::Missing);

        input.push(b'a');
        assert_eq!(outcome_from_bytes(input), Outcome::Invalid);

        let mut invalid_utf8 = format!("{TARGET}\n1\t2\t").into_bytes();
        invalid_utf8.push(0xff);
        assert_eq!(outcome_from_bytes(invalid_utf8), Outcome::Invalid);
    }
}
