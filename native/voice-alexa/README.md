# Alexa saved status adapter

This Rust library translates two English custom intents into read-only lookups of existing RDC observations. It returns Alexa PlainText response JSON. It creates no listener and starts no device operation. The included en-US interaction model is a development input. No Alexa service, account linking or device speech is configured by this crate.

## Host integration

1. Use the existing trusted host and its normal provider verification and account mapping. Pass the original verified body to `begin_verified_envelope`, or only the verified ASK request member to `begin`. The wrapper checks structure. Provider verification remains with the host. Keep the provider request ID, session association, cancellation and original deadline in the host registry. Never use the spoken slot as a device identity.
2. Supply the expected authority for the skill's RDC_DEVICE slot. Only one resolved alias can select a record. The development aliases are iphone, ipad, android_phone and android_tablet. Map them inside the current principal's approved device list. Return Missing when resolution is ambiguous, access requires confirmation, or the exact record is unavailable.
3. Bind app observations to the RDC Mobile bundle in the host registry. Use the exact original and capability. Saved reachability describes the earlier observation. Neither lookup asks a suspended device to start. New mobile work continues to require the separate Core lifecycle and admission checks.
4. For `Turn::Saved`, retain the pending query with the original host request. At disclosure, resolve the current principal, alias, route and access again. Supply that Current and the host's retained receipt to `render`. If the mapping is no longer available, withhold the result. After lost delivery, repeat this lookup against the same original and deadline. Never resend an operation or extend the deadline.
5. For `Turn::Stop`, cancel the corresponding pending query and return `stop_response()`. For `Turn::End`, discard the corresponding pending work and return no body. For `Turn::Answer`, return the provided JSON. Keep stop and end handling independent of the request language. Answer templates contain no free-form device or user text.

The resolver receives an alias and a capability. It must return a fresh trusted Current or Missing. The adapter checks the named alias, exact Core binding, capability support, route continuity, expiry and current access. A missing or mismatched receipt cannot produce an affirmative or negative device status. Cancellation produces silence. The host must deliver cancellation to the pending object and avoid sharing it between users.

## Using a linked caller's saved records

After the host verifies the Alexa envelope, construct a `HostView` from one consistent read of the trusted registry. Supply the mapped provider principal, the current routes for the requested aliases and the latest saved receipt for each original operation. Use `None` for an unlinked caller. Keep the view small by selecting only relevant records. Preserve conflicting entries so the adapter can withhold ambiguous answers.

Call `HostView::begin_verified` with the original body and deadline. For `Turn::Saved(pending)`, retain that pending query. Immediately before delivery, call `pending.render_from(fresh_view, now)` with a fresh view. Repeat that step after interrupted delivery. The query keeps its original operation and deadline. Removing the mapping, changing the device or withdrawing permission prevents disclosure. Reconnect never starts a new device operation.

The development Lambda supplies an empty view. Returning actual saved status in a live skill requires a separate account link and a trusted host integration. Keep private device records out of the skill package.

## Local verification

Run `cargo test --locked --offline` and `cargo clippy --locked --offline --all-targets -- -D warnings` in this directory. Tests exercise synthetic request objects, multiple devices, recovery, denial, cancellation and suspension. Real provider invocation, account mapping and playback require separate integration evidence.

The model follows Amazon's [request types](https://developer.amazon.com/en-US/docs/alexa/custom-skills/request-types-reference.html), [entity resolution](https://developer.amazon.com/en-US/docs/alexa/custom-skills/entity-resolution.html) and [response format](https://developer.amazon.com/en-US/docs/alexa/custom-skills/request-and-response-json-reference.html).

Launch and Help keep the conversation open for a follow-up. Stop, Cancel and session end use the control identity even if unrelated lookup fields cannot be decoded. The host must still associate controls with the right request and suppress a queued answer on cancellation. The adapter cannot retract speech already delivered.

When a device choice is missing or ambiguous, the response keeps the session open and asks for a complete question naming one device. Treat that question as a fresh request. Never infer the target from the previous turn. The reprompt gives a fixed example and discloses no device list.
