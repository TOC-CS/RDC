use rdc_platform_selector::controller_setup::recognize;
use serde_json::{json, Value};

fn rules() -> Value {
    serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/controller-interface-rules.json"
    ))
    .unwrap()
}
fn observe(platform: &str, class: &str, interface: &str, evidence: &str) -> Value {
    json!({
        "schema":1,"scope":"controller_setup_observation",
        "platform_family":platform,"device_class":class,
        "vendor":"Fixture Manufacturer","model":"Fixture Vehicle","firmware":"fixture-1",
        "interface":interface,"evidence":evidence,
        "discovery_approved":true,"policy_permitted":true,
        "channel":"production","developer_entitlement":"not_applicable",
        "commands":["vehicle.media.play","vehicle.media.pause","vehicle.climate.set_temperature",
            "vehicle.charge.set_limit","vehicle.console.open_settings","vehicle.console.app_install",
            "vehicle.software.schedule_update","vehicle.diagnostics.clear_codes",
            "vehicle.drive.start","vehicle.steering.set","vehicle.brake.apply",
            "vehicle.adas.disable","vehicle.raw_bus.send","vehicle.bms.write"],
        "events":["vehicle.media.event","vehicle.diagnostics.sample"],
        "states":["vehicle.media.state","vehicle.climate.state","vehicle.charge.state",
            "vehicle.battery.soc","vehicle.range.estimate","vehicle.diagnostics.codes",
            "vehicle.diagnostics.readiness","vehicle.maintenance.status","vehicle.software.status",
            "vehicle.console.settings","vehicle.console.app_inventory","vehicle.motion.state"],
        "feedback":"state_confirmed"
    })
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
}
fn match_profile(o: &Value, id: &str) -> Value {
    let v = recognize(o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "matched");
    assert_eq!(v["profile_id"], id);
    v
}
fn contains(v: &Value, key: &str, id: &str) -> bool {
    v[key].as_array().unwrap().contains(&json!(id))
}
#[test]
fn carplay_wired_and_wireless_are_phone_projection_only() {
    for iface in ["carplay_usb_projection", "carplay_wireless_projection"] {
        let o = observe(
            "carplay",
            "vehicle_projection",
            iface,
            "approved_phone_projection",
        );
        let v = match_profile(&o, "carplay-phone-companion");
        assert_eq!(
            v["commands"],
            json!(["vehicle.media.pause", "vehicle.media.play"])
        );
        assert!(!contains(&v, "states", "vehicle.climate.state"));
        assert!(!contains(&v, "commands", "vehicle.console.app_install"));
    }
}
#[test]
fn ultra_is_wireless_and_distinct_from_oem_integration() {
    let o = observe(
        "carplay_ultra",
        "vehicle_projection",
        "carplay_ultra_wireless",
        "approved_phone_projection",
    );
    let v = match_profile(&o, "carplay-ultra-phone-companion");
    assert!(!contains(&v, "commands", "vehicle.climate.set_temperature"));
    let mut o = o;
    o["interface"] = json!("carplay_usb_projection");
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
}
#[test]
fn android_auto_projection_and_aaos_native_are_distinct() {
    for i in [
        "android_auto_usb_projection",
        "android_auto_wireless_projection",
    ] {
        let o = observe(
            "android_auto",
            "vehicle_projection",
            i,
            "approved_phone_projection",
        );
        let v = match_profile(&o, "android-auto-phone-companion");
        assert!(!contains(&v, "commands", "vehicle.climate.set_temperature"));
    }
    let o = observe(
        "android_automotive",
        "vehicle_console",
        "aaos_app_service",
        "approved_native_app_capabilities",
    );
    let v = match_profile(&o, "aaos-native-companion");
    assert!(!contains(&v, "commands", "vehicle.climate.set_temperature"));
    assert!(!contains(&v, "commands", "vehicle.raw_bus.send"));
}
#[test]
fn tesla_read_and_control_scopes_are_separate() {
    let o = observe(
        "tesla_vehicle",
        "electric_vehicle",
        "tesla_fleet_data",
        "authorized_oem_data_scope",
    );
    let v = match_profile(&o, "tesla-fleet-read-adapter");
    assert_eq!(v["commands"], json!([]));
    assert!(contains(&v, "states", "vehicle.battery.soc"));
    let o = observe(
        "tesla_vehicle",
        "electric_vehicle",
        "tesla_fleet_comfort_charge",
        "authorized_oem_command_scope",
    );
    let v = match_profile(&o, "tesla-fleet-comfort-charge-adapter");
    assert!(contains(&v, "commands", "vehicle.climate.set_temperature"));
    assert!(contains(&v, "commands", "vehicle.charge.set_limit"));
    assert!(!contains(&v, "commands", "vehicle.drive.start"));
    assert!(!contains(
        &v,
        "commands",
        "vehicle.software.schedule_update"
    ));
}
#[test]
fn obd_routes_are_read_only_and_transport_specific() {
    for (iface, profile) in [
        ("obd_ble", "obd-ble-read-adapter"),
        ("obd_bluetooth_classic", "obd-classic-read-adapter"),
        ("obd_usb", "obd-usb-read-adapter"),
        ("obd_wifi", "obd-wifi-read-adapter"),
    ] {
        let o = observe(
            "obd_adapter",
            "diagnostic_adapter",
            iface,
            "owner_enrolled_diagnostic_adapter",
        );
        let v = match_profile(&o, profile);
        assert_eq!(v["commands"], json!([]));
        assert!(contains(&v, "states", "vehicle.diagnostics.codes"));
        assert!(!contains(&v, "states", "vehicle.battery.soc"));
    }
}
#[test]
fn console_management_is_separately_advertised() {
    let mut o = observe(
        "aftermarket_android",
        "vehicle_console",
        "authorized_console_management",
        "approved_console_management_service",
    );
    let v = match_profile(&o, "aftermarket-android-console-management");
    assert!(contains(&v, "commands", "vehicle.console.app_install"));
    assert!(!contains(&v, "commands", "vehicle.climate.set_temperature"));
    o["commands"] = json!(["vehicle.media.play"]);
    let v = match_profile(&o, "aftermarket-android-console-management");
    assert!(!contains(&v, "commands", "vehicle.console.app_install"));
}
#[test]
fn unknown_facts_and_denied_scope_block_recognition() {
    let o = observe(
        "tesla_vehicle",
        "electric_vehicle",
        "tesla_fleet_comfort_charge",
        "authorized_oem_command_scope",
    );
    for (key, value) in [
        ("model", json!("unknown")),
        ("discovery_approved", json!(false)),
        ("policy_permitted", json!(false)),
    ] {
        let mut x = o.clone();
        x[key] = value;
        let v = recognize(&x, &rules()).unwrap();
        safe(&v);
        assert_eq!(v["status"], "blocked");
        assert_eq!(v["commands"], json!([]));
    }
}
#[test]
fn generic_vehicle_bus_and_safety_control_are_not_supported() {
    let o = observe(
        "vehicle_bus",
        "vehicle_console",
        "raw_vehicle_bus",
        "approved_service_observation",
    );
    let v = recognize(&o, &rules()).unwrap();
    safe(&v);
    assert_eq!(v["status"], "blocked");
    let d = rules();
    for r in d["rules"].as_array().unwrap() {
        if !r["id"].as_str().unwrap().starts_with("auto-") {
            continue;
        }
        for action in r["commands"].as_array().unwrap() {
            let a = action.as_str().unwrap();
            assert!(![
                "vehicle.drive.",
                "vehicle.steering.",
                "vehicle.brake.",
                "vehicle.adas.",
                "vehicle.raw_bus.",
                "vehicle.bms.",
                "vehicle.security.",
                "vehicle.airbag."
            ]
            .iter()
            .any(|prefix| a.starts_with(prefix)));
            assert_ne!(a, "vehicle.diagnostics.clear_codes");
        }
    }
}
