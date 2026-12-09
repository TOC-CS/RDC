//! Deterministic, in-memory peer interruption. No platform runtime or audio.
use rdc_connect_core::{
    device_profile::*, status_route::StatusQuery, universal_route::*, voice_status::*, Action,
    Capability, Core, Outcome, Request, Start, PROTOCOL,
};
use std::time::{Duration, Instant};

fn mobile(id: u8, os: &str) -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: [id; 32],
        target: [id; 32],
        mode: ConnectionMode::NativePeer,
        os_family: os.into(),
        os_version: "fixture".into(),
        architecture: "arm64".into(),
        device_family: "phone".into(),
        adapter_id: None,
        capabilities: vec![CapabilityProfile {
            id: "device-reachable".into(),
            version: 1,
            support: Support::Qualified,
        }],
    }
}
fn node(profile: &DeviceProfile, caller: &DeviceProfile) -> Core {
    let mut c = Core::new(profile.target, 2);
    assert!(c.enroll(caller.target));
    // Seed distinguishable local values, then remove the fixture write grant.
    let value = u64::from(profile.target[0]);
    assert!(c.grant(caller.target, Capability::WriteFixture));
    let setup = c.open_authenticated(caller.target, PROTOCOL).unwrap();
    let seed = Request {
        id: [4; 16],
        action: Action::Write(value),
        digest: profile.target,
    };
    let Start::Dispatch(write) = c.begin(setup, seed) else {
        panic!("seed")
    };
    assert_eq!(c.complete(write), Outcome::Value(value));
    assert!(c.close(setup));
    assert!(c.revoke(caller.target, Capability::WriteFixture));
    assert!(c.grant(caller.target, Capability::ReadFixture));
    c
}
fn hint(p: &DeviceProfile, at: Instant, expires: Instant) -> RouteObservation {
    RouteObservation {
        id: p.target,
        binding: RouteBinding::from_profile(p).unwrap(),
        path: RoutePath::AdapterHint {
            transport: Transport::Usb,
            locator: p.target,
        },
        observed_at: at,
        expires_at: expires,
    }
}
fn query(
    p: &DeviceProfile,
    caller: &DeviceProfile,
    req: Request,
    t: Instant,
    end: Instant,
) -> StatusQuery {
    StatusQuery::select(
        Binding {
            principal: caller.target,
            target: p.target,
            original: req.id,
            capability: StatusKind::DeviceReachable,
        },
        p.transport_peer,
        p,
        Access::Allowed,
        t,
        end,
    )
    .unwrap()
}

#[test]
fn opposing_reads_survive_lost_delivery_without_crossing_results() {
    let a = mobile(1, "iOS");
    let b = mobile(2, "Android");
    let mut left = node(&a, &b);
    let mut right = node(&b, &a);
    let t = Instant::now();
    let lost = t + Duration::from_secs(1);
    let end = lost + Duration::from_secs(1);
    let mut routes = RouteDirectory::new();
    let policy = RoutePolicy::new(vec![Transport::Usb]).unwrap();
    let (ra, rb) = (
        RouteBinding::from_profile(&a).unwrap(),
        RouteBinding::from_profile(&b).unwrap(),
    );
    routes
        .replace(vec![hint(&a, t, lost), hint(&b, t, lost)], t)
        .unwrap();
    let old = routes.select(&ra, &policy, t, end).unwrap();
    let other = routes.select(&rb, &policy, t, end).unwrap();
    routes.revalidate(&old, &ra, t).unwrap();
    routes.revalidate(&other, &rb, t).unwrap();

    // Both directions deliberately share the same original bytes.
    let req = Request {
        id: [7; 16],
        action: Action::Read,
        digest: [8; 32],
    };
    let qa = query(&a, &b, req, t, end);
    let qb = query(&b, &a, req, t, end);
    let sa = left.open_authenticated(b.target, PROTOCOL).unwrap();
    let sb = right.open_authenticated(a.target, PROTOCOL).unwrap();
    let Start::Dispatch(da) = left.begin(sa, req) else {
        panic!("first read")
    };
    let Start::Dispatch(db) = right.begin(sb, req) else {
        panic!("opposing read")
    };
    assert_eq!(left.recover(sa, req.id), Outcome::Uncertain);
    assert!(matches!(
        left.begin(sa, Request { id: [9; 16], ..req }),
        Start::Known(Outcome::Full)
    ));
    // Complete in reverse order, discard delivery, and retire both sessions.
    assert_eq!(right.complete(db), Outcome::Value(2));
    assert_eq!(left.complete(da), Outcome::Value(1));
    assert!(left.close(sa) && right.close(sb));
    assert_eq!(left.recover(sa, req.id), Outcome::Closed);
    assert_eq!(
        qa.reply(a.target, &a, Access::Allowed, lost, None),
        Reply::Unverified
    );
    assert_eq!(
        routes.revalidate(&old, &ra, lost),
        Err(RouteError::Deadline)
    );
    routes
        .replace(vec![hint(&b, lost, end), hint(&a, lost, end)], lost)
        .unwrap();
    assert_eq!(
        routes.revalidate(&other, &rb, lost),
        Err(RouteError::StaleSnapshot)
    );
    for binding in [&ra, &rb] {
        let fresh = routes.select(binding, &policy, lost, end).unwrap();
        routes.revalidate(&fresh, binding, lost).unwrap();
    }
    let fresh_a = left.open_authenticated(b.target, PROTOCOL).unwrap();
    let fresh_b = right.open_authenticated(a.target, PROTOCOL).unwrap();
    // Only a confirmed fixture read establishes historical reachability here.
    assert_eq!(left.recover(fresh_a, req.id), Outcome::Value(1));
    assert_eq!(right.recover(fresh_b, req.id), Outcome::Value(2));
    let right_saved = Some(Receipt {
        binding: qb.binding(),
        state: State::Verified(true),
    });
    assert_eq!(
        qb.reply(b.target, &b, Access::Allowed, lost, right_saved),
        Reply::Reachable
    );
    assert_eq!(
        qa.reply(a.target, &a, Access::Allowed, lost, right_saved),
        Reply::Unverified
    );
    let saved = Some(Receipt {
        binding: qa.binding(),
        state: State::Verified(true),
    });
    assert_eq!(
        qa.reply(a.target, &a, Access::Allowed, lost, saved),
        Reply::Reachable
    );
    assert_eq!(
        qb.reply(b.target, &b, Access::Allowed, lost, saved),
        Reply::Unverified
    );
    assert!(right.revoke(a.target, Capability::ReadFixture));
    assert_eq!(right.recover(fresh_b, req.id), Outcome::Denied);
    assert_eq!(
        qb.reply(b.target, &b, Access::Denied, lost, right_saved),
        Reply::Denied
    );
    assert_eq!(
        qa.reply(a.target, &a, Access::Allowed, end, saved),
        Reply::Expired
    );
    assert!(left.close(fresh_a) && right.close(fresh_b));
}
