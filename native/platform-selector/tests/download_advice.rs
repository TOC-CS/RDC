use rdc_platform_selector::download_advice::advise;
use serde_json::{json, Value};

fn browser(os: Value, arch: Value) -> Value {
    json!({"browser":{"os":os,"arch":arch},"target":{"kind":"this_device"}})
}

fn check_hold(result: &Value) {
    assert_eq!(result["mode"], "download_planning_only");
    assert_eq!(result["production_download_available"], false);
    assert_eq!(result["install_authorized"], false);
    assert_eq!(result["pairing_authorized"], false);
    assert_eq!(result["download_url"], Value::Null);
    assert_eq!(result["manual_platforms"].as_array().unwrap().len(), 8);
    assert_eq!(
        result["manual_device_families"].as_array().unwrap().len(),
        16
    );
}

#[test]
fn mac_browser_hint_does_not_guess_native_cpu_or_release() {
    let result = advise(&browser(json!("macos"), json!("x86_64"))).unwrap();
    check_hold(&result);
    assert_eq!(result["reason"], "browser_platform_advisory");
    assert_eq!(result["platform"], "macos");
    assert_eq!(result["architecture_hint"], "x86_64");
    assert_eq!(result["requires_native_preflight"], true);
    let rows = result["platform_targets"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().any(|r| r["arch"] == "aarch64"));
    assert!(rows.iter().any(|r| r["arch"] == "x86_64"));
}

#[test]
fn absent_or_unknown_browser_signals_keep_manual_choices() {
    for os in [Value::Null, json!("unknown"), json!("unrecognized")] {
        let result = advise(&browser(os, json!("aarch64"))).unwrap();
        check_hold(&result);
        assert_eq!(result["reason"], "choose_platform");
        assert_eq!(result["platform"], Value::Null);
        assert_eq!(result["architecture_hint"], Value::Null);
        assert_eq!(result["platform_targets"], json!([]));
    }
}

#[test]
fn misleading_arch_hint_is_discarded_without_substitution() {
    let result = advise(&browser(json!("ios"), json!("x86_64"))).unwrap();
    check_hold(&result);
    assert_eq!(result["platform"], "ios");
    assert_eq!(result["architecture_hint"], Value::Null);
    assert_eq!(result["platform_targets"].as_array().unwrap().len(), 1);
    assert_eq!(result["requires_native_preflight"], true);
}

#[test]
fn manual_target_overrides_downloading_host_without_abi_guess() {
    let result = advise(&json!({"browser":{"os":"macos","arch":"aarch64"},"target":{"kind":"platform","os":"windows","arch":"x86_64"}})).unwrap();
    check_hold(&result);
    assert_eq!(result["reason"], "manual_platform_advisory");
    assert_eq!(result["platform"], "windows");
    assert_eq!(result["architecture_hint"], Value::Null);
    let rows = result["platform_targets"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r["arch"] == "x86_64"));
}

#[test]
fn explicit_incompatible_platform_arch_does_not_fallback() {
    let result = advise(&json!({"browser":{"os":"macos","arch":"aarch64"},"target":{"kind":"platform","os":"ios","arch":"x86_64"}})).unwrap();
    check_hold(&result);
    assert_eq!(result["reason"], "no_planned_target");
    assert_eq!(result["platform_targets"], json!([]));
}

#[test]
fn remote_profiles_keep_native_companion_adapter_and_restricted_boundaries() {
    for (id, disposition, reason) in [
        (
            "android-tv-play-companion",
            "companion_setup_required",
            "device_setup_advisory",
        ),
        (
            "android-tv-controller-adapter",
            "adapter_only",
            "device_setup_advisory",
        ),
        (
            "fire-os-adb-dev-test",
            "dev_test_only",
            "developer_test_only",
        ),
        (
            "roku-ecp-restricted",
            "restricted",
            "restricted_device_route",
        ),
    ] {
        let result = advise(&json!({"browser":{"os":"windows","arch":"x86_64"},"target":{"kind":"device_profile","id":id}})).unwrap();
        check_hold(&result);
        assert_eq!(result["reason"], reason);
        assert_eq!(result["device_profile"]["disposition"], disposition);
        assert_eq!(result["platform_targets"], json!([]));
        assert_eq!(result["platform"], Value::Null);
        assert_eq!(result["requires_target_observation"], true);
    }
}

#[test]
fn invalid_requests_fail_closed() {
    for request in [
        json!({}),
        json!({"browser":{"os":"macos","arch":"aarch64","user_agent":"unneeded"},"target":{"kind":"this_device"}}),
        json!({"browser":{"os":"macos","arch":64},"target":{"kind":"this_device"}}),
        json!({"browser":{"os":null,"arch":null},"target":{"kind":"platform","os":"unknown","arch":null}}),
        json!({"browser":{"os":null,"arch":null},"target":{"kind":"device_profile","id":"not-a-profile"}}),
        json!({"browser":{"os":null,"arch":null},"target":{"kind":"this_device","install_authorized":true}}),
    ] {
        assert!(
            advise(&request).is_err(),
            "invalid input accepted: {request}"
        );
    }
}

#[test]
fn public_advice_never_leaks_development_artifact_or_host_private_paths() {
    let result = advise(&browser(json!("windows"), Value::Null)).unwrap();
    check_hold(&result);
    let serialized = result.to_string();
    for forbidden in [
        ".zip",
        ".tar.gz",
        ".whl",
        "/Users/",
        "/Volumes/",
        "https://",
        "sha256",
        "candidate_artifacts",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "unexpected public artifact field: {forbidden}"
        );
    }
    assert!(result["platform_targets"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["release_qualified"] == false && r["install_authorized"] == false));
}

#[test]
fn all_catalog_profiles_and_host_targets_are_reachable() {
    let hosts: Value = serde_json::from_str(include_str!("../planned-targets.json")).unwrap();
    let extension: Value = serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/extension.json"
    ))
    .unwrap();
    let mut host_ids = std::collections::BTreeSet::new();
    let overview = advise(&browser(Value::Null, Value::Null)).unwrap();
    for os in overview["manual_platforms"].as_array().unwrap() {
        let response = advise(&json!({"browser":{"os":null,"arch":null},"target":{"kind":"platform","os":os,"arch":null}})).unwrap();
        check_hold(&response);
        for row in response["platform_targets"].as_array().unwrap() {
            assert!(host_ids.insert(row["target_id"].as_str().unwrap().to_owned()));
        }
    }
    let expected: std::collections::BTreeSet<_> = hosts["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(host_ids, expected);
    for profile in extension["profiles"].as_array().unwrap() {
        let response = advise(&json!({"browser":{"os":null,"arch":null},"target":{"kind":"device_profile","id":profile["id"]}})).unwrap();
        check_hold(&response);
        assert_eq!(response["device_profile"]["profile_id"], profile["id"]);
        assert_eq!(
            response["device_profile"]["disposition"],
            profile["planned_disposition"]
        );
        assert_eq!(
            response["device_profile"]["selection_scope"],
            profile["selection_scope"]
        );
    }
}

#[test]
fn actual_cli_accepts_advice_and_rejects_oversized_or_malformed_input() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    fn run(input: &[u8]) -> std::process::Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rdc-platform-selector"))
            .arg("--download-advice")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }
    let request = browser(json!("macos"), json!("aarch64"));
    let output = run(request.to_string().as_bytes());
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        advise(&request).unwrap()
    );
    for input in [b"not JSON".to_vec(), vec![b' '; 4097]] {
        let output = run(&input);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn device_advice_identifies_installation_location_without_authorizing_it() {
    for (id, kind, location, native_requirement) in [
        (
            "desktop-existing-host",
            "native_peer",
            "selected_native_host",
            "required",
        ),
        (
            "mobile-existing-companion",
            "companion",
            "profile_specific_companion",
            "profile_specific",
        ),
        (
            "android-tv-controller-adapter",
            "controller_adapter",
            "qualified_controller_host",
            "not_required_for_approved_adapter_route",
        ),
        (
            "television-external-bridge",
            "external_bridge",
            "qualified_external_bridge",
            "not_required_for_approved_adapter_route",
        ),
    ] {
        let result = advise(&json!({"browser":{"os":"macos","arch":"aarch64"},"target":{"kind":"device_profile","id":id}})).unwrap();
        check_hold(&result);
        let route = &result["device_profile"]["package_route"];
        assert_eq!(route["kind"], kind, "{id}");
        assert_eq!(route["installation_location"], location, "{id}");
        assert_eq!(
            route["target_native_install_requirement"], native_requirement,
            "{id}"
        );
        assert_eq!(
            route["requires_installation_host_qualification"], true,
            "{id}"
        );
        assert_eq!(
            route["production_route_status"], "planned_unqualified",
            "{id}"
        );
        assert_eq!(route["install_authorized"], false, "{id}");
    }
}

#[test]
fn missing_host_bindings_never_imply_any_host_or_browser_fallback() {
    let result = advise(&json!({"browser":{"os":"windows","arch":"x86_64"},"target":{"kind":"device_profile","id":"android-tv-controller-adapter"}})).unwrap();
    let route = &result["device_profile"]["package_route"];
    assert_eq!(
        route["host_binding_status"],
        "requires_explicit_host_binding"
    );
    assert_eq!(route["planned_host_target_ids"], json!([]));
    assert_eq!(result["platform_targets"], json!([]));
    assert_eq!(result["platform"], Value::Null);
    assert_eq!(
        route["next_action"],
        "identify_controller_and_target_interface"
    );
    let result = advise(&json!({"browser":{"os":"windows","arch":"x86_64"},"target":{"kind":"device_profile","id":"carplay-phone-companion"}})).unwrap();
    let route = &result["device_profile"]["package_route"];
    assert_eq!(
        route["host_binding_status"],
        "planned_host_references_available"
    );
    assert_eq!(
        route["planned_host_target_ids"],
        json!(["ios-aarch64-companion"])
    );
    assert_eq!(route["installation_location"], "profile_specific_companion");
}

#[test]
fn restricted_and_developer_routes_have_no_production_package_path() {
    for (id, status) in [
        ("roku-ecp-restricted", "blocked_restricted"),
        ("roku-app-research", "blocked_restricted"),
        ("fire-os-adb-dev-test", "developer_test_only"),
        ("vega-virtual-dev-test", "developer_test_only"),
    ] {
        let result = advise(&json!({"browser":{"os":"linux","arch":"aarch64"},"target":{"kind":"device_profile","id":id}})).unwrap();
        check_hold(&result);
        let route = &result["device_profile"]["package_route"];
        assert_eq!(route["production_route_status"], status);
        assert_eq!(route["installation_location"], Value::Null);
        assert_eq!(route["planned_host_target_ids"], json!([]));
        assert_eq!(route["planned_package_formats"], json!([]));
        assert_eq!(route["host_binding_status"], "no_production_route");
        assert_eq!(route["requires_installation_host_qualification"], false);
    }
}

#[test]
fn all_profile_route_advice_matches_existing_plans_without_new_artifact_claims() {
    let extension: Value = serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/extension.json"
    ))
    .unwrap();
    let mut unresolved = 0;
    let mut blocked = 0;
    for plan in extension["profiles"].as_array().unwrap() {
        let id = &plan["id"];
        let result = advise(
            &json!({"browser":{"os":null,"arch":null},"target":{"kind":"device_profile","id":id}}),
        )
        .unwrap();
        check_hold(&result);
        let route = &result["device_profile"]["package_route"];
        assert_eq!(route["kind"], plan["role"]);
        assert_eq!(route["install_authorized"], false);
        assert_eq!(route["pairing_authorized"], false);
        assert_eq!(route["release_qualified"], false);
        assert_eq!(route["operation_authorized"], false);
        let status = plan["planned_disposition"].as_str().unwrap();
        if matches!(status, "restricted" | "dev_test_only") {
            blocked += 1;
            assert_eq!(route["installation_location"], Value::Null);
            assert_eq!(route["planned_package_formats"], json!([]));
        } else {
            assert_eq!(route["planned_host_target_ids"], plan["host_target_refs"]);
            assert_eq!(route["planned_package_formats"], plan["package_formats"]);
            assert_eq!(
                route["required_observations"],
                plan["required_observations"]
            );
            if plan["host_target_refs"] == json!([]) {
                unresolved += 1;
                assert_eq!(
                    route["host_binding_status"],
                    "requires_explicit_host_binding"
                );
            }
        }
        let output = result.to_string();
        for forbidden in [
            "/Users/",
            "/Volumes/",
            ".whl",
            ".tar.gz",
            "https://",
            "sha256",
            "candidate_artifacts",
        ] {
            assert!(
                !output.contains(forbidden),
                "private artifact data leaked: {forbidden}"
            );
        }
    }
    assert_eq!(blocked, 8);
    assert_eq!(unresolved, 40);
}
