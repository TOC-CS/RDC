use rdc_platform_selector::controller_setup::recognize;
use serde_json::{json, Value};

fn rules() -> Value {
    serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/controller-interface-rules.json"
    ))
    .unwrap()
}
fn observe(platform: &str, class: &str, interface: &str, evidence: &str) -> Value {
    json!({"schema":1,"scope":"controller_setup_observation","platform_family":platform,
        "device_class":class,"vendor":"Fixture Vendor","model":"Fixture Model","firmware":"fixture-1",
        "interface":interface,"evidence":evidence,"discovery_approved":true,"policy_permitted":true,
        "channel":"production","developer_entitlement":"not_applicable",
        "commands":["camera.capture","camera.record_start","camera.record_stop","camera.exposure_set",
            "gimbal.orientation_set","media.copy_verified","production.preview_select",
            "production.program_select","production.record_start","production.record_stop",
            "production.stream_start","edit.project_import","edit.timeline_export","edit.render_request","edit.effect_parameter_set",
            "flight.arm","flight.takeoff","flight.waypoint_upload","flight.raw_command","flight.firmware_write"],
        "events":["aircraft.telemetry_sample","camera.recording_event","production.tally_event"],
        "states":["aircraft.health","aircraft.battery","aircraft.link","aircraft.flight_state","aircraft.pilot_authority",
            "camera.status","camera.preview","camera.recording_status","gimbal.orientation","media.inventory",
            "production.preview","production.tally","production.status","production.recording_status",
            "edit.project_status","edit.render_status","edit.effect_status"],
        "feedback":"state_confirmed"})
}
fn safe(v: &Value) {
    for k in [
        "install_authorized",
        "pairing_authorized",
        "operation_authorized",
        "automatic_replay_authorized",
    ] {
        assert_eq!(v[k], false, "{k}");
    }
    assert!(!v["commands"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x.as_str().unwrap().starts_with("flight.")));
}
fn matched(o: &Value, profile: &str) -> Value {
    let v = recognize(o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "matched");
    assert_eq!(v["profile_id"], profile);
    v
}
#[test]
fn dji_generations_and_controller_role_are_distinct() {
    let v = matched(
        &observe(
            "dji_msdk5",
            "drone_controller",
            "dji_mobile_v5",
            "approved_sdk_capabilities",
        ),
        "dji-msdk5-companion",
    );
    assert!(v["commands"]
        .as_array()
        .unwrap()
        .contains(&json!("camera.capture")));
    matched(
        &observe(
            "dji_msdk4",
            "drone_controller",
            "dji_mobile_v4",
            "approved_sdk_capabilities",
        ),
        "dji-msdk4-legacy-companion",
    );
    let o = observe(
        "dji_msdk5",
        "aircraft",
        "dji_mobile_v4",
        "approved_sdk_capabilities",
    );
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
}
#[test]
fn parrot_mobile_and_linux_are_separate() {
    matched(
        &observe(
            "parrot_groundsdk",
            "drone_controller",
            "parrot_ground_sdk",
            "approved_sdk_capabilities",
        ),
        "parrot-ground-companion",
    );
    matched(
        &observe(
            "parrot_olympe",
            "ground_station",
            "parrot_olympe_service",
            "approved_sdk_capabilities",
        ),
        "parrot-olympe-adapter",
    );
}
#[test]
fn autopilot_and_ground_station_do_not_grant_flight_dispatch() {
    for (platform, iface, id) in [
        ("px4", "px4_mavsdk_service", "px4-companion-adapter"),
        (
            "ardupilot",
            "ardupilot_mavlink_service",
            "ardupilot-companion-adapter",
        ),
        (
            "mavlink_ground_station",
            "approved_ground_station_service",
            "mavlink-ground-station-adapter",
        ),
    ] {
        let v = matched(
            &observe(platform, "ground_station", iface, "approved_ground_service"),
            id,
        );
        assert!(v["states"]
            .as_array()
            .unwrap()
            .contains(&json!("aircraft.pilot_authority")));
    }
}
#[test]
fn raw_firmware_and_unapproved_discovery_blocked() {
    let v = recognize(
        &observe(
            "aircraft_firmware",
            "aircraft",
            "raw_aircraft_firmware",
            "approved_sdk_capabilities",
        ),
        &rules(),
    )
    .unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
    let mut o = observe(
        "dji_msdk5",
        "drone_controller",
        "dji_mobile_v5",
        "approved_sdk_capabilities",
    );
    o["discovery_approved"] = json!(false);
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["reason"], "discovery_not_approved");
}
#[test]
fn pro_camera_and_gimbal_require_exact_interface() {
    let v = matched(
        &observe(
            "canon_camera",
            "professional_camera",
            "canon_edsdk",
            "approved_sdk_capabilities",
        ),
        "canon-camera-sdk-adapter",
    );
    assert!(v["commands"]
        .as_array()
        .unwrap()
        .contains(&json!("camera.exposure_set")));
    matched(
        &observe(
            "vendor_specific",
            "gimbal",
            "documented_gimbal_api",
            "approved_sdk_capabilities",
        ),
        "professional-gimbal-adapter",
    );
    let v = recognize(
        &observe(
            "vendor_specific",
            "professional_camera",
            "raw_aircraft_firmware",
            "approved_sdk_capabilities",
        ),
        &rules(),
    )
    .unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
}
#[test]
fn switcher_and_aerocaster_paths_do_not_imply_public_stream_authority() {
    for (platform, iface, id) in [
        ("obs_studio", "obs_websocket", "obs-production-adapter"),
        ("blackmagic_atem", "atem_sdk", "atem-production-adapter"),
        (
            "roland_aerocaster",
            "approved_aerocaster_ui",
            "aerocaster-companion-route",
        ),
    ] {
        let v = matched(
            &observe(
                platform,
                "production_switcher",
                iface,
                "approved_production_service",
            ),
            id,
        );
        assert!(!v["commands"]
            .as_array()
            .unwrap()
            .contains(&json!("production.stream_start")));
    }
}
#[test]
fn editing_hosts_are_not_interchangeable() {
    for (platform, iface, id) in [
        (
            "final_cut_pro",
            "fcpxml_workflow",
            "final-cut-workflow-adapter",
        ),
        ("apple_motion", "motion_fxplug", "motion-fxplug-adapter"),
        (
            "davinci_resolve",
            "resolve_scripting",
            "resolve-scripting-adapter",
        ),
        ("premiere_pro", "premiere_uxp", "premiere-uxp-adapter"),
    ] {
        matched(
            &observe(
                platform,
                "editing_application",
                iface,
                "approved_editing_interface",
            ),
            id,
        );
    }
    let v = recognize(
        &observe(
            "apple_motion",
            "editing_application",
            "premiere_uxp",
            "approved_editing_interface",
        ),
        &rules(),
    )
    .unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
}
#[test]
fn bounded_expanded_catalog_accepts_128_rejects_129() {
    let mut r = rules();
    let mut i = r["rules"].as_array().unwrap().len();
    while i < 128 {
        let mut x = r["rules"][0].clone();
        x["id"] = json!(format!("fixture-limit-{i}"));
        x["interface"] = json!(format!("fixture-interface-{i}"));
        r["rules"].as_array_mut().unwrap().push(x);
        i += 1;
    }
    let o = observe(
        "dji_msdk5",
        "drone_controller",
        "dji_mobile_v5",
        "approved_sdk_capabilities",
    );
    assert!(recognize(&o, &r).is_ok());
    let mut x = r["rules"][0].clone();
    x["id"] = json!("fixture-extra");
    x["interface"] = json!("fixture-extra-interface");
    r["rules"].as_array_mut().unwrap().push(x);
    assert!(recognize(&o, &r).is_err());
}
