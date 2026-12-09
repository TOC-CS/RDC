use rdc_platform_selector::shared_lifecycle::transition;
use serde_json::{json, Value};

fn empty() -> Value {
    json!({"schema":1,"scope":"development_fixture","instance_id":"fixture-shared-rdc",
        "generation":0,"owners":[],"active":null,"previous":null,"pending":null})
}
fn release(c: &str) -> Value {
    json!({"revision":c.repeat(40),"artifact_sha256":c.repeat(64),
        "target_id":"macos-x86-64-compat","protocol_major":2})
}
fn request(s: &Value, action: Value) -> Value {
    json!({"instance_id":s["instance_id"],"expected_generation":s["generation"],"action":action})
}
fn advance(s: &Value, action: Value, effect: &str) -> Value {
    let r = transition(s, &request(s, action)).unwrap();
    assert_eq!(r.as_object().unwrap().len(), 2);
    assert_eq!(
        r["result"],
        json!({"schema":1,"scope":"development_fixture","effect":effect,
        "install_authorized":false,"pairing_authorized":false,"operation_authorized":false})
    );
    assert_eq!(r["state"]["instance_id"], s["instance_id"]);
    let changed = r["state"] != *s;
    assert_eq!(
        r["state"]["generation"].as_u64().unwrap(),
        s["generation"].as_u64().unwrap() + u64::from(changed)
    );
    r["state"].clone()
}
fn stage(s: &Value, r: &Value, owner: &str) -> Value {
    advance(
        s,
        json!({"kind":"stage","stage_id":"stage-a","candidate":r,"consumer":owner}),
        "staged",
    )
}
fn health(s: &Value, r: &Value) -> Value {
    advance(
        s,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":r,"receipt_sha256":"e".repeat(64)}),
        "health_recorded",
    )
}
fn activate(s: &Value, r: &Value) -> Value {
    advance(
        s,
        json!({"kind":"activate","stage_id":"stage-a","candidate":r,"receipt_sha256":"e".repeat(64)}),
        "activated_fixture",
    )
}
fn installed() -> Value {
    let r = release("a");
    activate(&health(&stage(&empty(), &r, "standalone"), &r), &r)
}
fn reject(s: &Value, action: Value) {
    assert!(transition(s, &request(s, action)).is_err());
}
#[test]
fn stage_health_activate_and_rollback_preserve_original_owners() {
    let base = installed();
    let b = release("b");
    let next = stage(&base, &b, "equip-production");
    assert_eq!(next["active"], release("a"));
    assert_eq!(next["owners"], json!(["standalone"]));
    let next = health(&next, &b);
    let next = activate(&next, &b);
    assert_eq!(next["active"], b);
    assert_eq!(next["previous"], release("a"));
    assert_eq!(next["owners"], json!(["equip-production", "standalone"]));
    assert!(next["pending"].is_null());
    let rolled = advance(
        &next,
        json!({"kind":"rollback","expected_active":b,"expected_previous":release("a")}),
        "rolled_back_fixture",
    );
    assert_eq!(rolled["active"], release("a"));
    assert_eq!(rolled["previous"], b);
    assert_eq!(rolled["owners"], next["owners"]);
}
#[test]
fn standalone_and_multiple_suite_adoption_is_idempotent() {
    let s = installed();
    let r = release("a");
    let s = advance(
        &s,
        json!({"kind":"adopt","consumer":"equip-production","release":r}),
        "adopted",
    );
    let s = advance(
        &s,
        json!({"kind":"adopt","consumer":"equip-digital","release":r}),
        "adopted",
    );
    let same = advance(
        &s,
        json!({"kind":"adopt","consumer":"equip-production","release":r}),
        "already_owned",
    );
    assert_eq!(same, s);
    assert_eq!(
        s["owners"],
        json!(["equip-digital", "equip-production", "standalone"])
    );
    assert_eq!(s["active"], r);
    reject(
        &s,
        json!({"kind":"adopt","consumer":"equip-ministry","release":release("b")}),
    );
}
#[test]
fn detach_retains_active_even_at_last_reference() {
    let s = installed();
    let r = release("a");
    let s = advance(
        &s,
        json!({"kind":"adopt","consumer":"equip-technology","release":r}),
        "adopted",
    );
    let s = advance(
        &s,
        json!({"kind":"detach","consumer":"equip-technology"}),
        "reference_removed",
    );
    let s = advance(
        &s,
        json!({"kind":"detach","consumer":"standalone"}),
        "explicit_removal_review_required",
    );
    assert_eq!(s["owners"], json!([]));
    assert_eq!(s["active"], r);
    reject(&s, json!({"kind":"detach","consumer":"standalone"}));
}
#[test]
fn incomplete_health_and_wrong_candidate_rejected() {
    let r = release("b");
    let s = stage(&installed(), &r, "equip-ministry");
    reject(
        &s,
        json!({"kind":"activate","stage_id":"stage-a","candidate":r,"receipt_sha256":"e".repeat(64)}),
    );
    reject(
        &s,
        json!({"kind":"record_health","stage_id":"other","candidate":r,"receipt_sha256":"e".repeat(64)}),
    );
    reject(
        &s,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":release("c"),"receipt_sha256":"e".repeat(64)}),
    );
    let s = health(&s, &r);
    let same = advance(
        &s,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":r,"receipt_sha256":"e".repeat(64)}),
        "health_already_recorded",
    );
    assert_eq!(s, same);
    reject(
        &s,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":r,"receipt_sha256":"f".repeat(64)}),
    );
    reject(
        &s,
        json!({"kind":"activate","stage_id":"stage-a","candidate":r,"receipt_sha256":"f".repeat(64)}),
    );
    reject(
        &s,
        json!({"kind":"rollback","expected_active":release("a"),"expected_previous":r}),
    );
}
#[test]
fn discard_preserves_active_and_owners() {
    let original = installed();
    let b = release("b");
    let pending = stage(&original, &b, "standalone");
    reject(&pending, json!({"kind":"detach","consumer":"standalone"}));
    reject(
        &pending,
        json!({"kind":"stage","stage_id":"stage-b","candidate":release("c"),"consumer":"standalone"}),
    );
    let discarded = advance(
        &pending,
        json!({"kind":"discard","stage_id":"stage-a","candidate":b}),
        "stage_discarded",
    );
    for k in ["active", "previous", "owners", "instance_id"] {
        assert_eq!(discarded[k], original[k]);
    }
    assert!(discarded["pending"].is_null());
}
#[test]
fn incompatible_target_protocol_and_same_artifact_fail_closed() {
    let s = installed();
    for r in [
        release("a"),
        json!({"revision":"b".repeat(40),"artifact_sha256":"b".repeat(64),"target_id":"macos-aarch64-standard","protocol_major":2}),
        json!({"revision":"b".repeat(40),"artifact_sha256":"b".repeat(64),"target_id":"macos-x86-64-compat","protocol_major":3}),
    ] {
        reject(
            &s,
            json!({"kind":"stage","stage_id":"stage-a","candidate":r,"consumer":"standalone"}),
        );
    }
}
#[test]
fn generation_and_identity_fences() {
    let s = installed();
    let a = json!({"kind":"adopt","consumer":"equip-production","release":release("a")});
    let mut r = request(&s, a.clone());
    r["expected_generation"] = json!(0);
    assert!(transition(&s, &r).is_err());
    let mut r = request(&s, a.clone());
    r["instance_id"] = json!("fixture-other");
    assert!(transition(&s, &r).is_err());
    let mut overflow = s.clone();
    overflow["generation"] = json!(u64::MAX);
    reject(&overflow, a);
}
#[test]
fn malformed_state_and_request_fields_rejected() {
    let s = installed();
    let a = json!({"kind":"adopt","consumer":"equip-production","release":release("a")});
    for (k, v) in [
        ("scope", json!("production")),
        ("schema", json!(2)),
        ("instance_id", json!("real-rdc")),
        ("owners", json!(["standalone", "standalone"])),
        ("owners", json!(["standalone", "equip-a"])),
        ("active", Value::Null),
        ("previous", release("a")),
        ("pending", json!({"stage_id":"p"})),
    ] {
        let mut bad = s.clone();
        bad[k] = v;
        assert!(transition(&bad, &request(&bad, a.clone())).is_err(), "{k}");
    }
    let mut missing = s.clone();
    missing.as_object_mut().unwrap().remove("pending");
    assert!(transition(&missing, &request(&missing, a.clone())).is_err());
    let mut extra = s.clone();
    extra["install_authorized"] = json!(true);
    assert!(transition(&extra, &request(&extra, a.clone())).is_err());
    let mut extra = request(&s, a);
    extra["action"]["force"] = json!(true);
    assert!(transition(&s, &extra).is_err());
}
#[test]
fn invalid_consumers_and_stage_identifiers_rejected() {
    let s = installed();
    for consumer in ["equip-", "../suite", "other", "EQUIP-X", "standalone/"] {
        reject(
            &s,
            json!({"kind":"adopt","consumer":consumer,"release":release("a")}),
        );
    }
    for stage_id in ["", "../x", "X", "a/b"] {
        reject(
            &s,
            json!({"kind":"stage","stage_id":stage_id,"candidate":release("b"),"consumer":"standalone"}),
        );
    }
}

fn staged_instance(c: &str, pin: &str) -> Value {
    let mut r = release(c);
    r["signed_stage_receipt_sha256"] = json!(pin.repeat(64));
    r
}

fn installed_instance(r: &Value) -> Value {
    activate(&health(&stage(&empty(), r, "standalone"), r), r)
}

fn repair_action(active: &Value, candidate: &Value) -> Value {
    json!({"kind":"stage_repair","stage_id":"stage-a","expected_active":active,
           "candidate":candidate,"consumer":"standalone",
           "repair_readback_sha256":"9".repeat(64)})
}

#[test]
fn same_release_repair_keeps_prior_rollback_and_shared_owners() {
    let prior = staged_instance("b", "1");
    let broken = staged_instance("a", "2");
    let repaired = staged_instance("a", "3");
    let state = installed_instance(&prior);
    let state = activate(
        &health(&stage(&state, &broken, "equip-production"), &broken),
        &broken,
    );
    let state = advance(
        &state,
        json!({"kind":"adopt","consumer":"equip-digital","release":broken}),
        "adopted",
    );
    let pending = advance(
        &state,
        repair_action(&broken, &repaired),
        "repair_staged_fixture",
    );
    assert_eq!(pending["active"], broken);
    assert_eq!(pending["previous"], prior);
    assert_eq!(pending["owners"], state["owners"]);
    assert_eq!(pending["pending"]["repair_readback_sha256"], "9".repeat(64));
    reject(
        &pending,
        json!({"kind":"activate","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"e".repeat(64)}),
    );
    reject(
        &pending,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"9".repeat(64)}),
    );
    let healthy = health(&pending, &repaired);
    let complete = advance(
        &healthy,
        json!({"kind":"activate","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"e".repeat(64)}),
        "repair_selected_fixture",
    );
    assert_eq!(complete["active"], repaired);
    assert_eq!(complete["previous"], prior);
    assert_eq!(complete["owners"], state["owners"]);
    assert!(complete["pending"].is_null());
    reject(
        &complete,
        json!({"kind":"rollback","expected_active":repaired,"expected_previous":broken}),
    );
    let rolled = advance(
        &complete,
        json!({"kind":"rollback","expected_active":repaired,"expected_previous":prior}),
        "rolled_back_fixture",
    );
    assert_eq!(rolled["active"], prior);
    assert_eq!(rolled["previous"], repaired);
}

#[test]
fn same_release_repair_without_prior_does_not_make_damaged_stage_rollback() {
    let broken = staged_instance("a", "2");
    let repaired = staged_instance("a", "3");
    let state = installed_instance(&broken);
    let pending = advance(
        &state,
        repair_action(&broken, &repaired),
        "repair_staged_fixture",
    );
    let healthy = health(&pending, &repaired);
    let complete = advance(
        &healthy,
        json!({"kind":"activate","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"e".repeat(64)}),
        "repair_selected_fixture",
    );
    assert!(complete["previous"].is_null());
    reject(
        &complete,
        json!({"kind":"rollback","expected_active":repaired,"expected_previous":broken}),
    );
}

#[test]
fn repair_requires_exact_active_distinct_stage_and_existing_owner() {
    let broken = staged_instance("a", "2");
    let repaired = staged_instance("a", "3");
    let state = installed_instance(&broken);
    reject(
        &state,
        json!({"kind":"stage","stage_id":"stage-a","candidate":repaired,"consumer":"standalone"}),
    );
    for (field, value) in [
        ("expected_active", staged_instance("a", "4")),
        ("candidate", broken.clone()),
        ("candidate", release("a")),
        ("candidate", staged_instance("b", "3")),
        ("consumer", json!("equip-new")),
        ("repair_readback_sha256", json!("not-a-digest")),
        ("repair_readback_sha256", json!("2".repeat(64))),
        ("repair_readback_sha256", json!("3".repeat(64))),
    ] {
        let mut action = repair_action(&broken, &repaired);
        action[field] = value;
        reject(&state, action);
    }
    let legacy = installed();
    reject(&legacy, repair_action(&release("a"), &repaired));
    reject(&empty(), repair_action(&broken, &repaired));
}

#[test]
fn repair_pending_shape_and_discard_fail_closed() {
    let broken = staged_instance("a", "2");
    let repaired = staged_instance("a", "3");
    let state = installed_instance(&broken);
    let pending = advance(
        &state,
        repair_action(&broken, &repaired),
        "repair_staged_fixture",
    );
    let mut forged = pending.clone();
    forged["pending"]
        .as_object_mut()
        .unwrap()
        .remove("repair_readback_sha256");
    reject(
        &forged,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"e".repeat(64)}),
    );
    let mut forged = pending.clone();
    forged["pending"]["repair_readback_sha256"] = Value::Null;
    reject(
        &forged,
        json!({"kind":"record_health","stage_id":"stage-a","candidate":repaired,"receipt_sha256":"e".repeat(64)}),
    );
    let discarded = advance(
        &pending,
        json!({"kind":"discard","stage_id":"stage-a","candidate":repaired}),
        "stage_discarded",
    );
    assert_eq!(discarded["active"], state["active"]);
    assert_eq!(discarded["previous"], state["previous"]);
    assert_eq!(discarded["owners"], state["owners"]);
    assert!(discarded["pending"].is_null());
}

#[test]
fn repair_stage_pin_cannot_alias_different_release_or_be_null() {
    let state = installed_instance(&staged_instance("a", "2"));
    reject(
        &state,
        json!({"kind":"stage","stage_id":"stage-a","candidate":staged_instance("b","2"),"consumer":"standalone"}),
    );
    let mut candidate = release("b");
    candidate["signed_stage_receipt_sha256"] = Value::Null;
    reject(
        &state,
        json!({"kind":"stage","stage_id":"stage-a","candidate":candidate,"consumer":"standalone"}),
    );
}
