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
 "device_class":class,"vendor":"Fixture Vendor","model":"Fixture Model","firmware":"1.0",
 "interface":interface,"evidence":evidence,"discovery_approved":true,"policy_permitted":true,
 "channel":"production","developer_entitlement":"not_applicable",
 "commands":["nav.up","nav.select","power.on","input.select","volume.set","media.play","camera.ptz"],
 "events":["remote.key_down","remote.key_up"],"states":["display.power","display.input","display.status","audio.volume","media.playback_state"],
 "feedback":"state_confirmed"})
}
fn safe(v: &Value) {
    assert_eq!(v["schema"], 1);
    assert_eq!(v["mode"], "controller_setup_planning_only");
    for k in [
        "install_authorized",
        "pairing_authorized",
        "operation_authorized",
        "automatic_replay_authorized",
    ] {
        assert_eq!(v[k], false, "{k}");
    }
}
fn block(o: &Value, reason: &str) {
    let v = recognize(o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
    assert_eq!(v["reason"], reason);
    assert!(v["rule_id"].is_null() && v["profile_id"].is_null());
    for k in ["commands", "events", "states"] {
        assert_eq!(v[k], json!([]));
    }
    assert_eq!(v["feedback"], "none");
}
#[test]
fn tv_matches_actual_platform_and_only_observed_keys() {
    let o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "matched");
    assert_eq!(v["profile_id"], "android-tv-controller-adapter");
    assert_eq!(v["commands"], json!(["media.play", "nav.select", "nav.up"]));
    assert_eq!(v["events"], json!(["remote.key_down", "remote.key_up"]));
    assert_eq!(
        v["states"],
        json!(["display.status", "media.playback_state"])
    );
}
#[test]
fn projector_ip_and_serial_are_distinct_and_bounded() {
    let o = observe(
        "vendor_specific",
        "projector",
        "pjlink",
        "approved_service_observation",
    );
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["rule_id"], "projector-pjlink");
    assert_eq!(v["commands"], json!(["input.select", "power.on"]));
    assert_eq!(v["states"], json!(["display.input", "display.power"]));
    assert_eq!(v["events"], json!([]));
    let o = observe(
        "vendor_specific",
        "projector",
        "documented_serial_remote",
        "owner_selected_bridge",
    );
    assert_eq!(
        recognize(&o, &rules()).unwrap()["rule_id"],
        "projector-serial"
    );
}
#[test]
fn ir_never_claims_readback_or_received_keys() {
    let o = observe(
        "vendor_specific",
        "tv",
        "infrared_transmit",
        "owner_selected_bridge",
    );
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["feedback"], "one_way");
    assert_eq!(v["states"], json!([]));
    assert_eq!(v["events"], json!([]));
    assert_eq!(
        v["commands"],
        json!(["input.select", "media.play", "power.on"])
    );
}
#[test]
fn physical_remote_events_do_not_create_actuation() {
    for (interface, evidence) in [
        ("usb_hid", "owner_enrolled_accessory"),
        ("bluetooth_hid", "owner_enrolled_accessory"),
        ("infrared_receive", "owner_selected_bridge"),
    ] {
        let o = observe("vendor_specific", "remote_controller", interface, evidence);
        let v = recognize(&o, &rules()).unwrap();
        safe(&v);
        assert_eq!(v["status"], "matched");
        assert_eq!(v["commands"], json!([]));
        assert_eq!(v["events"], json!(["remote.key_down", "remote.key_up"]));
        assert_eq!(v["states"], json!([]));
    }
}
#[test]
fn no_automatic_brand_fallback() {
    let mut o = observe(
        "vega_os",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    o["vendor"] = json!("Amazon");
    block(&o, "no_matching_interface");
    o["platform_family"] = json!("unknown");
    block(&o, "unknown_facts");
    o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    o["model"] = json!("unknown");
    block(&o, "unknown_facts");
}
#[test]
fn policy_scope_and_debug_gates() {
    let mut o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    o["discovery_approved"] = json!(false);
    block(&o, "discovery_not_approved");
    o["discovery_approved"] = json!(true);
    o["policy_permitted"] = json!(false);
    block(&o, "policy_restricted");
    let o = observe("roku_os", "tv", "roku_ecp", "approved_service_observation");
    block(&o, "restricted_interface");
    let mut o = observe("fire_os", "tv", "adb_dev", "explicit_developer_test");
    block(&o, "debug_only");
    o["channel"] = json!("developer_test");
    o["developer_entitlement"] = json!("expired");
    block(&o, "entitlement_invalid");
    o["developer_entitlement"] = json!("valid");
    o["commands"] = json!(["dev.app_test"]);
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["disposition"], "dev_test_only");
}
#[test]
fn feedback_requires_observed_state() {
    let mut o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    o["states"] = json!([]);
    assert_eq!(recognize(&o, &rules()).unwrap()["feedback"], "acknowledged");
    o["states"] = json!(["display.status"]);
    o["feedback"] = json!("one_way");
    let v = recognize(&o, &rules()).unwrap();
    assert_eq!(v["states"], json!([]));
    assert_eq!(v["feedback"], "one_way");
    o["commands"] = json!([]);
    o["events"] = json!([]);
    block(&o, "no_observed_capabilities");
}
#[test]
fn invalid_observation_and_nonmatching_rule_are_not_ignored() {
    let o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    for (k, v) in [
        ("commands", json!(["nav.up", "nav.up"])),
        ("events", json!(["raw/command"])),
        ("feedback", json!("always_confirmed")),
        ("model", json!(" ")),
        ("scope", json!("production")),
        ("extra", json!(true)),
    ] {
        let mut x = o.clone();
        x[k] = v;
        assert!(recognize(&x, &rules()).is_err(), "{k}");
    }
    let mut r = rules();
    let clone = r["rules"][0].clone();
    r["rules"].as_array_mut().unwrap().push(clone);
    assert!(recognize(&o, &r).is_err());
    let mut r = rules();
    let mut clone = r["rules"][0].clone();
    clone["id"] = json!("different-id");
    r["rules"].as_array_mut().unwrap().push(clone);
    assert!(recognize(&o, &r).is_err());
    let mut r = rules();
    r["rules"][8]["states"] = json!(["display.power"]);
    assert!(recognize(&o, &r).is_err());
}
#[test]
fn all_rules_are_valid_and_reference_current_profiles() {
    let r = rules();
    let ext: Value = serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/extension.json"
    ))
    .unwrap();
    for row in r["rules"].as_array().unwrap() {
        let p = ext["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == row["profile_id"])
            .unwrap();
        assert_eq!(p["platform_family"], row["platform_family"]);
        assert_eq!(p["planned_disposition"], row["disposition"]);
        assert_eq!(p["selection_scope"], "remote_device");
        let mut o = observe(
            row["platform_family"].as_str().unwrap(),
            row["device_classes"][0].as_str().unwrap(),
            row["interface"].as_str().unwrap(),
            row["evidence"].as_str().unwrap(),
        );
        o["commands"] = row["commands"].clone();
        o["events"] = row["events"].clone();
        o["states"] = row["states"].clone();
        o["channel"] = row["channel"].clone();
        o["developer_entitlement"] = json!("valid");
        o["feedback"] = row["max_feedback"].clone();
        let v = recognize(&o, &r).unwrap();
        safe(&v);
        if row["disposition"] == "restricted" {
            assert_eq!(v["status"], "blocked");
        } else {
            assert_eq!(v["status"], "matched");
            assert_eq!(v["rule_id"], row["id"]);
        }
    }
}

#[test]
fn channel_settings_apps_and_cache_require_explicit_observation() {
    let mut o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    o["commands"] = json!([
        "channel.tune",
        "settings.open",
        "settings.set",
        "app.list",
        "app.install",
        "app.uninstall",
        "app.cache_clear"
    ]);
    o["states"] = json!(["channel.current", "app.inventory", "app.cache_bytes"]);
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(
        v["commands"],
        json!([
            "app.cache_clear",
            "app.install",
            "app.list",
            "app.uninstall",
            "channel.tune",
            "settings.open",
            "settings.set"
        ])
    );
    assert_eq!(
        v["states"],
        json!(["app.cache_bytes", "app.inventory", "channel.current"])
    );
    let o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    let v = recognize(&o, &rules()).unwrap();
    for k in [
        "channel.tune",
        "settings.set",
        "app.install",
        "app.uninstall",
        "app.cache_clear",
    ] {
        assert!(!v["commands"].as_array().unwrap().contains(&json!(k)));
    }
}
#[test]
fn one_way_keys_never_imply_direct_tuning_or_management() {
    let mut o = observe(
        "vendor_specific",
        "tv",
        "infrared_transmit",
        "owner_selected_bridge",
    );
    o["commands"] = json!([
        "remote.digit_2",
        "channel.tune",
        "app.uninstall",
        "app.cache_clear",
        "settings.set"
    ]);
    o["states"] = json!(["channel.current", "app.inventory"]);
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["commands"], json!(["remote.digit_2"]));
    assert_eq!(v["states"], json!([]));
    assert_eq!(v["feedback"], "one_way");
}
#[test]
fn developer_catalog_never_expands_to_production_or_system_navigation() {
    let o = observe(
        "android_tv",
        "tv",
        "documented_ip_remote",
        "approved_service_observation",
    );
    for (field, value) in [
        ("channel", json!("production")),
        ("requires_valid_entitlement", json!(false)),
        ("commands", json!(["nav.up"])),
    ] {
        let mut r = rules();
        let x = r["rules"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["id"] == "fire-adb-test")
            .unwrap();
        x[field] = value;
        assert!(recognize(&o, &r).is_err());
    }
    let mut x = o.clone();
    x["model"] = json!("UNKNOWN");
    block(&x, "unknown_facts");
}
