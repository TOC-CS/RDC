//! Public-facing planning advice only. No artifact selection or release authority.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[path = "tv_package_delivery.rs"]
mod tv_package_delivery;

const HOSTS: &str = include_str!("../planned-targets.json");
const PROFILES: &str = include_str!("../plans/unified-device-packaging-v1/extension.json");
const INVENTORY: &str =
    include_str!("../plans/unified-device-packaging-v1/installer-coverage-inventory.json");

fn parse(raw: &str) -> Result<Value, String> {
    serde_json::from_str(raw).map_err(|_| "invalid embedded planning data".into())
}

fn digest(raw: &str) -> String {
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn optional_hint(value: &Value) -> Result<Option<&str>, String> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 32 && s.is_ascii())
        .map(Some)
        .ok_or_else(|| "invalid normalized hint".into())
}

fn index<'a>(value: &'a Value, key: &str) -> Result<BTreeMap<&'a str, &'a Value>, String> {
    let mut indexed = BTreeMap::new();
    for row in value.as_array().ok_or("invalid planning rows")? {
        let id = row[key].as_str().ok_or("invalid planning ID")?;
        if indexed.insert(id, row).is_some() {
            return Err("duplicate planning ID".into());
        }
    }
    Ok(indexed)
}

// Return only reviewed planning labels and observation names, never artifact
// filenames, private paths, package URLs or inferred compatibility. Empty
// host references require an explicit future binding, not a browser fallback.
fn package_route(
    plan: &Value,
    row: &Value,
    hosts: &BTreeMap<&str, &Value>,
    host_inventory: &BTreeMap<&str, &Value>,
) -> Result<Value, String> {
    let role = plan["role"].as_str().ok_or("missing package role")?;
    let disposition = row["disposition"].as_str().ok_or("missing disposition")?;
    let scope = plan["selection_scope"]
        .as_str()
        .ok_or("missing selection scope")?;
    if !matches!(scope, "local_host_install" | "remote_device")
        || plan["install_authorized"] != false
        || plan["pairing_authorized"] != false
        || plan["operation_authorized"] != false
        || plan["qualification"]["release_qualified"] != false
        || plan["package_formats"] != row["package_formats"]
    {
        return Err("unqualified package route mismatch".into());
    }
    let (location, native_requirement, next_action) = match (disposition, role, scope) {
        ("native_install_candidate", "native_peer", "local_host_install") => (
            "selected_native_host",
            "required",
            "select_and_observe_native_host",
        ),
        ("companion_setup_required", "companion", _) => (
            "profile_specific_companion",
            "profile_specific",
            "identify_and_verify_companion",
        ),
        ("adapter_only", "controller_adapter", "remote_device") => (
            "qualified_controller_host",
            "not_required_for_approved_adapter_route",
            "identify_controller_and_target_interface",
        ),
        ("adapter_only", "external_bridge", "remote_device") => (
            "qualified_external_bridge",
            "not_required_for_approved_adapter_route",
            "identify_bridge_and_target_interface",
        ),
        ("restricted", "companion" | "controller_adapter", "remote_device")
        | ("dev_test_only", "companion" | "controller_adapter", "remote_device") => {
            return Ok(json!({
                "kind":role,
                "production_route_status":if disposition == "restricted" {
                    "blocked_restricted"
                } else { "developer_test_only" },
                "installation_location":null,
                "target_native_install_requirement":"not_applicable",
                "host_binding_status":"no_production_route",
                "planned_host_target_ids":[],
                "planned_package_formats":[],
                "required_observations":[],
                "requires_installation_host_qualification":false,
                "next_action":if disposition == "restricted" {
                    "no_production_route"
                } else { "developer_review_only" },
                "release_qualified":false,
                "install_authorized":false,
                "pairing_authorized":false,
                "operation_authorized":false
            }));
        }
        _ => return Err("unsupported role and disposition combination".into()),
    };
    let refs = plan["host_target_refs"]
        .as_array()
        .ok_or("invalid host references")?;
    let mut seen = BTreeSet::new();
    for reference in refs {
        let id = reference.as_str().ok_or("invalid host reference")?;
        let host = hosts.get(id).ok_or("unknown planned host reference")?;
        let evidence = host_inventory.get(id).ok_or("missing host evidence")?;
        if !seen.insert(id)
            || host["id"] != id
            || evidence["release_qualified"] != false
            || evidence["install_authorized"] != false
        {
            return Err("invalid host binding evidence".into());
        }
    }
    if role == "native_peer" && refs.is_empty() {
        return Err("native route lacks planned host references".into());
    }
    // These are names of planned formats/observations, not observations
    // supplied by a device. Accept only bounded public identifier tokens.
    for field in ["package_formats", "required_observations"] {
        let values = plan[field]
            .as_array()
            .ok_or("invalid package planning labels")?;
        let mut labels = BTreeSet::new();
        if values.is_empty()
            || values.len() > 64
            || values.iter().any(|value| {
                value.as_str().is_none_or(|label| {
                    label.is_empty()
                        || label.len() > 96
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                        || !labels.insert(label)
                })
            })
        {
            return Err("invalid package planning labels".into());
        }
    }
    Ok(json!({
        "kind":role,
        "production_route_status":"planned_unqualified",
        "installation_location":location,
        "target_native_install_requirement":native_requirement,
        "host_binding_status":if refs.is_empty() {
            "requires_explicit_host_binding"
        } else { "planned_host_references_available" },
        "planned_host_target_ids":refs,
        "planned_package_formats":plan["package_formats"],
        "required_observations":plan["required_observations"],
        "requires_installation_host_qualification":true,
        "next_action":next_action,
        "release_qualified":false,
        "install_authorized":false,
        "pairing_authorized":false,
        "operation_authorized":false
    }))
}

/// Recommend platform groups from normalized hints or a manual target.
/// Browser architecture is advisory, never a native CPU/ABI observation.
/// Production availability is deliberately unavailable under this planning schema.
pub fn advise(request: &Value) -> Result<Value, String> {
    let request =
        super::object(request, &["browser", "target"]).ok_or("invalid download advice request")?;
    let browser =
        super::object(&request["browser"], &["os", "arch"]).ok_or("invalid browser hints")?;
    let browser_os = optional_hint(&browser["os"])?;
    let browser_arch = optional_hint(&browser["arch"])?;
    let target = &request["target"];
    let hosts = parse(HOSTS)?;
    let profiles = parse(PROFILES)?;
    let inventory = parse(INVENTORY)?;
    if inventory["schema"] != 1
        || inventory["scope"] != "installer_catalog_coverage_inventory_not_release_manifest"
        || inventory["base_host_manifest_sha256"] != digest(HOSTS)
        || inventory["base_unified_profiles_sha256"] != digest(PROFILES)
        || inventory["install_authorized"] != false
        || inventory["production_release_qualified"] != false
        || inventory["counts"]["production_qualified_installers"] != 0
    {
        return Err("stale or nonplanning inventory".into());
    }
    let host_rows = index(&hosts["targets"], "id")?;
    let host_inventory = index(&inventory["host_targets"], "target_id")?;
    let profile_rows = index(&profiles["profiles"], "id")?;
    let profile_inventory = index(&inventory["device_profiles"], "profile_id")?;
    if !host_rows.keys().eq(host_inventory.keys())
        || !profile_rows.keys().eq(profile_inventory.keys())
    {
        return Err("planning coverage mismatch".into());
    }
    let platforms: BTreeSet<&str> = host_rows
        .values()
        .map(|r| r["os"].as_str().ok_or("missing OS"))
        .collect::<Result<_, _>>()?;
    let families = profiles["family_registry"]
        .as_object()
        .ok_or("invalid family registry")?;
    let mut platform = None;
    let mut selected_arch = None;
    let mut architecture_hint = None;
    let mut profile = Value::Null;
    let mut reason;
    match target["kind"].as_str() {
        Some("this_device") => {
            super::object(target, &["kind"]).ok_or("invalid automatic target")?;
            platform = browser_os.filter(|os| platforms.contains(os));
            reason = if platform.is_some() {
                "browser_platform_advisory"
            } else {
                "choose_platform"
            };
            if let Some(os) = platform {
                architecture_hint = browser_arch.filter(|arch| {
                    host_rows
                        .values()
                        .any(|r| r["os"] == os && r["arch"] == *arch)
                });
            }
        }
        Some("platform") => {
            super::object(target, &["kind", "os", "arch"]).ok_or("invalid manual platform")?;
            platform = Some(
                target["os"]
                    .as_str()
                    .filter(|os| platforms.contains(os))
                    .ok_or("unknown manual platform")?,
            );
            selected_arch = if target["arch"].is_null() {
                None
            } else {
                Some(super::parse_arch(&target["arch"]).ok_or("unknown manual architecture")?)
            };
            reason = "manual_platform_advisory";
        }
        Some("device_profile") => {
            super::object(target, &["kind", "id"]).ok_or("invalid device target")?;
            let id = target["id"]
                .as_str()
                .filter(|s| s.len() <= 128)
                .ok_or("invalid device ID")?;
            let plan = profile_rows.get(id).ok_or("unknown device profile")?;
            let row = profile_inventory.get(id).ok_or("missing device profile")?;
            let disposition = row["disposition"].as_str().ok_or("invalid disposition")?;
            if plan["planned_disposition"] != disposition
                || row["install_authorized"] != false
                || row["release_qualified"] != false
                || plan["family_id"] != row["family_id"]
                || plan["platform_family"] != row["platform_family"]
            {
                return Err("device planning mismatch".into());
            }
            reason = match disposition {
                "restricted" => "restricted_device_route",
                "dev_test_only" => "developer_test_only",
                "native_install_candidate" | "companion_setup_required" | "adapter_only" => {
                    "device_setup_advisory"
                }
                _ => return Err("unknown planning disposition".into()),
            };
            let route = package_route(plan, row, &host_rows, &host_inventory)?;
            profile = json!({"profile_id":id,"family_id":row["family_id"],"platform_family":row["platform_family"],"disposition":disposition,"selection_scope":plan["selection_scope"],"status":row["status"],"package_route":route,"release_qualified":false,"install_authorized":false});
            if row["family_id"] == "DEV-03" {
                profile["tv_package_delivery"] = tv_package_delivery::plan(row)?;
            }
        }
        _ => return Err("unknown download advice target".into()),
    }
    let mut choices = Vec::new();
    if let Some(os) = platform {
        for (id, row) in &host_rows {
            if row["os"] != os || selected_arch.is_some_and(|arch| row["arch"] != arch) {
                continue;
            }
            let evidence = host_inventory[id];
            if evidence["release_qualified"] != false || evidence["install_authorized"] != false {
                return Err("unqualified planning row asserts authority".into());
            }
            choices.push(json!({"target_id":id,"arch":row["arch"],"edition":row["edition"],"coverage_status":evidence["status"],"release_qualified":false,"install_authorized":false}));
        }
        if choices.is_empty() {
            reason = "no_planned_target";
        }
    }
    Ok(json!({
        "schema":1,"mode":"download_planning_only","reason":reason,
        "platform":platform,"architecture_hint":architecture_hint,"selected_architecture":selected_arch,
        "platform_targets":choices,"device_profile":profile,
        "manual_platforms":platforms,"manual_device_families":families.iter().map(|(id,name)| json!({"id":id,"name":name})).collect::<Vec<_>>(),
        "requires_native_preflight":platform.is_some() || !profile.is_null(),"requires_target_observation":true,
        "production_download_available":false,"download_url":null,"install_authorized":false,"pairing_authorized":false
    }))
}
