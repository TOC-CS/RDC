//! Development only. The Lambda wrapper checks the skill, never the RDC caller.
//! Without a trusted local binding, do not disclose any saved observation.
#![forbid(unsafe_code)]

use rdc_voice_alexa::{stop_response, HostView, Turn};
use serde_json::Value;
use std::io::{self, Read};
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn render() -> Option<Value> {
    const LIMIT: u64 = 256 * 1024;
    let skill = std::env::var("RDC_ALEXA_SKILL_ID").ok()?;
    if skill.trim().is_empty() {
        return None;
    }
    let authority = format!("amzn1.er-authority.echo-sdk.{skill}.RDC_DEVICE");
    let mut body = Vec::new();
    io::stdin().take(LIMIT + 1).read_to_end(&mut body).ok()?;
    if body.len() as u64 > LIMIT {
        return None;
    }
    let now = Instant::now();
    // Lambda has no linked host snapshot. Never infer a caller from the skill ID.
    let host = HostView {
        principal: None,
        routes: &[],
        receipts: &[],
    };
    match host.begin_verified(&body, &authority, now, now + Duration::from_secs(2))? {
        Turn::End => Some(Value::Null),
        Turn::Stop => Some(stop_response()),
        Turn::Answer(answer) => Some(answer),
        Turn::Saved(_) => None,
    }
}

fn main() -> ExitCode {
    match render() {
        Some(answer) if serde_json::to_writer(io::stdout().lock(), &answer).is_ok() => {
            ExitCode::SUCCESS
        }
        _ => ExitCode::FAILURE,
    }
}
