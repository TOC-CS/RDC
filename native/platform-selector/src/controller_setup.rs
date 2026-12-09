#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const ERR: &str = "invalid_input";
const FB: [&str; 4] = ["none", "one_way", "acknowledged", "state_confirmed"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: u8,
    scope: String,
    platform_family: String,
    device_class: String,
    vendor: String,
    model: String,
    firmware: String,
    interface: String,
    evidence: String,
    discovery_approved: bool,
    policy_permitted: bool,
    channel: String,
    developer_entitlement: String,
    commands: Vec<String>,
    events: Vec<String>,
    states: Vec<String>,
    feedback: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    schema: u8,
    scope: String,
    rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    profile_id: String,
    platform_family: String,
    device_classes: Vec<String>,
    interface: String,
    evidence: String,
    channel: String,
    requires_valid_entitlement: bool,
    commands: Vec<String>,
    events: Vec<String>,
    states: Vec<String>,
    max_feedback: String,
    disposition: String,
}

fn ident(s: &str) -> bool {
    let b = s.as_bytes();
    let an = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=96).contains(&b.len())
        && an(b[0])
        && an(b[b.len() - 1])
        && b.iter().all(|&c| an(c) || matches!(c, b'-' | b'_' | b'.'))
}

fn text(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t == s && s.chars().count() <= 160 && !s.chars().any(char::is_control)
}

fn one_of(s: &str, values: &[&str]) -> bool {
    values.contains(&s)
}

fn valid_ids(v: &[String], nonempty: bool, max: usize) -> bool {
    v.len() <= max
        && (!nonempty || !v.is_empty())
        && v.iter().all(|s| ident(s))
        && v.iter().collect::<BTreeSet<_>>().len() == v.len()
}

fn valid_obs(o: &Observation) -> bool {
    o.schema == 1
        && o.scope == "controller_setup_observation"
        && [
            &o.platform_family,
            &o.device_class,
            &o.interface,
            &o.evidence,
        ]
        .iter()
        .all(|s| ident(s.as_str()))
        && [&o.vendor, &o.model, &o.firmware]
            .iter()
            .all(|s| text(s.as_str()))
        && one_of(&o.channel, &["production", "developer_test"])
        && one_of(
            &o.developer_entitlement,
            &["not_applicable", "valid", "expired", "unknown"],
        )
        && valid_ids(&o.commands, false, 64)
        && valid_ids(&o.events, false, 64)
        && valid_ids(&o.states, false, 64)
        && one_of(&o.feedback, &FB)
}

fn valid_rule(r: &Rule) -> bool {
    if !(ident(&r.id)
        && ident(&r.profile_id)
        && ident(&r.platform_family)
        && ident(&r.interface)
        && ident(&r.evidence)
        && one_of(&r.channel, &["production", "developer_test"])
        && one_of(&r.max_feedback, &FB)
        && matches!(
            r.disposition.as_str(),
            "adapter_only" | "companion_setup_required" | "dev_test_only" | "restricted"
        )
        && valid_ids(&r.device_classes, true, 64)
        && valid_ids(&r.commands, false, 64)
        && valid_ids(&r.events, false, 64)
        && valid_ids(&r.states, false, 64))
    {
        return false;
    }
    let restricted = r.disposition == "restricted";
    let developer = r.channel == "developer_test";
    if restricted
        && (!r.commands.is_empty()
            || !r.events.is_empty()
            || !r.states.is_empty()
            || r.max_feedback != "none")
    {
        return false;
    }
    if (r.disposition == "dev_test_only") != developer && !restricted {
        return false;
    }
    if r.channel == "production"
        && matches!(r.interface.as_str(), "adb_dev" | "vda_dev" | "webos_dev")
    {
        return false;
    }
    if developer
        && !restricted
        && (!r.requires_valid_entitlement
            || r.commands
                .iter()
                .chain(&r.events)
                .chain(&r.states)
                .any(|id| !id.starts_with("dev.")))
    {
        return false;
    }
    if r.channel == "production" && r.requires_valid_entitlement {
        return false;
    }
    if r.max_feedback == "state_confirmed" && r.states.is_empty() {
        return false;
    }
    if matches!(r.max_feedback.as_str(), "none" | "one_way") && !r.states.is_empty() {
        return false;
    }
    if r.interface == "roku_ecp" && (!restricted || !r.commands.is_empty()) {
        return false;
    }
    true
}

fn valid_catalog(c: &Catalog) -> bool {
    if c.schema != 1 || c.scope != "controller_setup_planning" || c.rules.len() > 128 {
        return false;
    }
    let mut ids = BTreeSet::new();
    let mut selectors = BTreeSet::new();
    for r in &c.rules {
        if !valid_rule(r) || !ids.insert(r.id.as_str()) {
            return false;
        }
        for d in &r.device_classes {
            if !selectors.insert((
                r.platform_family.as_str(),
                d.as_str(),
                r.interface.as_str(),
                r.evidence.as_str(),
                r.channel.as_str(),
            )) {
                return false;
            }
        }
    }
    true
}

fn unknown_facts(o: &Observation) -> bool {
    [
        &o.platform_family,
        &o.device_class,
        &o.vendor,
        &o.model,
        &o.firmware,
        &o.interface,
        &o.evidence,
    ]
    .iter()
    .any(|s| s.eq_ignore_ascii_case("unknown"))
        || o.developer_entitlement == "unknown"
        || [&o.commands, &o.events, &o.states]
            .iter()
            .any(|v| v.iter().any(|s| s.eq_ignore_ascii_case("unknown")))
}

fn intersect(a: &[String], b: &[String]) -> Vec<String> {
    let set: BTreeSet<String> = b.iter().cloned().collect();
    a.iter()
        .filter(|s| set.contains(s.as_str()))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn rank(s: &str) -> u8 {
    match s {
        "none" => 0,
        "one_way" => 1,
        "acknowledged" => 2,
        _ => 3,
    }
}

fn blocked(reason: &str) -> Value {
    let disposition = match reason {
        "policy_restricted" | "debug_only" | "restricted_interface" | "entitlement_invalid" => {
            "restricted"
        }
        _ => "unsupported",
    };
    json!({
        "schema": 1,
        "mode": "controller_setup_planning_only",
        "status": "blocked",
        "reason": reason,
        "rule_id": null,
        "profile_id": null,
        "disposition": disposition,
        "commands": [],
        "events": [],
        "states": [],
        "feedback": "none",
        "install_authorized": false,
        "pairing_authorized": false,
        "operation_authorized": false,
        "automatic_replay_authorized": false
    })
}

pub fn recognize(observation: &Value, rules: &Value) -> Result<Value, String> {
    let o = Observation::deserialize(observation).map_err(|_| ERR.to_string())?;
    let c = Catalog::deserialize(rules).map_err(|_| ERR.to_string())?;
    if !valid_obs(&o) || !valid_catalog(&c) {
        return Err(ERR.to_string());
    }
    if unknown_facts(&o) {
        return Ok(blocked("unknown_facts"));
    }
    if !o.discovery_approved {
        return Ok(blocked("discovery_not_approved"));
    }
    if !o.policy_permitted {
        return Ok(blocked("policy_restricted"));
    }
    if o.channel == "production"
        && matches!(o.interface.as_str(), "adb_dev" | "vda_dev" | "webos_dev")
    {
        return Ok(blocked("debug_only"));
    }
    if o.interface == "roku_ecp" {
        return Ok(blocked("restricted_interface"));
    }
    let matched: Vec<&Rule> = c
        .rules
        .iter()
        .filter(|r| {
            r.platform_family == o.platform_family
                && r.device_classes.iter().any(|d| d == &o.device_class)
                && r.interface == o.interface
                && r.evidence == o.evidence
                && r.channel == o.channel
        })
        .collect();
    if matched.len() != 1 {
        return Ok(blocked("no_matching_interface"));
    }
    let r = matched[0];
    if r.disposition == "restricted" {
        return Ok(blocked("restricted_interface"));
    }
    if r.requires_valid_entitlement && o.developer_entitlement != "valid" {
        return Ok(blocked("entitlement_invalid"));
    }
    let commands = intersect(&o.commands, &r.commands);
    let events = intersect(&o.events, &r.events);
    let mut states = intersect(&o.states, &r.states);
    let mut feedback = if rank(&o.feedback) <= rank(&r.max_feedback) {
        o.feedback.as_str()
    } else {
        r.max_feedback.as_str()
    };
    if feedback == "state_confirmed" && states.is_empty() {
        feedback = "acknowledged";
    }
    if matches!(feedback, "none" | "one_way") {
        states.clear();
    }
    if commands.is_empty() && events.is_empty() && states.is_empty() {
        return Ok(blocked("no_observed_capabilities"));
    }
    Ok(json!({
        "schema": 1,
        "mode": "controller_setup_planning_only",
        "status": "matched",
        "reason": "review_required",
        "rule_id": r.id,
        "profile_id": r.profile_id,
        "disposition": r.disposition,
        "commands": commands,
        "events": events,
        "states": states,
        "feedback": feedback,
        "install_authorized": false,
        "pairing_authorized": false,
        "operation_authorized": false,
        "automatic_replay_authorized": false
    }))
}
