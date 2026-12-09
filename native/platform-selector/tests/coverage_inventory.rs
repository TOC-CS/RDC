//! Planning catalog drift gate; not a production release verifier.
use serde_json::{json, Value};

const HOSTS: &str = include_str!("../planned-targets.json");
const PROFILES: &str = include_str!("../plans/unified-device-packaging-v1/extension.json");
const INVENTORY: &str =
    include_str!("../plans/unified-device-packaging-v1/installer-coverage-inventory.json");

fn inventory() -> Value {
    serde_json::from_str(INVENTORY).unwrap()
}

fn require(condition: bool, reason: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(reason.to_owned())
    }
}

fn rows(value: &Value) -> Result<&Vec<Value>, String> {
    value
        .as_array()
        .ok_or_else(|| "expected row array".to_owned())
}

fn indexed<'a>(
    value: &'a Value,
    key: &str,
) -> Result<std::collections::BTreeMap<&'a str, &'a Value>, String> {
    let mut result = std::collections::BTreeMap::new();
    for row in rows(value)? {
        let id = row[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("missing {key}"))?;
        require(result.insert(id, row).is_none(), "duplicate ID")?;
    }
    Ok(result)
}

fn digest(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn flags_false(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "install_authorized"
                        | "release_qualified"
                        | "production_release_qualified"
                        | "publisher_identity_verified"
                        | "publisher_signature_verified"
                        | "pairing_authorized"
                        | "operation_authorized"
                ) {
                    require(
                        child.as_bool() == Some(false),
                        "planning evidence asserts authority",
                    )?;
                }
                flags_false(child)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                flags_false(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate(hosts: &str, profiles: &str, inventory: &Value) -> Result<(), String> {
    let host_plan: Value = serde_json::from_str(hosts).map_err(|e| e.to_string())?;
    let profile_plan: Value = serde_json::from_str(profiles).map_err(|e| e.to_string())?;
    require(
        inventory["schema"].as_u64() == Some(1)
            && host_plan["schema"].as_u64() == Some(1)
            && profile_plan["schema"].as_u64() == Some(1),
        "unsupported planning schema",
    )?;
    require(
        inventory["scope"] == "installer_catalog_coverage_inventory_not_release_manifest",
        "wrong inventory scope",
    )?;
    require(
        inventory["base_host_manifest_sha256"].as_str() == Some(digest(hosts).as_str()),
        "host plan digest mismatch",
    )?;
    require(
        inventory["base_unified_profiles_sha256"].as_str() == Some(digest(profiles).as_str()),
        "device plan digest mismatch",
    )?;
    for key in [
        "single_shared_product",
        "existing_single_optional_vps",
        "standalone_and_equip",
    ] {
        require(
            inventory[key].as_bool() == Some(true),
            "shared product invariant missing",
        )?;
    }
    for key in ["install_authorized", "production_release_qualified"] {
        require(
            inventory[key].as_bool() == Some(false),
            "missing root no-authority flag",
        )?;
    }
    flags_false(inventory)?;
    let planned_hosts = indexed(&host_plan["targets"], "id")?;
    let catalog_hosts = indexed(&inventory["host_targets"], "target_id")?;
    require(
        planned_hosts.keys().eq(catalog_hosts.keys()),
        "host coverage mismatch",
    )?;
    let planned_profiles = indexed(&profile_plan["profiles"], "id")?;
    let catalog_profiles = indexed(&inventory["device_profiles"], "profile_id")?;
    require(
        planned_profiles.keys().eq(catalog_profiles.keys()),
        "device coverage mismatch",
    )?;
    let families = profile_plan["family_registry"]
        .as_object()
        .ok_or("missing family registry")?;
    let artifacts = inventory["candidate_artifacts"]
        .as_object()
        .ok_or("missing candidate artifact map")?;
    require(
        artifacts.values().all(Value::is_object),
        "invalid artifact record",
    )?;
    let mut referenced_families = std::collections::BTreeSet::new();
    let mut mac_lifecycle = 0u64;
    let mut linux_staging = 0u64;
    for (id, row) in &catalog_hosts {
        for key in ["release_qualified", "install_authorized"] {
            require(
                row[key].as_bool() == Some(false),
                "missing host no-authority flag",
            )?;
        }
        require(
            row["next_gate"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            "missing host next gate",
        )?;
        let status = row["status"].as_str().ok_or("missing host status")?;
        let refs = rows(&row["evidence_refs"])?;
        let mut seen = std::collections::BTreeSet::new();
        for value in refs {
            let key = value.as_str().ok_or("invalid evidence reference")?;
            require(
                artifacts.contains_key(key) && seen.insert(key),
                "unknown or duplicate evidence reference",
            )?;
        }
        match status {
            "planned" => require(refs.is_empty(), "planned host has unexpected evidence")?,
            "development_archive_rehearsed"
            | "full_runtime_offline_qualification_payload_prepared"
            | "development_archive_staged_on_native_host"
            | "dependency_payload_prepared" => {
                require(!refs.is_empty(), "non-planned host lacks evidence")?
            }
            _ => return Err("unknown host status".to_owned()),
        }
        let os = planned_hosts[id]["os"].as_str();
        if status == "development_archive_rehearsed" && os == Some("macos") {
            mac_lifecycle += 1;
        }
        if status == "development_archive_staged_on_native_host" && os == Some("linux") {
            linux_staging += 1;
        }
    }
    for (id, row) in &catalog_profiles {
        let plan = planned_profiles[id];
        for key in ["release_qualified", "install_authorized"] {
            require(
                row[key].as_bool() == Some(false),
                "missing profile no-authority flag",
            )?;
        }
        for key in ["family_id", "platform_family", "package_formats"] {
            require(
                !plan[key].is_null() && row[key] == plan[key],
                "profile metadata mismatch",
            )?;
        }
        let family = row["family_id"].as_str().ok_or("invalid family ID")?;
        require(families.contains_key(family), "unknown family")?;
        referenced_families.insert(family);
        require(
            row["disposition"].as_str().is_some()
                && row["disposition"] == plan["planned_disposition"],
            "profile disposition mismatch",
        )?;
        let expected = match (
            plan["qualification"]["status"].as_str(),
            plan["planned_disposition"].as_str(),
        ) {
            (Some("planned"), Some("dev_test_only")) => "dev_test_only_planned",
            (
                Some("planned"),
                Some("native_install_candidate" | "adapter_only" | "companion_setup_required"),
            ) => "planned",
            (Some("restricted"), Some("restricted")) => "restricted",
            _ => return Err("unknown planning disposition/status combination".to_owned()),
        };
        require(
            row["status"].as_str() == Some(expected),
            "profile status mismatch",
        )?;
    }
    require(
        referenced_families.len() == families.len(),
        "family coverage mismatch",
    )?;
    for (key, expected) in [
        ("host_targets", catalog_hosts.len() as u64),
        ("device_profiles", catalog_profiles.len() as u64),
        ("device_families", families.len() as u64),
        ("production_qualified_installers", 0),
        ("actual_macos_runtime_lifecycle_targets", mac_lifecycle),
        ("actual_linux_runtime_staging_targets", linux_staging),
    ] {
        require(
            inventory["counts"][key].as_u64() == Some(expected),
            "inventory count mismatch",
        )?;
    }
    let gates = rows(&inventory["release_gate_order"])?;
    require(
        !gates.is_empty()
            && gates
                .iter()
                .all(|g| g.as_str().is_some_and(|s| !s.trim().is_empty())),
        "missing release gates",
    )?;
    Ok(())
}

#[test]
fn committed_inventory_matches_both_pinned_plans() {
    validate(HOSTS, PROFILES, &inventory()).unwrap();
}

#[test]
fn rejects_stale_plan_pins() {
    assert!(validate(&format!("{HOSTS}\n"), PROFILES, &inventory()).is_err());
    assert!(validate(HOSTS, &format!("{PROFILES}\n"), &inventory()).is_err());
}

#[test]
fn rejects_missing_duplicate_and_unknown_host_rows() {
    for mutation in 0..3 {
        let mut i = inventory();
        let rows = i["host_targets"].as_array_mut().unwrap();
        match mutation {
            0 => {
                rows.pop();
            }
            1 => {
                rows[1] = rows[0].clone();
            }
            _ => {
                rows[0]["target_id"] = json!("unknown-host");
            }
        }
        assert!(
            validate(HOSTS, PROFILES, &i).is_err(),
            "host mutation {mutation}"
        );
    }
}

#[test]
fn rejects_missing_duplicate_and_unknown_device_profiles() {
    for mutation in 0..3 {
        let mut i = inventory();
        let rows = i["device_profiles"].as_array_mut().unwrap();
        match mutation {
            0 => {
                rows.pop();
            }
            1 => {
                rows[1] = rows[0].clone();
            }
            _ => {
                rows[0]["profile_id"] = json!("unknown-profile");
            }
        }
        assert!(
            validate(HOSTS, PROFILES, &i).is_err(),
            "profile mutation {mutation}"
        );
    }
}

#[test]
fn rejects_profile_metadata_and_disposition_drift() {
    for (key, val) in [
        ("family_id", json!("DEV-99")),
        ("platform_family", json!("unknown")),
        ("package_formats", json!([])),
        ("disposition", json!("restricted")),
        ("status", json!("released")),
    ] {
        let mut i = inventory();
        i["device_profiles"][0][key] = val;
        assert!(
            validate(HOSTS, PROFILES, &i).is_err(),
            "profile field {key}"
        );
    }
}

#[test]
fn rejects_missing_and_unknown_evidence_references() {
    let mut i = inventory();
    i["host_targets"][1]["evidence_refs"] = json!(["nonexistent"]);
    assert!(validate(HOSTS, PROFILES, &i).is_err());
    i["host_targets"][1]["evidence_refs"] = json!([]);
    assert!(validate(HOSTS, PROFILES, &i).is_err());
}

#[test]
fn rejects_unqualified_download_promotion() {
    for (key, val) in [
        ("install_authorized", json!(true)),
        ("production_release_qualified", json!(true)),
    ] {
        let mut i = inventory();
        i[key] = val;
        assert!(validate(HOSTS, PROFILES, &i).is_err());
    }
    for array in ["host_targets", "device_profiles"] {
        for flag in ["install_authorized", "release_qualified"] {
            let mut i = inventory();
            i[array][0][flag] = json!(true);
            assert!(validate(HOSTS, PROFILES, &i).is_err());
            i[array][0].as_object_mut().unwrap().remove(flag);
            assert!(validate(HOSTS, PROFILES, &i).is_err());
        }
    }
    let mut i = inventory();
    i["candidate_artifacts"]["linux-x64-integrated-desktop-held"]["release_qualified"] =
        json!(true);
    assert!(validate(HOSTS, PROFILES, &i).is_err());
}

#[test]
fn rejects_invalid_counts_and_missing_release_gates() {
    for key in [
        "host_targets",
        "device_profiles",
        "device_families",
        "production_qualified_installers",
    ] {
        let mut i = inventory();
        i["counts"][key] = json!(999);
        assert!(validate(HOSTS, PROFILES, &i).is_err(), "count {key}");
    }
    let mut i = inventory();
    i["release_gate_order"] = json!([]);
    assert!(validate(HOSTS, PROFILES, &i).is_err());
}
