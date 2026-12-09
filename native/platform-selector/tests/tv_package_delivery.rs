use rdc_platform_selector::download_advice::advise;
use serde_json::{json, Value};

fn plan(id: &str) -> Value {
    let q = advise(
        &json!({"browser":{"os":null,"arch":null},"target":{"kind":"device_profile","id":id}}),
    )
    .unwrap();
    assert_eq!(q["production_download_available"], false);
    assert!(q["download_url"].is_null());
    assert_eq!(q["install_authorized"], false);
    q["device_profile"]["tv_package_delivery"].clone()
}

#[test]
fn exact_platform_specific_store_packages() {
    for (id, store, format) in [
        ("fire-os-companion", "amazon_appstore", "apk"),
        ("vega-tv-companion", "amazon_appstore", "vpkg"),
        ("android-tv-play-companion", "google_play", "aab"),
        ("samsung-tizen-companion", "samsung_apps_tv", "wgt"),
        ("lg-webos-companion", "lg_content_store", "ipk"),
        ("apple-tv-companion", "apple_app_store", "signed_tvos_app"),
    ] {
        let p = plan(id);
        assert_eq!(p["status"], "planned_unqualified", "{id}");
        assert_eq!(p["channels"][0]["channel"], store, "{id}");
        assert_eq!(p["channels"][0]["submission_format"], format, "{id}");
        assert_eq!(p["one_target_only"], true);
        assert_eq!(p["release_qualified"], false);
        assert_eq!(p["install_authorized"], false);
        assert!(p["download_url"].is_null());
    }
}

#[test]
fn direct_downloader_only_for_supported_signed_apk_routes() {
    for id in ["fire-os-companion", "android-tv-legacy-companion"] {
        let p = plan(id);
        let channels = p["channels"].as_array().unwrap();
        let direct = channels
            .iter()
            .find(|x| x["channel"] == "approved_direct_apk")
            .unwrap();
        assert_eq!(direct["submission_format"], "apk");
        assert_eq!(direct["delivery_format"], "target_specific_signed_apk");
        assert_eq!(direct["downloader_eligible_if_platform_allows"], true);
        assert_eq!(direct["requires_observed_platform_permission"], true);
        assert_eq!(direct["requires_owner_approval"], true);
        assert_eq!(direct["available"], false);
    }
    for id in [
        "vega-tv-companion",
        "android-tv-play-companion",
        "samsung-tizen-companion",
        "lg-webos-companion",
        "apple-tv-companion",
    ] {
        let p = plan(id);
        assert!(p["channels"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["channel"] != "approved_direct_apk"));
    }
}

#[test]
fn all_tv_profiles_hold_unqualified_or_adapter_paths() {
    let inv: Value = serde_json::from_str(include_str!(
        "../plans/unified-device-packaging-v1/installer-coverage-inventory.json"
    ))
    .unwrap();
    let mut count = 0;
    for row in inv["device_profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["family_id"] == "DEV-03")
    {
        let id = row["profile_id"].as_str().unwrap();
        let p = plan(id);
        count += 1;
        assert_eq!(p["one_target_only"], true, "{id}");
        assert_eq!(p["release_qualified"], false, "{id}");
        assert_eq!(p["install_authorized"], false, "{id}");
        assert_eq!(p["full_catalog_download"], false, "{id}");
        assert!(p["download_url"].is_null(), "{id}");
        if row["disposition"] != "companion_setup_required" {
            assert_eq!(p["channels"], json!([]), "{id}");
        }
    }
    assert_eq!(count, 19);
}

#[test]
fn play_tv_bundle_is_not_direct_apk_and_preserves_page_alignment_requirements() {
    let p = plan("android-tv-play-companion");
    assert_eq!(
        p["channels"][0]["delivery_format"],
        "store_generated_device_apk_set"
    );
    assert_eq!(p["channels"][0]["requires_32_and_64_bit_support"], true);
    assert_eq!(p["channels"][0]["requires_16k_page_compatibility"], true);
    assert_eq!(
        p["channels"][0]["downloader_eligible_if_platform_allows"],
        false
    );
}
