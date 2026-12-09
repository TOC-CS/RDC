use rdc_connect_core::{device_profile::*, status_route::StatusQuery, voice_status::*};
use std::time::{Duration, Instant};

fn profile(target: u8, os: &str, adapter: &str) -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: [1; 32],
        target: [target; 32],
        mode: ConnectionMode::CompanionBridge,
        os_family: os.into(),
        os_version: "fixture".into(),
        architecture: "arm64".into(),
        device_family: "mobile".into(),
        adapter_id: Some(adapter.into()),
        capabilities: vec![CapabilityProfile {
            id: "app-presence".into(),
            version: 1,
            support: Support::Qualified,
        }],
    }
}
fn request(target: u8) -> Binding {
    Binding {
        principal: [9; 32],
        target: [target; 32],
        original: [7; 16],
        capability: StatusKind::AppPresence,
    }
}

#[test]
fn same_original_on_two_targets_recovers_only_its_own_observation() {
    let now = Instant::now();
    let end = now + Duration::from_secs(5);
    let mut saved = Vec::new();
    for (n, os, adapter, value) in [
        (2, "Android", "android-test", false),
        (3, "iPadOS", "apple-test", true),
        (4, "iOS", "apple-test", true),
    ] {
        let p = profile(n, os, adapter);
        let q = StatusQuery::select(request(n), [1; 32], &p, Access::Allowed, now, end).unwrap();
        assert_eq!(
            q.reply([1; 32], &p, Access::Allowed, now, None),
            Reply::Unverified
        );
        let r = Receipt {
            binding: q.binding(),
            state: State::Verified(value),
        };
        saved.push((
            p,
            q,
            r,
            if value {
                Reply::Installed
            } else {
                Reply::NotInstalled
            },
        ));
    }
    // Deliver in reverse order after losing the initial replies.
    for (p, q, _, expected) in saved.iter().rev() {
        for (_, _, r, _) in &saved {
            let actual = q.reply([1; 32], p, Access::Allowed, now, Some(*r));
            assert_eq!(
                actual,
                if q.binding() == r.binding {
                    *expected
                } else {
                    Reply::Unverified
                }
            );
        }
    }
}

#[test]
fn reconnect_rechecks_permission_peer_route_and_expiry() {
    let now = Instant::now();
    let end = now + Duration::from_secs(5);
    let p = profile(2, "Android", "android-test");
    let q = StatusQuery::select(request(2), [1; 32], &p, Access::Allowed, now, end).unwrap();
    let r = Some(Receipt {
        binding: q.binding(),
        state: State::Verified(true),
    });
    for (access, want) in [
        (Access::Denied, Reply::Denied),
        (Access::ConfirmOnScreen, Reply::ConfirmOnScreen),
        (Access::Ambiguous, Reply::ChooseDevice),
        (Access::Unsupported, Reply::Unsupported),
    ] {
        assert_eq!(
            StatusQuery::select(request(2), [1; 32], &p, access, now, end),
            Err(want)
        );
        assert_eq!(q.reply([1; 32], &p, access, now, r), want);
    }
    assert_eq!(
        q.reply([1; 32], &p, Access::Allowed, end, r),
        Reply::Expired
    );
    let mut other = p.clone();
    other.transport_peer = [6; 32];
    assert_eq!(
        q.reply([6; 32], &other, Access::Allowed, now, r),
        Reply::Unverified
    );
    assert_eq!(
        q.reply(
            [1; 32],
            &profile(2, "Android", "different"),
            Access::Allowed,
            now,
            r
        ),
        Reply::Unverified
    );
    assert_eq!(
        q.reply(
            [1; 32],
            &profile(3, "Android", "android-test"),
            Access::Allowed,
            now,
            r
        ),
        Reply::Unverified
    );
}

#[test]
fn capability_and_principal_must_still_apply() {
    let now = Instant::now();
    let end = now + Duration::from_secs(5);
    let mut p = profile(2, "Android", "android-test");
    let q = StatusQuery::select(request(2), [1; 32], &p, Access::Allowed, now, end).unwrap();
    let r = Receipt {
        binding: q.binding(),
        state: State::Verified(true),
    };
    let mut other = r;
    other.binding.principal = [5; 32];
    assert_eq!(
        q.reply([1; 32], &p, Access::Allowed, now, Some(other)),
        Reply::Unverified
    );
    p.capabilities[0].version = 2;
    assert_eq!(
        q.reply([1; 32], &p, Access::Allowed, now, Some(r)),
        Reply::Unsupported
    );
    p.capabilities[0].version = 1;
    p.capabilities[0].support = Support::ReferenceOnly;
    assert_eq!(
        q.reply([1; 32], &p, Access::Allowed, now, Some(r)),
        Reply::Unsupported
    );
    p.capabilities.clear();
    assert_eq!(
        StatusQuery::select(request(2), [1; 32], &p, Access::Allowed, now, end),
        Err(Reply::Unsupported)
    );
}
