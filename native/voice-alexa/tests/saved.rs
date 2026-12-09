use rdc_connect_core::{
    device_profile::{CapabilityProfile, ConnectionMode, DeviceProfile, Support, PROFILE_SCHEMA},
    mobile_lifecycle::{
        check_mobile_start, BackgroundStart, MobileObservation, MobilePhase, MobileStart,
    },
    voice_status::{Access, Binding, Receipt, State, StatusKind},
};
use rdc_voice_alexa::{begin, Current, Missing, Turn};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const AUTH: &str = "fixture.RDC_DEVICE";
fn profile(n: u8) -> DeviceProfile {
    DeviceProfile {
        schema_version: PROFILE_SCHEMA,
        transport_peer: [1; 32],
        target: [n; 32],
        mode: ConnectionMode::CompanionBridge,
        os_family: if n == 2 { "iOS" } else { "Android" }.into(),
        os_version: "fixture".into(),
        architecture: "arm64".into(),
        device_family: "phone".into(),
        adapter_id: Some("mobile-test".into()),
        capabilities: ["app-presence", "device-reachable"]
            .iter()
            .map(|id| CapabilityProfile {
                id: id.to_string(),
                version: 1,
                support: Support::Qualified,
            })
            .collect(),
    }
}
fn current<'a>(p: &'a DeviceProfile, alias: &'a str) -> Current<'a> {
    Current {
        alias,
        binding: Binding {
            principal: [3; 32],
            target: p.target,
            original: [4; 16],
            capability: StatusKind::AppPresence,
        },
        peer: p.transport_peer,
        profile: p,
        access: Access::Allowed,
    }
}
fn intent(alias: &str, name: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"type":"IntentRequest","locale":"en-US","intent":{"name":name,
      "slots":{"device":{"name":"device","value":"PRIVATE UTTERANCE",
      "resolutions":{"resolutionsPerAuthority":[{"authority":AUTH,"status":{"code":"ER_SUCCESS_MATCH"},
        "values":[{"value":{"id":alias,"name":"PRIVATE LABEL"}}]}]}}}}})).unwrap()
}
#[test]
fn full_envelope_preserves_provider_control_events_and_rejects_bad_wrappers() {
    let now = Instant::now();
    let run = |body: &[u8]| {
        rdc_voice_alexa::begin_verified_envelope(body, AUTH, now, now, |_, _| {
            panic!("control events cannot select a device")
        })
    };
    assert!(matches!(
        run(br#"{"version":"1.0","request":{"type":"SessionEndedRequest"}}"#),
        Some(Turn::End)
    ));
    assert!(matches!(run(br#"{"version":"1.0","request":{"type":"IntentRequest","intent":{"name":"AMAZON.StopIntent"}}}"#), Some(Turn::Stop)));
    assert!(run(br#"{"version":"1.0","request":{},"request":{}}"#).is_none());
    assert!(run(br#"{"version":"2.0","request":{}}"#).is_none());
}

fn saved(c: Current<'_>, now: Instant) -> rdc_voice_alexa::Pending {
    let name = match c.binding.capability {
        StatusKind::AppPresence => "SavedAppStatusIntent",
        StatusKind::DeviceReachable => "SavedReachabilityIntent",
    };
    let request: Value = serde_json::from_slice(&intent(c.alias, name)).unwrap();
    let body =
        serde_json::to_vec(&json!({"version":"1.0","context":{},"session":{}, "request":request}))
            .unwrap();
    match rdc_voice_alexa::begin_verified_envelope(
        &body,
        AUTH,
        now,
        now + Duration::from_secs(2),
        |id, kind| {
            assert_eq!(id, c.alias);
            assert_eq!(kind, c.binding.capability);
            Ok(c)
        },
    ) {
        Some(Turn::Saved(q)) => q,
        _ => panic!("expected saved lookup"),
    }
}
fn says(v: Value, s: &str) {
    assert_eq!(
        v,
        json!({"version":"1.0","response":{"shouldEndSession":true,"outputSpeech":{"type":"PlainText","text":s}}})
    );
}
#[test]
fn lost_delivery_stays_bound_to_each_original_and_current_route() {
    let now = Instant::now();
    let a = profile(2);
    let b = profile(5);
    let x = current(&a, "iphone");
    let y = current(&b, "android_phone");
    let (q, r) = (saved(x, now), saved(y, now));
    let yes = Some(Receipt {
        binding: x.binding,
        state: State::Verified(true),
    });
    let no = Some(Receipt {
        binding: y.binding,
        state: State::Verified(false),
    });
    let reply = q.render(x, now, yes);
    says(
        reply.clone(),
        "The saved observation reported the app as installed.",
    );
    says(
        r.render(y, now, no),
        "The saved observation reported the app as not installed.",
    );
    assert_eq!(q.render(x, now + Duration::from_millis(50), yes), reply);
    for v in [
        q.render(x, now, no),
        r.render(y, now, yes),
        q.render(y, now, yes),
    ] {
        says(v, "The status could not be verified.");
    }
    let mut changed = a.clone();
    changed.adapter_id = Some("replacement".into());
    for c in [
        Current {
            profile: &changed,
            ..x
        },
        Current { alias: "ipad", ..x },
        Current {
            binding: Binding {
                principal: [6; 32],
                ..x.binding
            },
            ..x
        },
        Current {
            binding: Binding {
                original: [7; 16],
                ..x.binding
            },
            ..x
        },
    ] {
        says(q.render(c, now, yes), "The status could not be verified.");
    }
    says(
        q.render(
            Current {
                access: Access::Denied,
                ..x
            },
            now,
            yes,
        ),
        "Access denied.",
    );
    says(
        q.render(
            Current {
                access: Access::ConfirmOnScreen,
                ..x
            },
            now,
            yes,
        ),
        "Confirm on screen.",
    );
    says(
        q.render(x, now + Duration::from_secs(2), yes),
        "The status request expired.",
    );
}
#[test]
fn suspended_device_can_return_a_saved_answer_without_starting_work() {
    let now = Instant::now();
    let p = profile(5);
    let mut c = current(&p, "android_phone");
    c.binding.capability = StatusKind::DeviceReachable;
    let obs = MobileObservation {
        target: p.target,
        phase: MobilePhase::Suspended,
        background_start: BackgroundStart::Unavailable,
        sampled_at: now,
    };
    assert_eq!(
        check_mobile_start(p.target, now, Duration::from_secs(1), Some(obs)),
        MobileStart::Inactive
    );
    let mut q = saved(c, now);
    says(q.render(c, now, None), "The status could not be verified.");
    let state = |state| {
        Some(Receipt {
            binding: c.binding,
            state,
        })
    };
    says(
        q.render(c, now, state(State::Pending)),
        "The status check is pending.",
    );
    says(
        q.render(c, now, state(State::Failed)),
        "The status check failed.",
    );
    says(
        q.render(c, now, state(State::Verified(false))),
        "The saved observation reported the device as unreachable.",
    );
    q.cancel();
    assert_eq!(
        q.render(c, now, state(State::Verified(true))),
        json!({"version":"1.0","response":{"shouldEndSession":true}})
    );
}
#[test]
fn control_intents_never_read_a_device_or_echo_utterances() {
    let now = Instant::now();
    for (raw, kind) in [
        (br#"{"type":"SessionEndedRequest"}"#.to_vec(), 0),
        (intent("iphone", "AMAZON.StopIntent"), 1),
        (intent("iphone", "AMAZON.CancelIntent"), 1),
        (intent("iphone", "OtherIntent"), 2),
        (intent("iphone", "AMAZON.HelpIntent"), 2),
    ] {
        let turn = begin(&raw, AUTH, now, now, |_, _| panic!("unexpected lookup"));
        match (turn, kind) {
            (Turn::End, 0) | (Turn::Stop, 1) => (),
            (Turn::Answer(v), 2) => assert!(!v.to_string().contains("PRIVATE")),
            _ => panic!("wrong control response"),
        }
    }
}
#[test]
fn model_aliases_resolve_only_with_the_expected_capability() {
    let model: Value = serde_json::from_str(include_str!("../model/en-US.json")).unwrap();
    let lang = &model["interactionModel"]["languageModel"];
    let now = Instant::now();
    let p = profile(2);
    let c = current(&p, "iphone");
    for name in ["SavedAppStatusIntent", "SavedReachabilityIntent"] {
        assert!(lang["intents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == name && v["slots"][0]["type"] == "RDC_DEVICE"));
        for alias in lang["types"][0]["values"].as_array().unwrap() {
            let id = alias["id"].as_str().unwrap();
            let result = begin(
                &intent(id, name),
                AUTH,
                now,
                now + Duration::from_secs(1),
                |_, _| Err(Missing::Ambiguous),
            );
            let Turn::Answer(v) = result else {
                panic!("missing clarification")
            };
            assert_choice(v);
        }
    }
    for (alias, kind) in [
        ("ipad", "SavedAppStatusIntent"),
        ("iphone", "SavedReachabilityIntent"),
    ] {
        let Turn::Answer(v) = begin(
            &intent(alias, kind),
            AUTH,
            now,
            now + Duration::from_secs(1),
            |_, _| Ok(c),
        ) else {
            panic!("wrong host result accepted")
        };
        says(v, "The status could not be verified.");
    }
}
#[test]
fn stop_and_end_remain_silent_when_the_locale_changes() {
    use rdc_voice_alexa::{parse_request, Action};
    assert_eq!(
        parse_request(
            br#"{"type":"IntentRequest","locale":"en-GB","intent":{"name":"AMAZON.StopIntent"}}"#,
            AUTH
        ),
        Action::Stop
    );
    assert_eq!(
        parse_request(br#"{"type":"SessionEndedRequest","locale":"de-DE"}"#, AUTH),
        Action::End
    );
    assert_eq!(parse_request(br#"{"type":"IntentRequest","locale":"en-GB","intent":{"name":"SavedAppStatusIntent"}}"#,AUTH),Action::Unsupported);
}

#[test]
fn expired_request_does_not_resolve_an_alias() {
    let now = Instant::now();
    let Turn::Answer(reply) = begin(
        &intent("iphone", "SavedAppStatusIntent"),
        AUTH,
        now,
        now,
        |_, _| panic!("expired lookup"),
    ) else {
        panic!("missing expiry")
    };
    says(reply, "The status request expired.");
}

#[test]
fn launch_and_help_allow_a_follow_up_without_resolving_a_device() {
    let now = Instant::now();
    let launch = br#"{"type":"LaunchRequest","locale":"en-US"}"#;
    let help = intent("iphone", "AMAZON.HelpIntent");
    for request in [launch.as_slice(), help.as_slice()] {
        let Turn::Answer(reply) = begin(request, AUTH, now, now, |_, _| {
            panic!("guidance must not resolve a device")
        }) else {
            panic!("expected guidance");
        };
        assert_eq!(reply["version"], "1.0");
        let response = &reply["response"];
        assert_eq!(response["shouldEndSession"], false);
        assert_eq!(
            response["outputSpeech"],
            json!({"type":"PlainText","text":"Ask for the saved app status or last connection of a named device."})
        );
        let reprompt = &response["reprompt"]["outputSpeech"];
        assert_eq!(reprompt["type"], "PlainText");
        assert!(reprompt["text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
        assert!(!reply.to_string().contains("PRIVATE"));
    }
    assert_eq!(
        rdc_voice_alexa::stop_response(),
        json!({"version":"1.0","response":{"shouldEndSession":true}})
    );
}

fn assert_choice(v: Value) {
    let r = &v["response"];
    assert_eq!(r["shouldEndSession"], false);
    let speech = r["outputSpeech"]["text"].as_str().unwrap().to_lowercase();
    assert!(speech.contains("device") && speech.contains("question"));
    assert!(r["reprompt"]["outputSpeech"]["text"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("was ipad reachable"));
    assert!(!v.to_string().contains("PRIVATE"));
    assert!(v.get("sessionAttributes").is_none());
}

#[test]
fn device_choice_invites_a_new_complete_question_without_reusing_a_target() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(2);
    let missing =
        br#"{"type":"IntentRequest","locale":"en-US","intent":{"name":"SavedAppStatusIntent"}}"#;
    let Turn::Answer(answer) = begin(missing, AUTH, now, deadline, |_, _| panic!("no target"))
    else {
        panic!("need clarification")
    };
    assert_choice(answer);
    let p = profile(2);
    let c = current(&p, "iphone");
    let ambiguous = Current {
        access: Access::Ambiguous,
        ..c
    };
    let raw = intent("iphone", "SavedAppStatusIntent");
    let Turn::Answer(answer) = begin(&raw, AUTH, now, deadline, |_, _| Ok(ambiguous)) else {
        panic!("need clarification")
    };
    assert_choice(answer);
    let mut pending = saved(c, now);
    let record = Some(Receipt {
        binding: c.binding,
        state: State::Verified(true),
    });
    assert_choice(pending.render(ambiguous, now, record));
    pending.cancel();
    assert_eq!(
        pending.render(ambiguous, now, record),
        rdc_voice_alexa::stop_response()
    );
    let Turn::Answer(denied) = begin(&raw, AUTH, now, deadline, |_, _| Err(Missing::Denied)) else {
        panic!("expected denial")
    };
    assert_eq!(denied["response"]["shouldEndSession"], true);
    assert!(denied["response"].get("reprompt").is_none());
}

mod host_view {
    use super::*;
    use rdc_voice_alexa::{HostView, Pending};

    const UNKNOWN: &str = "The status could not be verified.";
    const INSTALLED: &str = "The saved observation reported the app as installed.";

    fn start(view: HostView<'_>, alias: &str, name: &str, now: Instant) -> Turn {
        let request: Value = serde_json::from_slice(&intent(alias, name)).unwrap();
        // Only the caller mapped by the trusted host can select a record.
        let body = json!({"version":"1.0", "context":{"principal":vec![3;32]},
            "request":request});
        view.begin_verified(
            &serde_json::to_vec(&body).unwrap(),
            AUTH,
            now,
            now + Duration::from_secs(1),
        )
        .unwrap()
    }

    fn selected(t: Turn) -> Pending {
        match t {
            Turn::Saved(q) => q,
            _ => panic!("expected a saved lookup"),
        }
    }

    fn answer(t: Turn) -> Value {
        match t {
            Turn::Answer(v) => v,
            _ => panic!("expected a fixed answer"),
        }
    }

    #[test]
    fn same_alias_in_two_accounts_and_two_capabilities_stays_distinct() {
        let now = Instant::now();
        let a = profile(2);
        let b = profile(5);
        let app = current(&a, "ipad");
        let mut other = current(&b, "ipad");
        other.binding.principal = [9; 32];
        let mut reach = app;
        reach.binding.capability = StatusKind::DeviceReachable;
        let routes = [other, reach, app];
        let receipts = [
            Receipt {
                binding: other.binding,
                state: State::Verified(false),
            },
            Receipt {
                binding: app.binding,
                state: State::Verified(true),
            },
            Receipt {
                binding: reach.binding,
                state: State::Verified(false),
            },
        ];
        let host = HostView {
            principal: Some(app.binding.principal),
            routes: &routes,
            receipts: &receipts,
        };
        let q = selected(start(host, "ipad", "SavedAppStatusIntent", now));
        says(q.render_from(host, now), INSTALLED);
        let second = HostView {
            principal: Some(other.binding.principal),
            ..host
        };
        let q2 = selected(start(second, "ipad", "SavedAppStatusIntent", now));
        says(
            q2.render_from(second, now),
            "The saved observation reported the app as not installed.",
        );
        says(q.render_from(second, now), UNKNOWN);
        let r = selected(start(host, "ipad", "SavedReachabilityIntent", now));
        says(
            r.render_from(host, now),
            "The saved observation reported the device as unreachable.",
        );
        for principal in [None, Some([0; 32]), Some([7; 32])] {
            let absent = HostView { principal, ..host };
            says(
                answer(start(absent, "ipad", "SavedAppStatusIntent", now)),
                UNKNOWN,
            );
            says(q.render_from(absent, now), UNKNOWN);
        }
    }

    #[test]
    fn recovery_reads_the_original_again_and_rechecks_the_current_grant() {
        let now = Instant::now();
        let p = profile(2);
        let c = current(&p, "ipad");
        let mut r = Receipt {
            binding: c.binding,
            state: State::Pending,
        };
        let host = HostView {
            principal: Some(c.binding.principal),
            routes: &[c],
            receipts: &[],
        };
        let mut q = selected(start(host, "ipad", "SavedAppStatusIntent", now));
        says(
            q.render_from(
                HostView {
                    receipts: &[r],
                    ..host
                },
                now,
            ),
            "The status check is pending.",
        );
        r.state = State::Verified(true);
        let fresh = HostView {
            receipts: &[r],
            ..host
        };
        let later = now + Duration::from_millis(10);
        says(q.render_from(fresh, later), INSTALLED);
        says(q.render_from(host, later), UNKNOWN);
        let mut changed = c;
        changed.binding.original = [8; 16];
        says(
            q.render_from(
                HostView {
                    routes: &[changed],
                    ..fresh
                },
                later,
            ),
            UNKNOWN,
        );
        let denied = Current {
            access: Access::Denied,
            ..c
        };
        says(
            q.render_from(
                HostView {
                    routes: &[denied],
                    ..fresh
                },
                later,
            ),
            "Access denied.",
        );
        says(
            q.render_from(fresh, now + Duration::from_secs(1)),
            "The status request expired.",
        );
        q.cancel();
        assert_eq!(
            q.render_from(fresh, later),
            rdc_voice_alexa::stop_response()
        );
    }

    #[test]
    fn ambiguous_routes_and_conflicting_observations_never_pick_the_first() {
        let now = Instant::now();
        let a = profile(2);
        let b = profile(5);
        let c = current(&a, "ipad");
        let d = current(&b, "ipad");
        let yes = Receipt {
            binding: c.binding,
            state: State::Verified(true),
        };
        let no = Receipt {
            state: State::Verified(false),
            ..yes
        };
        let host = HostView {
            principal: Some(c.binding.principal),
            routes: &[c],
            receipts: &[yes],
        };
        let q = selected(start(host, "ipad", "SavedAppStatusIntent", now));
        for routes in [[c, d], [d, c]] {
            let ambiguous = HostView {
                routes: &routes,
                ..host
            };
            assert_choice(answer(start(
                ambiguous,
                "ipad",
                "SavedAppStatusIntent",
                now,
            )));
            says(q.render_from(ambiguous, now), UNKNOWN);
        }
        for receipts in [[yes, no], [no, yes], [yes, yes]] {
            says(
                q.render_from(
                    HostView {
                        receipts: &receipts,
                        ..host
                    },
                    now,
                ),
                UNKNOWN,
            );
        }
    }
}
