use rdc_voice_alexa::{parse_request, Action};

#[test]
fn controls_ignore_unrelated_fields() {
    for (json, action) in [
        (
            r#"{"type":"IntentRequest","intent":{"name":"AMAZON.StopIntent","slots":false}}"#,
            Action::Stop,
        ),
        (
            r#"{"type":"IntentRequest","locale":7,"intent":{"name":"AMAZON.CancelIntent","confirmationStatus":"OTHER"}}"#,
            Action::Stop,
        ),
        (
            r#"{"type":"SessionEndedRequest","intent":123}"#,
            Action::End,
        ),
    ] {
        assert_eq!(
            parse_request(json.as_bytes(), "authority"),
            action,
            "{json}"
        );
    }
}

#[test]
fn ambiguous_controls_and_malformed_lookups_stay_unsupported() {
    for json in [
        r#"{"type":"IntentRequest","type":"SessionEndedRequest"}"#,
        r#"{"type":"IntentRequest","intent":{"name":"AMAZON.StopIntent","name":"AMAZON.HelpIntent"}}"#,
        r#"{"type":"IntentRequest","intent":{"name":"AMAZON.StopIntent"},"intent":null}"#,
        r#"{"type":"IntentRequest","locale":"en-US","intent":{"name":"SavedAppStatusIntent","slots":false}}"#,
        r#"{"type":"LaunchRequest","intent":{"name":"AMAZON.StopIntent"}}"#,
        r#"["SessionEndedRequest"]"#,
        r#"{"type":"IntentRequest","intent":["AMAZON.StopIntent"]}"#,
        r#"{"type":"SessionEndedRequest"} trailing"#,
    ] {
        assert_eq!(
            parse_request(json.as_bytes(), "authority"),
            Action::Unsupported,
            "{json}"
        );
    }
}

#[test]
fn verified_envelopes_keep_controls_silent_and_guidance_open() {
    use rdc_voice_alexa::{begin_verified_envelope, Turn};
    let now = std::time::Instant::now();
    let run = |request: &str| {
        let body = format!(r#"{{"version":"1.0","request":{request}}}"#);
        begin_verified_envelope(body.as_bytes(), "authority", now, now, |_, _| {
            panic!("no device lookup")
        })
        .unwrap()
    };
    assert!(matches!(
        run(r#"{"type":"IntentRequest","intent":{"name":"AMAZON.CancelIntent","slots":false}}"#),
        Turn::Stop
    ));
    assert!(matches!(
        run(r#"{"type":"SessionEndedRequest","intent":123}"#),
        Turn::End
    ));
    let Turn::Answer(answer) = run(r#"{"type":"LaunchRequest","locale":"en-US"}"#) else {
        panic!("expected guidance")
    };
    assert_eq!(answer["response"]["shouldEndSession"], false);
    assert!(answer["response"]["reprompt"]["outputSpeech"]["text"].is_string());
}
