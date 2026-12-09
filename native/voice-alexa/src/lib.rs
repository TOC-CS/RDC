//! Offline adapter for verified Alexa requests about saved RDC status.
//! The host owns provider verification, user and device selection, the original
//! receipt registry, and cancellation delivery. This crate never starts a device.
#![forbid(unsafe_code)]

mod ask;
mod envelope;
mod host;
pub use ask::{parse_request, Action};
pub use host::HostView;

use rdc_connect_core::{
    device_profile::DeviceProfile,
    status_route::StatusQuery,
    voice_status::{Access, Binding, Receipt, Reply, StatusKind},
    PeerId,
};
use serde_json::{json, Value};
use std::time::Instant;

/// Trusted host state, refreshed at disclosure. The app capability refers to
/// the RDC Mobile bundle only. Verify that association in the host registry.
#[derive(Clone, Copy)]
pub struct Current<'a> {
    pub alias: &'a str,
    pub binding: Binding,
    pub peer: PeerId,
    pub profile: &'a DeviceProfile,
    pub access: Access,
}

/// A lookup that could not supply an exact saved binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Missing {
    Ambiguous,
    Unavailable,
    Denied,
    ConfirmOnScreen,
}

#[must_use]
pub enum Turn {
    /// Return no speech and no response body for a session-ended notification.
    End,
    /// Cancel the corresponding pending turn and return stop_response().
    Stop,
    Answer(Value),
    /// Only look up the existing receipt. Never dispatch a new operation.
    Saved(Pending),
}

fn say(text: &'static str) -> Value {
    json!({"version":"1.0","response":{"shouldEndSession":true,
        "outputSpeech":{"type":"PlainText","text":text}}})
}

/// Render an open guidance turn from fixed model text only.
fn guidance(text: &'static str, reprompt: &'static str) -> Value {
    json!({"version":"1.0","response":{"shouldEndSession":false,
        "outputSpeech":{"type":"PlainText","text":text},
        "reprompt":{"outputSpeech":{"type":"PlainText","text":reprompt}}}})
}

fn open_guidance() -> Value {
    guidance(
        "Ask for the saved app status or last connection of a named device.",
        "Try asking, was iPad reachable?",
    )
}

/// Render replies by variant so guidance never depends on spoken text.
fn render_reply(reply: Reply) -> Value {
    match reply {
        Reply::ChooseDevice => guidance(
            "Ask the full question again with one device name.",
            "Was iPad reachable?",
        ),
        _ => say(reply.spoken()),
    }
}

#[must_use]
pub fn stop_response() -> Value {
    json!({"version":"1.0","response":{"shouldEndSession":true}})
}

/// Pass the original bytes after the host verifies the provider and maps the caller.
/// This adapter reads only the version and request. Context cannot select a device.
/// Return None for an invalid wrapper. Turn::End is a valid notification and
/// requires the host to discard the corresponding pending work without a body.
pub fn begin_verified_envelope<'a>(
    body: &[u8],
    authority: &str,
    now: Instant,
    deadline: Instant,
    resolve: impl FnOnce(&str, StatusKind) -> Result<Current<'a>, Missing>,
) -> Option<Turn> {
    Some(begin(
        envelope::request(body)?,
        authority,
        now,
        deadline,
        resolve,
    ))
}

/// Decode only the request member of an already verified ASK envelope.
/// Resolve aliases in the current provider-scoped user's approved device list.
/// The host keeps the original monotonic deadline across retries.
pub fn begin<'a>(
    request: &[u8],
    authority: &str,
    now: Instant,
    deadline: Instant,
    resolve: impl FnOnce(&str, StatusKind) -> Result<Current<'a>, Missing>,
) -> Turn {
    let (alias, kind) = match parse_request(request, authority) {
        Action::End => return Turn::End,
        Action::Stop => return Turn::Stop,
        Action::Help => return Turn::Answer(open_guidance()),
        Action::Unsupported => return Turn::Answer(render_reply(Reply::Unsupported)),
        Action::ChooseDevice => return Turn::Answer(render_reply(Reply::ChooseDevice)),
        Action::Lookup { alias, kind } => (alias, kind),
    };
    if now >= deadline {
        return Turn::Answer(render_reply(Reply::Expired));
    }
    let c = match resolve(&alias, kind) {
        Ok(c) => c,
        Err(reason) => {
            let reply = match reason {
                Missing::Ambiguous => Reply::ChooseDevice,
                Missing::Unavailable => Reply::Unverified,
                Missing::Denied => Reply::Denied,
                Missing::ConfirmOnScreen => Reply::ConfirmOnScreen,
            };
            return Turn::Answer(render_reply(reply));
        }
    };
    if c.alias != alias || c.binding.capability != kind {
        return Turn::Answer(render_reply(Reply::Unverified));
    }
    match StatusQuery::select(c.binding, c.peer, c.profile, c.access, now, deadline) {
        Ok(query) => Turn::Saved(Pending {
            alias,
            query,
            cancelled: false,
        }),
        Err(reply) => Turn::Answer(render_reply(reply)),
    }
}

/// One saved lookup. Keep this object with the original provider request.
/// Cancellation is sticky. Dropping this object releases all local state.
#[must_use]
pub struct Pending {
    alias: String,
    query: StatusQuery,
    cancelled: bool,
}
impl Pending {
    #[must_use]
    pub fn binding(&self) -> Binding {
        self.query.binding()
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Re-render after lost delivery using a freshly resolved current binding.
    /// Never reuse a previously rendered response after a route or access change.
    #[must_use]
    pub fn render(&self, c: Current<'_>, now: Instant, receipt: Option<Receipt>) -> Value {
        if self.cancelled {
            return stop_response();
        }
        if c.alias != self.alias || c.binding != self.binding() {
            return render_reply(Reply::Unverified);
        }
        render_reply(self.query.reply(c.peer, c.profile, c.access, now, receipt))
    }
}
