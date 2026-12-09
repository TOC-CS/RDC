use rdc_connect_core::device_profile::*;
use rdc_connect_core::mobile_lifecycle::*;
use rdc_connect_core::status_route::{MobileSample, StatusQuery};
use rdc_connect_core::voice_status::*;
use std::time::{Duration, Instant};

#[test]
fn suspension_defers_new_work_but_preserves_authorized_original_lookup() {
    let now = Instant::now();
    let age = Duration::from_secs(1);
    let p = DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: [1; 32],
        target: [2; 32],
        mode: ConnectionMode::CompanionBridge,
        os_family: "iOS".into(),
        os_version: "fixture".into(),
        architecture: "arm64".into(),
        device_family: "tablet".into(),
        adapter_id: Some("mobile".into()),
        capabilities: vec![CapabilityProfile {
            id: "app-presence".into(),
            version: 1,
            support: Support::Qualified,
        }],
    };
    let b = Binding {
        principal: [3; 32],
        target: p.target,
        original: [4; 16],
        capability: StatusKind::AppPresence,
    };
    let q =
        StatusQuery::select(b, p.transport_peer, &p, Access::Allowed, now, now + 2 * age).unwrap();
    let read = |current, access, t, observation| {
        q.mobile_preflight(
            current,
            p.transport_peer,
            &p,
            access,
            t,
            MobileSample {
                max_age: age,
                observation,
            },
        )
    };
    let mut sample = MobileObservation {
        target: p.target,
        phase: MobilePhase::Foreground,
        background_start: BackgroundStart::Unknown,
        sampled_at: now,
    };
    assert_eq!(
        read(b, Access::Allowed, now, Some(sample)),
        Ok(MobileStart::Ready)
    );
    assert_eq!(
        read(b, Access::Allowed, now + age, Some(sample)),
        Ok(MobileStart::Stale)
    );
    assert_eq!(
        read(b, Access::Allowed, now + 2 * age, Some(sample)),
        Err(Reply::Expired)
    );
    assert_eq!(
        read(
            Binding {
                principal: [5; 32],
                ..b
            },
            Access::Allowed,
            now,
            Some(sample)
        ),
        Err(Reply::Unverified)
    );
    assert_eq!(read(b, Access::Denied, now, None), Err(Reply::Denied));
    assert_eq!(
        read(b, Access::ConfirmOnScreen, now, None),
        Err(Reply::ConfirmOnScreen)
    );
    sample.phase = MobilePhase::Background;
    assert_eq!(
        read(b, Access::Allowed, now, Some(sample)),
        Ok(MobileStart::Unverified)
    );
    sample.background_start = BackgroundStart::Permitted;
    assert_eq!(
        read(b, Access::Allowed, now, Some(sample)),
        Ok(MobileStart::Ready)
    );
    sample.phase = MobilePhase::Suspended;
    assert_eq!(
        read(b, Access::Allowed, now, Some(sample)),
        Ok(MobileStart::Inactive)
    );
    let saved = Some(Receipt {
        binding: b,
        state: State::Verified(true),
    });
    assert_eq!(
        q.reply(p.transport_peer, &p, Access::Allowed, now, saved),
        Reply::Installed
    );
    assert_eq!(
        q.reply(p.transport_peer, &p, Access::Denied, now, saved),
        Reply::Denied
    );
}
