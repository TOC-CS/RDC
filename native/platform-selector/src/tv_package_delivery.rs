//! Package-only TV delivery policy for the existing planning catalogue.
//! No discovery, pairing, device control, network, release or installation authority.
use serde_json::{json, Value};

fn store(channel: &str, submission: &str, delivery: &str) -> Value {
    json!({
        "channel":channel,"submission_format":submission,"delivery_format":delivery,
        "handoff":"official_reviewed_store_listing",
        "requires_vendor_acceptance":true,
        "requires_observed_platform_permission":true,
        "requires_owner_approval":true,
        "downloader_eligible_if_platform_allows":false,
        "available":false
    })
}

fn direct_apk() -> Value {
    json!({
        "channel":"approved_direct_apk","submission_format":"apk",
        "delivery_format":"target_specific_signed_apk",
        "handoff":"one_reviewed_https_artifact_or_supported_downloader",
        "requires_vendor_acceptance":false,
        "requires_observed_platform_permission":true,
        "requires_owner_approval":true,
        "downloader_eligible_if_platform_allows":true,
        "requires_independent_artifact_and_signer_pins":true,
        "available":false
    })
}

pub(super) fn plan(row: &Value) -> Result<Value, String> {
    let id = row["profile_id"].as_str().ok_or("missing TV profile")?;
    let disposition = row["disposition"]
        .as_str()
        .ok_or("missing TV disposition")?;
    if row["family_id"] != "DEV-03"
        || row["release_qualified"] != false
        || row["install_authorized"] != false
    {
        return Err("invalid unqualified TV delivery input".into());
    }
    // Existing catalogue remains authoritative. An unknown future companion
    // must be explicitly reviewed rather than falling through to generic APK.
    let (status, channels) = match (disposition, id) {
        ("companion_setup_required", "fire-os-companion") => (
            "planned_unqualified",
            vec![
                store("amazon_appstore", "apk", "store_managed_target_package"),
                direct_apk(),
            ],
        ),
        ("companion_setup_required", "android-tv-play-companion") => {
            let mut play = store("google_play", "aab", "store_generated_device_apk_set");
            play["requires_32_and_64_bit_support"] = true.into();
            play["requires_16k_page_compatibility"] = true.into();
            ("planned_unqualified", vec![play])
        }
        ("companion_setup_required", "android-tv-legacy-companion") => {
            ("planned_unqualified", vec![direct_apk()])
        }
        ("companion_setup_required", "vega-tv-companion") => (
            "planned_unqualified",
            vec![store(
                "amazon_appstore",
                "vpkg",
                "store_managed_target_package",
            )],
        ),
        ("companion_setup_required", "samsung-tizen-companion") => (
            "planned_unqualified",
            vec![store(
                "samsung_apps_tv",
                "wgt",
                "store_managed_target_package",
            )],
        ),
        ("companion_setup_required", "lg-webos-companion") => (
            "planned_unqualified",
            vec![store(
                "lg_content_store",
                "ipk",
                "store_managed_target_package",
            )],
        ),
        ("companion_setup_required", "apple-tv-companion") => (
            "planned_unqualified",
            vec![store(
                "apple_app_store",
                "signed_tvos_app",
                "store_managed_target_package",
            )],
        ),
        ("adapter_only", _) => ("controller_or_bridge_package_only", Vec::new()),
        ("dev_test_only", _) => ("developer_review_only", Vec::new()),
        ("restricted", _) => ("restricted_pending_platform_review", Vec::new()),
        _ => return Err("unreviewed TV package delivery profile".into()),
    };
    let formats = row["package_formats"]
        .as_array()
        .ok_or("missing TV package formats")?;
    if channels
        .iter()
        .any(|c| !formats.contains(&c["submission_format"]))
    {
        return Err("TV delivery format differs from existing catalogue".into());
    }
    Ok(json!({
        "schema":1,"scope":"tv_package_delivery_planning_only",
        "status":status,"channels":channels,
        "one_target_only":true,"full_catalog_download":false,
        "prefer_supported_store":true,
        "required_release_metadata":[
            "accepted_release_revision","exact_target_model_os_abi",
            "package_identity_and_version","artifact_size_and_digest",
            "independently_trusted_publisher_identity","native_package_qualification",
            "approved_distribution_channel_and_locator","update_and_rollback_compatibility"
        ],
        "release_qualified":false,"production_download_available":false,
        "download_url":null,"install_authorized":false
    }))
}
