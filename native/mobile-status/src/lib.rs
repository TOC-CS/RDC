//! Native rendering of host-validated status observations. No dispatch or audio.
mod gateway_summary;

pub type PeerId = [u8; 32];
pub type OperationId = [u8; 16];

#[path = "../../connect-core/src/voice_status.rs"]
mod voice_status;

use std::time::{Duration, Instant};
use voice_status::{summarize, Access, Binding, Receipt, Reply, State, StatusKind};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MobileBinding {
    pub principal: [u8; 32],
    pub target: [u8; 32],
    pub original: [u8; 16],
    pub kind: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MobileInput {
    pub now_ms: u64,
    pub deadline_ms: u64,
    pub request: MobileBinding,
    pub observed: MobileBinding,
    pub access: u8,
    pub state: u8,
    pub cancelled: u8,
    pub reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MobileReply {
    pub code: u8,
    pub length: u8,
    pub text: [u8; 96],
}

/// See include/rdc_mobile_status.h for the stable layout, tags and host obligations.
#[no_mangle]
pub extern "C" fn rdc_mobile_status_v1(input: MobileInput) -> MobileReply {
    if input.cancelled == 1 {
        return silent(1);
    }
    if input.cancelled != 0 || input.reserved != [0; 3] {
        return silent(0);
    }

    let Some(access) = decode_access(input.access) else {
        return silent(0);
    };

    if access != Access::Allowed {
        // summarize decides non-allowed access before time or saved state.
        // Keep saved-state decoding out of this branch so an absent or
        // malformed binding/receipt cannot replace the canonical response.
        let base = Instant::now();
        return encode_reply(summarize(empty_binding(), access, base, base, None));
    }

    let Some(state) = decode_state(input.state) else {
        return silent(0);
    };
    let Some(request) = decode_binding(input.request) else {
        return silent(0);
    };

    let receipt = match state {
        None => None,
        Some(state) => {
            let Some(binding) = decode_binding(input.observed) else {
                return silent(0);
            };
            Some(Receipt { binding, state })
        }
    };

    let Some((now, deadline)) = comparison_instants(input.now_ms, input.deadline_ms) else {
        return silent(0);
    };

    encode_reply(summarize(request, access, now, deadline, receipt))
}

fn decode_access(tag: u8) -> Option<Access> {
    match tag {
        1 => Some(Access::Allowed),
        2 => Some(Access::Denied),
        3 => Some(Access::ConfirmOnScreen),
        4 => Some(Access::Ambiguous),
        5 => Some(Access::Unsupported),
        _ => None,
    }
}

fn decode_state(tag: u8) -> Option<Option<State>> {
    match tag {
        0 => Some(None),
        1 => Some(Some(State::Pending)),
        2 => Some(Some(State::Unknown)),
        3 => Some(Some(State::Failed)),
        4 => Some(Some(State::Verified(false))),
        5 => Some(Some(State::Verified(true))),
        _ => None,
    }
}

fn decode_binding(raw: MobileBinding) -> Option<Binding> {
    let capability = match raw.kind {
        1 => StatusKind::AppPresence,
        2 => StatusKind::DeviceReachable,
        _ => return None,
    };

    Some(Binding {
        principal: raw.principal,
        target: raw.target,
        original: raw.original,
        capability,
    })
}

const fn empty_binding() -> Binding {
    Binding {
        principal: [0; 32],
        target: [0; 32],
        original: [0; 16],
        capability: StatusKind::AppPresence,
    }
}

fn comparison_instants(now_ms: u64, deadline_ms: u64) -> Option<(Instant, Instant)> {
    // summarize only observes `now >= deadline`. Encode exactly that ordering,
    // rather than adding absolute millisecond counters to an Instant.
    let base = Instant::now();
    if deadline_ms <= now_ms {
        return Some((base, base));
    }

    const STEP: Duration = Duration::from_millis(1);

    if let Some(future) = base.checked_add(STEP).filter(|future| *future > base) {
        return Some((base, future));
    }

    base.checked_sub(STEP)
        .filter(|past| *past < base)
        .map(|past| (past, base))
}

const fn silent(code: u8) -> MobileReply {
    MobileReply {
        code,
        length: 0,
        text: [0; 96],
    }
}

fn encode_reply(reply: Reply) -> MobileReply {
    let code = reply_code(reply);
    let bytes = reply.spoken().as_bytes();

    if bytes.len() > 96 {
        return silent(0);
    }

    let mut text = [0; 96];
    text[..bytes.len()].copy_from_slice(bytes);
    let length = bytes.len() as u8; // At most 96, checked above.

    MobileReply { code, length, text }
}

fn reply_code(reply: Reply) -> u8 {
    match reply {
        Reply::ChooseDevice => 2,
        Reply::Denied => 3,
        Reply::ConfirmOnScreen => 4,
        Reply::Unsupported => 5,
        Reply::Expired => 6,
        Reply::Unverified => 7,
        Reply::Pending => 8,
        Reply::Failed => 9,
        Reply::Installed => 10,
        Reply::NotInstalled => 11,
        Reply::Reachable => 12,
        Reply::Unreachable => 13,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    fn binding(kind: u8) -> MobileBinding {
        MobileBinding {
            principal: [1; 32],
            target: [2; 32],
            original: [3; 16],
            kind,
        }
    }

    fn other_binding(kind: u8) -> MobileBinding {
        MobileBinding {
            principal: [4; 32],
            target: [5; 32],
            original: [6; 16],
            kind,
        }
    }

    fn input() -> MobileInput {
        MobileInput {
            now_ms: 1_000,
            deadline_ms: 2_000,
            request: binding(1),
            observed: binding(1),
            access: 1,
            state: 5,
            cancelled: 0,
            reserved: [0; 3],
        }
    }

    fn run(input: MobileInput) -> MobileReply {
        rdc_mobile_status_v1(input)
    }

    fn assert_silent(reply: MobileReply, code: u8) {
        assert_eq!(reply.code, code);
        assert_eq!(reply.length, 0);
        assert!(reply.text.iter().all(|&byte| byte == 0));
    }

    fn assert_spoken(reply: MobileReply, code: u8, expected: Reply) {
        let phrase = expected.spoken().as_bytes();
        assert!(phrase.len() <= 96);
        assert_eq!(reply.code, code);
        assert_eq!(usize::from(reply.length), phrase.len());
        assert_eq!(&reply.text[..phrase.len()], phrase);
        assert!(reply.text[phrase.len()..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn abi_layout_and_reply_encoding_are_stable() {
        assert_eq!(size_of::<MobileBinding>(), 81);
        assert_eq!(size_of::<MobileInput>(), 184);
        assert_eq!(size_of::<MobileReply>(), 98);
        assert_eq!(offset_of!(MobileInput, request), 16);
        assert_eq!(offset_of!(MobileInput, observed), 97);
        assert_eq!(offset_of!(MobileInput, access), 178);
        assert_eq!(offset_of!(MobileInput, state), 179);
        assert_eq!(offset_of!(MobileInput, cancelled), 180);
        assert_eq!(offset_of!(MobileInput, reserved), 181);
        assert_eq!(offset_of!(MobileReply, text), 2);

        let cases = [
            (Reply::ChooseDevice, 2),
            (Reply::Denied, 3),
            (Reply::ConfirmOnScreen, 4),
            (Reply::Unsupported, 5),
            (Reply::Expired, 6),
            (Reply::Unverified, 7),
            (Reply::Pending, 8),
            (Reply::Failed, 9),
            (Reply::Installed, 10),
            (Reply::NotInstalled, 11),
            (Reply::Reachable, 12),
            (Reply::Unreachable, 13),
        ];

        for (reply, code) in cases {
            assert_spoken(encode_reply(reply), code, reply);
        }
    }

    #[test]
    fn wire_tags_decode_to_voice_status_types() {
        let access_cases = [
            (1, Access::Allowed),
            (2, Access::Denied),
            (3, Access::ConfirmOnScreen),
            (4, Access::Ambiguous),
            (5, Access::Unsupported),
        ];
        for (tag, expected) in access_cases {
            assert_eq!(decode_access(tag), Some(expected));
        }
        assert!(decode_access(0).is_none());
        assert!(decode_access(6).is_none());

        assert_eq!(decode_state(0), Some(None));
        assert_eq!(decode_state(1), Some(Some(State::Pending)));
        assert_eq!(decode_state(2), Some(Some(State::Unknown)));
        assert_eq!(decode_state(3), Some(Some(State::Failed)));
        assert_eq!(decode_state(4), Some(Some(State::Verified(false))));
        assert_eq!(decode_state(5), Some(Some(State::Verified(true))));
        assert!(decode_state(6).is_none());

        let raw = binding(2);
        assert_eq!(
            decode_binding(raw),
            Some(Binding {
                principal: [1; 32],
                target: [2; 32],
                original: [3; 16],
                capability: StatusKind::DeviceReachable,
            })
        );
        assert!(decode_binding(MobileBinding { kind: 3, ..raw }).is_none());
    }

    #[test]
    fn invalid_input_and_cancellation_are_silent() {
        for tag in [0, 6, u8::MAX] {
            let mut value = input();
            value.access = tag;
            assert_silent(run(value), 0);
        }

        for tag in [6, u8::MAX] {
            let mut value = input();
            value.state = tag;
            assert_silent(run(value), 0);
        }

        for kind in [0, 3, u8::MAX] {
            let mut value = input();
            value.request.kind = kind;
            assert_silent(run(value), 0);

            let mut value = input();
            value.observed.kind = kind;
            assert_silent(run(value), 0);
        }

        let mut value = input();
        value.cancelled = 2;
        assert_silent(run(value), 0);

        let mut value = input();
        value.reserved = [0, 1, 0];
        assert_silent(run(value), 0);

        let mut value = input();
        value.state = 0;
        value.observed = MobileBinding {
            principal: [9; 32],
            target: [8; 32],
            original: [7; 16],
            kind: u8::MAX,
        };
        assert_spoken(run(value), 7, Reply::Unverified);

        let mut value = input();
        value.cancelled = 1;
        value.access = u8::MAX;
        value.state = u8::MAX;
        value.request.kind = u8::MAX;
        value.observed.kind = u8::MAX;
        value.reserved = [1; 3];
        assert_silent(run(value), 1);
    }

    #[test]
    fn non_allowed_access_precedes_saved_state() {
        let cases = [
            (2, Access::Denied),
            (3, Access::ConfirmOnScreen),
            (4, Access::Ambiguous),
            (5, Access::Unsupported),
        ];

        for (tag, access) in cases {
            let mut value = input();
            value.access = tag;
            value.now_ms = u64::MAX;
            value.deadline_ms = 0;
            value.state = 5;
            value.request.kind = 0;
            value.observed.kind = u8::MAX;

            let base = Instant::now();
            let expected = summarize(empty_binding(), access, base, base, None);
            assert_spoken(run(value), reply_code(expected), expected);

            value.state = 0;
            assert_spoken(run(value), reply_code(expected), expected);
        }
    }

    #[test]
    fn allowed_state_and_association_are_summarized() {
        let cases = [
            (0, Reply::Unverified, 7),
            (1, Reply::Pending, 8),
            (2, Reply::Unverified, 7),
            (3, Reply::Failed, 9),
            (4, Reply::NotInstalled, 11),
            (5, Reply::Installed, 10),
        ];

        for (state, reply, code) in cases {
            let mut value = input();
            value.state = state;
            assert_spoken(run(value), code, reply);
        }

        let mut value = input();
        value.request.kind = 2;
        value.observed.kind = 2;
        assert_spoken(run(value), 12, Reply::Reachable);

        let mut value = input();
        value.request.kind = 2;
        value.observed.kind = 2;
        value.state = 4;
        assert_spoken(run(value), 13, Reply::Unreachable);

        let mut value = input();
        value.observed = other_binding(1);
        assert_spoken(run(value), 7, Reply::Unverified);

        let empty = MobileBinding {
            principal: [0; 32],
            target: [0; 32],
            original: [0; 16],
            kind: 1,
        };
        let mut value = input();
        value.request = empty;
        value.observed = empty;
        assert_spoken(run(value), 7, Reply::Unverified);
    }

    #[test]
    fn time_order_is_preserved_without_extending_expiry() {
        let cases = [
            (10, 11, 7, Reply::Unverified),
            (11, 11, 6, Reply::Expired),
            (12, 11, 6, Reply::Expired),
            (0, u64::MAX, 7, Reply::Unverified),
            (u64::MAX - 1, u64::MAX, 7, Reply::Unverified),
            (u64::MAX, u64::MAX, 6, Reply::Expired),
            (u64::MAX, 0, 6, Reply::Expired),
        ];

        for (now_ms, deadline_ms, code, reply) in cases {
            let mut value = input();
            value.now_ms = now_ms;
            value.deadline_ms = deadline_ms;
            value.state = 0;
            assert_spoken(run(value), code, reply);
        }
    }
}
