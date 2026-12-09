use super::{silent, MobileReply};

const SUMMARY_CODE: u8 = 14;
const MAX_PENDING: i64 = 9_007_199_254_740_991;

#[no_mangle]
pub extern "C" fn rdc_gateway_summary_v1(online: u8, pending: i64) -> MobileReply {
    if online > 1 || !(0..=MAX_PENDING).contains(&pending) {
        return silent(0);
    }

    let prefix = if online == 1 {
        "The gateway reported a connected relay. "
    } else {
        "The gateway reported no connected relay. "
    };
    let suffix = if pending == 1 {
        "pending operation."
    } else {
        "pending operations."
    };
    let message = format!("{prefix}{pending} {suffix}");
    let bytes = message.as_bytes();

    let Ok(length) = u8::try_from(bytes.len()) else {
        return silent(0);
    };
    let mut text = [0; 96];
    let Some(destination) = text.get_mut(..bytes.len()) else {
        return silent(0);
    };
    destination.copy_from_slice(bytes);

    MobileReply {
        code: SUMMARY_CODE,
        length,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::{rdc_gateway_summary_v1, silent, MobileReply, MAX_PENDING};

    fn assert_summary(reply: MobileReply, expected: &str) {
        assert_eq!(reply.code, 14);
        assert_eq!(usize::from(reply.length), expected.len());
        assert_eq!(&reply.text[..expected.len()], expected.as_bytes());
        assert!(reply.text[expected.len()..].iter().all(|&byte| byte == 0));
    }

    fn assert_silent(reply: MobileReply) {
        let expected = silent(0);
        assert_eq!(reply.code, expected.code);
        assert_eq!(reply.length, expected.length);
        assert_eq!(reply.text, expected.text);
    }

    #[test]
    fn renders_both_relay_states() {
        assert_summary(
            rdc_gateway_summary_v1(1, 1),
            "The gateway reported a connected relay. 1 pending operation.",
        );
        assert_summary(
            rdc_gateway_summary_v1(0, 2),
            "The gateway reported no connected relay. 2 pending operations.",
        );
    }

    #[test]
    fn uses_singular_only_for_one() {
        let cases = [
            (
                0,
                0,
                "The gateway reported no connected relay. 0 pending operations.",
            ),
            (
                1,
                0,
                "The gateway reported a connected relay. 0 pending operations.",
            ),
            (
                0,
                1,
                "The gateway reported no connected relay. 1 pending operation.",
            ),
            (
                1,
                2,
                "The gateway reported a connected relay. 2 pending operations.",
            ),
        ];

        for (online, pending, expected) in cases {
            assert_summary(rdc_gateway_summary_v1(online, pending), expected);
        }
    }

    #[test]
    fn invalid_boundaries_return_silent_zero() {
        let cases = [
            (2, 0),
            (u8::MAX, MAX_PENDING),
            (0, -1),
            (1, MAX_PENDING + 1),
            (0, i64::MIN),
            (1, i64::MAX),
        ];

        for (online, pending) in cases {
            assert_silent(rdc_gateway_summary_v1(online, pending));
        }
    }

    #[test]
    fn maximum_pending_is_plain_decimal() {
        assert_summary(
            rdc_gateway_summary_v1(0, MAX_PENDING),
            "The gateway reported no connected relay. 9007199254740991 pending operations.",
        );
    }
}
