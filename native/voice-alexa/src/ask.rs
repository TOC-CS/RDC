use rdc_connect_core::voice_status::StatusKind;
use serde::de::{self, MapAccess, Visitor};
use serde::Deserialize;
use std::fmt;

const MAX_REQUEST_BYTES: usize = 16_384;
const EN_US: &str = "en-US";
const ER_SUCCESS_MATCH: &str = "ER_SUCCESS_MATCH";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Help,
    Stop,
    End,
    Unsupported,
    ChooseDevice,
    Lookup { alias: String, kind: StatusKind },
}

#[derive(Debug, Deserialize)]
struct Request {
    #[serde(rename = "type")]
    request_type: String,
    locale: Option<String>,
    intent: Option<Intent>,
}

#[derive(Debug, Deserialize)]
struct Intent {
    name: String,
    #[serde(rename = "confirmationStatus")]
    confirmation_status: Option<ConfirmationStatus>,
    slots: Option<Slots>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ConfirmationStatus {
    None,
    Confirmed,
    Denied,
}

#[derive(Debug)]
struct Slots(Vec<(String, Slot)>);

impl<'de> Deserialize<'de> for Slots {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SlotsVisitor;

        impl<'de> Visitor<'de> for SlotsVisitor {
            type Value = Slots;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of ASK slots")
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut slots: Vec<(String, Slot)> = Vec::new();
                while let Some((name, slot)) = map.next_entry::<String, Slot>()? {
                    if slots
                        .iter()
                        .any(|(existing, _)| existing.as_str() == name.as_str())
                    {
                        return Err(de::Error::custom("duplicate slot"));
                    }
                    slots.push((name, slot));
                }
                Ok(Slots(slots))
            }
        }

        deserializer.deserialize_map(SlotsVisitor)
    }
}

#[derive(Debug, Deserialize)]
struct Slot {
    name: String,
    #[serde(rename = "value")]
    _value: Option<String>,
    #[serde(rename = "confirmationStatus")]
    confirmation_status: Option<ConfirmationStatus>,
    resolutions: Option<Resolutions>,
    #[serde(rename = "slotValue")]
    slot_value: Option<SlotValue>,
}

#[derive(Debug, Deserialize)]
struct SlotValue {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "value")]
    _value: Option<String>,
    resolutions: Option<Resolutions>,
}

#[derive(Debug, Deserialize)]
struct Resolutions {
    #[serde(rename = "resolutionsPerAuthority")]
    per_authority: Vec<AuthorityResolution>,
}

#[derive(Debug, Deserialize)]
struct AuthorityResolution {
    authority: String,
    status: ResolutionStatus,
    values: Option<Vec<AuthorityValue>>,
}

#[derive(Debug, Deserialize)]
struct ResolutionStatus {
    code: String,
}

#[derive(Debug, Deserialize)]
struct AuthorityValue {
    value: ResolvedValue,
}

#[derive(Debug, Deserialize)]
struct ResolvedValue {
    id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolutionFailure {
    Missing,
    Ambiguous,
    Invalid,
}

fn control(bytes: &[u8]) -> Option<Action> {
    #[derive(Deserialize)]
    struct RequestType {
        #[serde(rename = "type")]
        kind: String,
    }

    let request_type: RequestType = serde_json::from_slice(bytes).ok()?;

    match request_type.kind.as_str() {
        "SessionEndedRequest" => Some(Action::End),
        "IntentRequest" => {
            #[derive(Deserialize)]
            struct IntentRequest {
                intent: Intent,
            }

            #[derive(Deserialize)]
            struct Intent {
                name: String,
            }

            let request: IntentRequest = serde_json::from_slice(bytes).ok()?;
            match request.intent.name.as_str() {
                "AMAZON.StopIntent" | "AMAZON.CancelIntent" => Some(Action::Stop),
                _ => None,
            }
        }
        _ => None,
    }
}

#[must_use]
pub fn parse_request(bytes: &[u8], expected_authority: &str) -> Action {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST_BYTES {
        return Action::Unsupported;
    }

    // Serde can decode structs from positional arrays. ASK requires named objects.
    // Use this view only for shape. Typed reads of the original bytes below still
    // reject duplicate identity fields and conflicting lookup slots.
    let Ok(serde_json::Value::Object(shape)) = serde_json::from_slice(bytes) else {
        return Action::Unsupported;
    };
    if shape.get("type").and_then(|v| v.as_str()) == Some("IntentRequest")
        && !shape.get("intent").is_some_and(|v| v.is_object())
    {
        return Action::Unsupported;
    }

    // Controls never disclose data and must survive unrelated lookup errors.
    if let Some(action) = control(bytes) {
        return action;
    }
    let request: Request = match serde_json::from_slice(bytes) {
        Ok(request) => request,
        Err(_) => return Action::Unsupported,
    };

    let en_us = request.locale.as_deref() == Some(EN_US);
    match request.request_type.as_str() {
        "LaunchRequest" if en_us => Action::Help,
        "IntentRequest" => {
            let Some(intent) = request.intent.as_ref() else {
                return Action::Unsupported;
            };
            match intent.name.as_str() {
                "AMAZON.HelpIntent" if en_us => Action::Help,
                "SavedAppStatusIntent" if en_us => {
                    device_action(intent, StatusKind::AppPresence, expected_authority)
                }
                "SavedReachabilityIntent" if en_us => {
                    device_action(intent, StatusKind::DeviceReachable, expected_authority)
                }
                _ => Action::Unsupported,
            }
        }
        _ => Action::Unsupported,
    }
}

fn device_action(intent: &Intent, kind: StatusKind, expected_authority: &str) -> Action {
    if intent.confirmation_status == Some(ConfirmationStatus::Denied) {
        return Action::Unsupported;
    }

    let Some(slots) = intent.slots.as_ref() else {
        return Action::ChooseDevice;
    };
    if slots.0.is_empty() {
        return Action::ChooseDevice;
    }
    if slots.0.len() != 1 {
        return Action::Unsupported;
    }

    let (slot_name, slot) = &slots.0[0];
    if slot_name != "device" || slot.name != "device" {
        return Action::Unsupported;
    }
    if slot.confirmation_status == Some(ConfirmationStatus::Denied) {
        return Action::Unsupported;
    }

    let modern = match slot.slot_value.as_ref() {
        Some(slot_value) if slot_value.kind == "Simple" => slot_value.resolutions.as_ref(),
        Some(_) => return Action::Unsupported,
        None => None,
    };

    let resolved = match (slot.resolutions.as_ref(), modern) {
        (None, None) => return Action::ChooseDevice,
        (Some(resolutions), None) | (None, Some(resolutions)) => {
            resolve_alias(resolutions, expected_authority)
        }
        (Some(legacy), Some(modern)) => resolve_both(legacy, modern, expected_authority),
    };

    match resolved {
        Ok(alias) => Action::Lookup { alias, kind },
        Err(ResolutionFailure::Invalid) => Action::Unsupported,
        Err(ResolutionFailure::Missing | ResolutionFailure::Ambiguous) => Action::ChooseDevice,
    }
}

fn resolve_both(
    legacy: &Resolutions,
    modern: &Resolutions,
    expected_authority: &str,
) -> Result<String, ResolutionFailure> {
    match (
        resolve_alias(legacy, expected_authority),
        resolve_alias(modern, expected_authority),
    ) {
        (Ok(legacy), Ok(modern)) => {
            if legacy == modern {
                Ok(legacy)
            } else {
                Err(ResolutionFailure::Invalid)
            }
        }
        (Err(ResolutionFailure::Invalid), _) | (_, Err(ResolutionFailure::Invalid)) => {
            Err(ResolutionFailure::Invalid)
        }
        (Ok(_), Err(_)) | (Err(_), Ok(_)) => Err(ResolutionFailure::Invalid),
        (Err(ResolutionFailure::Ambiguous), _) | (_, Err(ResolutionFailure::Ambiguous)) => {
            Err(ResolutionFailure::Ambiguous)
        }
        _ => Err(ResolutionFailure::Missing),
    }
}

fn resolve_alias(
    resolutions: &Resolutions,
    expected_authority: &str,
) -> Result<String, ResolutionFailure> {
    if expected_authority.is_empty() {
        return Err(ResolutionFailure::Invalid);
    }

    let mut expected_entries = 0_usize;
    let mut successes = 0_usize;
    let mut matched_id: Option<&str> = None;

    for entry in &resolutions.per_authority {
        let is_expected = entry.authority == expected_authority;
        if is_expected {
            expected_entries += 1;
        }

        if entry.status.code != ER_SUCCESS_MATCH {
            continue;
        }
        successes += 1;

        if !is_expected {
            continue;
        }

        match entry.values.as_deref() {
            Some([]) | None => return Err(ResolutionFailure::Missing),
            Some([authority_value]) => {
                let id = authority_value.value.id.as_str();
                if !valid_alias(id) {
                    return Err(ResolutionFailure::Invalid);
                }
                if matched_id.is_some() {
                    return Err(ResolutionFailure::Ambiguous);
                }
                matched_id = Some(id);
            }
            Some(_) => return Err(ResolutionFailure::Ambiguous),
        }
    }

    match expected_entries {
        0 => return Err(ResolutionFailure::Missing),
        1 => {}
        _ => return Err(ResolutionFailure::Ambiguous),
    }
    match successes {
        0 => return Err(ResolutionFailure::Missing),
        1 => {}
        _ => return Err(ResolutionFailure::Ambiguous),
    }

    match matched_id {
        Some(id) => Ok(id.to_owned()),
        None => Err(ResolutionFailure::Missing),
    }
}

fn valid_alias(alias: &str) -> bool {
    let bytes = alias.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes
            .iter()
            .all(|&byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::{parse_request, Action, MAX_REQUEST_BYTES};
    use rdc_connect_core::voice_status::StatusKind;
    use serde_json::{json, Value};

    const AUTHORITY: &str = "test-authority";

    fn parse(value: Value) -> Action {
        parse_request(value.to_string().as_bytes(), AUTHORITY)
    }

    fn success(authority: &str, ids: &[&str]) -> Value {
        let values = ids
            .iter()
            .map(|id| json!({"value": {"id": *id, "name": "display name"}}))
            .collect::<Vec<_>>();
        json!({
            "resolutionsPerAuthority": [{
                "authority": authority,
                "status": {"code": "ER_SUCCESS_MATCH"},
                "values": values,
            }]
        })
    }

    fn no_match() -> Value {
        json!({
            "resolutionsPerAuthority": [{
                "authority": AUTHORITY,
                "status": {"code": "ER_SUCCESS_NO_MATCH"},
            }]
        })
    }

    fn legacy_slot(resolutions: Value) -> Value {
        json!({
            "name": "device",
            "value": "raw words",
            "resolutions": resolutions,
        })
    }

    fn modern_slot(resolutions: Value) -> Value {
        json!({
            "name": "device",
            "value": "raw words",
            "slotValue": {
                "type": "Simple",
                "value": "raw words",
                "resolutions": resolutions,
            },
        })
    }

    fn dual_slot(legacy: Value, modern: Value) -> Value {
        json!({
            "name": "device",
            "value": "raw words",
            "resolutions": legacy,
            "slotValue": {
                "type": "Simple",
                "value": "raw words",
                "resolutions": modern,
            },
        })
    }

    fn intent(name: &str, slots: Value) -> Value {
        json!({
            "name": name,
            "confirmationStatus": "NONE",
            "dialogState": "COMPLETED",
            "slots": slots,
        })
    }

    fn intent_request(intent: Value) -> Value {
        json!({
            "type": "IntentRequest",
            "requestId": "request-id",
            "timestamp": "2026-01-01T00:00:00Z",
            "locale": "en-US",
            "context": {"standardMetadata": true},
            "intent": intent,
        })
    }

    #[test]
    fn resolves_legacy_and_modern_layouts() {
        let legacy = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success(AUTHORITY, &["kitchen_display"]))}),
        ));
        assert_eq!(
            parse(legacy),
            Action::Lookup {
                alias: "kitchen_display".to_owned(),
                kind: StatusKind::AppPresence,
            }
        );

        let modern = intent_request(intent(
            "SavedReachabilityIntent",
            json!({"device": modern_slot(success(AUTHORITY, &["kitchen_display"]))}),
        ));
        assert_eq!(
            parse(modern),
            Action::Lookup {
                alias: "kitchen_display".to_owned(),
                kind: StatusKind::DeviceReachable,
            }
        );
    }

    #[test]
    fn dual_resolutions_must_agree() {
        let agreeing = intent_request(intent(
            "SavedAppStatusIntent",
            json!({
                "device": dual_slot(
                    success(AUTHORITY, &["same_id"]),
                    success(AUTHORITY, &["same_id"]),
                )
            }),
        ));
        assert_eq!(
            parse(agreeing),
            Action::Lookup {
                alias: "same_id".to_owned(),
                kind: StatusKind::AppPresence,
            }
        );

        let conflicting = intent_request(intent(
            "SavedAppStatusIntent",
            json!({
                "device": dual_slot(
                    success(AUTHORITY, &["id_one"]),
                    success(AUTHORITY, &["id_two"]),
                )
            }),
        ));
        assert_eq!(parse(conflicting), Action::Unsupported);
    }

    #[test]
    fn missing_ambiguous_and_unmatched_devices_choose_device() {
        let missing_slots = intent_request(json!({
            "name": "SavedAppStatusIntent",
            "confirmationStatus": "NONE",
        }));
        assert_eq!(parse(missing_slots), Action::ChooseDevice);

        let raw_value_only = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": {"name": "device", "value": "kitchen"}}),
        ));
        assert_eq!(parse(raw_value_only), Action::ChooseDevice);

        let ambiguous = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success(AUTHORITY, &["one", "two"]))}),
        ));
        assert_eq!(parse(ambiguous), Action::ChooseDevice);

        let unmatched = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(no_match())}),
        ));
        assert_eq!(parse(unmatched), Action::ChooseDevice);

        let wrong_authority = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success("other-authority", &["alias"]))}),
        ));
        assert_eq!(parse(wrong_authority), Action::ChooseDevice);
    }

    #[test]
    fn rejects_invalid_slots_lists_and_denials() {
        let extra_slot = intent_request(intent(
            "SavedAppStatusIntent",
            json!({
                "device": legacy_slot(success(AUTHORITY, &["alias"])),
                "other": legacy_slot(no_match()),
            }),
        ));
        assert_eq!(parse(extra_slot), Action::Unsupported);

        let list_value = intent_request(intent(
            "SavedAppStatusIntent",
            json!({
                "device": {
                    "name": "device",
                    "slotValue": {"type": "List", "values": []},
                }
            }),
        ));
        assert_eq!(parse(list_value), Action::Unsupported);

        let mut denied_intent = intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success(AUTHORITY, &["alias"]))}),
        );
        denied_intent["confirmationStatus"] = json!("DENIED");
        assert_eq!(parse(intent_request(denied_intent)), Action::Unsupported);

        let mut denied_slot = legacy_slot(success(AUTHORITY, &["alias"]));
        denied_slot["confirmationStatus"] = json!("DENIED");
        let denied_slot = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": denied_slot}),
        ));
        assert_eq!(parse(denied_slot), Action::Unsupported);

        let invalid_id = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success(AUTHORITY, &["Invalid-ID"]))}),
        ));
        assert_eq!(parse(invalid_id), Action::Unsupported);
    }

    #[test]
    fn handles_session_help_and_cancellation() {
        assert_eq!(parse(json!({"type": "SessionEndedRequest"})), Action::End);
        assert_eq!(
            parse(json!({"type": "LaunchRequest", "locale": "en-US"})),
            Action::Help
        );
        assert_eq!(
            parse(json!({
                "type": "IntentRequest",
                "locale": "en-US",
                "intent": {"name": "AMAZON.HelpIntent"},
            })),
            Action::Help
        );

        for name in ["AMAZON.StopIntent", "AMAZON.CancelIntent"] {
            assert_eq!(
                parse(json!({
                    "type": "IntentRequest",
                    "intent": {"name": name},
                })),
                Action::Stop
            );
        }

        assert_eq!(
            parse(json!({
                "type": "IntentRequest",
                "intent": {"name": "AMAZON.HelpIntent"},
            })),
            Action::Unsupported
        );
        assert_eq!(
            parse(json!({
                "type": "IntentRequest",
                "locale": "en-US",
                "intent": {"name": "UnknownIntent"},
            })),
            Action::Unsupported
        );
    }

    #[test]
    fn rejects_bad_input_envelopes_and_duplicate_fields() {
        assert_eq!(parse_request(b"", AUTHORITY), Action::Unsupported);
        assert_eq!(parse_request(b"{", AUTHORITY), Action::Unsupported);
        assert_eq!(
            parse_request(
                br#"{"version":"1.0","request":{"type":"SessionEndedRequest"}}"#,
                AUTHORITY
            ),
            Action::Unsupported
        );

        let valid = intent_request(intent(
            "SavedAppStatusIntent",
            json!({"device": legacy_slot(success(AUTHORITY, &["alias"]))}),
        ))
        .to_string();

        let duplicate_locale = valid.replacen(
            r#""locale":"en-US""#,
            r#""locale":"en-US","locale":"en-US""#,
            1,
        );
        assert_eq!(
            parse_request(duplicate_locale.as_bytes(), AUTHORITY),
            Action::Unsupported
        );
        assert_eq!(parse_request(valid.as_bytes(), ""), Action::Unsupported);
    }

    #[test]
    fn enforces_request_size_bound() {
        let mut at_limit = br#"{"type":"SessionEndedRequest"}"#.to_vec();
        at_limit.resize(MAX_REQUEST_BYTES, b' ');
        assert_eq!(parse_request(&at_limit, AUTHORITY), Action::End);

        let mut over_limit = at_limit;
        over_limit.push(b' ');
        assert_eq!(parse_request(&over_limit, AUTHORITY), Action::Unsupported);
    }
}
