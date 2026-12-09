# Coordinated production cues

The Core entry point is `runtime_admission::production::dispatch`. An authorized host can use the same call for a switcher, a presentation adapter, a confidence monitor and a separate stream controller. AI providers enter through the existing authorized RDC host. No provider gets authority solely because it can name a device.

## Host integration

1. Resolve each requested role against the current enrolled physical device, app, capability, route and operator grant. Use explicit operations such as read program scene or read current slide. A method such as HTTP GET alone cannot distinguish reading a slide index from advancing the show.
2. Prepare the content locally on each device. Forward only short control messages. Keep video, audio, decks and other bulk transfers outside this path. Count their real cost separately when calculating available capacity.
3. Before dispatch, record the group, the distinct original ID of each leg, its canonical bytes, role, route and deadline in the existing durable journal. Include a stable cue identifier in the bytes. Pin the active Hub and route generation for the group. Failover must recover outstanding originals before issuing further cues.
4. Create a CueLeg for each route. Supply the same Arc<HostAdmission> used by all ingress, local and forwarding traffic. Never allocate one budget per assistant or request. Supply fresh host and forwarding telemetry. Budget adapter threads, buffers and endpoint work in addition to the small control envelope. A leg reserves one local and one relay work unit with 4 KiB in each direction of accounting. The host must calibrate those units for the actual adapters.
5. The authorization callback must be safe to call more than once and from different threads. Recheck target availability, current access, lifecycle, route generation and operator stop. At the final adapter boundary verify again before acting. Each endpoint must independently enforce its own resource limits, identity, original receipt rules and deadline. Never forward arbitrary provider text to a shell.
6. Return Confirmed only after authoritative readback. Use NoEffect only when the absence of an effect is established. A missing reply, interrupted operation or uncertain outcome requires recovery by original ID. Keep the admission owner alive until all resources settle. Do not auto-repeat a group. A late or partial result can be different for each target.

The dispatcher reserves two through eight distinct physical targets as one batch, with a shared release for workers. When any reservation fails, none of the new entries survive. Existing receipts stay intact. Normal admissions on a device held for production are excluded, including operations through another alias. The bounded recovery path remains separate. There is no simultaneous commit across physical devices.

## When timing matters

Use immediate fan-out for independent operations. For synchronized output, collect a fresh monotonic clock sample on each unchanged route. Include measurement error, clock-rate uncertainty and local scheduling error. Use timing::schedule with a future common cue and a maximum permitted pairwise skew. The result follows input order. If it returns None, avoid presenting the cue as synchronized.

Bind the target time, latest acceptable entry time, target clock epoch and cue identity into the authorized payload. Stage early enough for delivery. The target can sleep using its existing timer, then recheck the route, operator authorization, pressure and original deadline. Check the window immediately before acting. Withhold missed cues and record the outcome. Discard stale schedules after sleep, clock reset, reconnection or route change. Downstream frame rendering and audio latency need their own measured allowance.

## Evidence limits

The library provides coordination and time translation. It does not install a universal device adapter, establish pairing, publish an MCP tool or activate a standby Hub. Each provider still needs the existing host integration. Each app still needs a supported adapter. An app-specific integration can use a native API or a documented operator-approved interface. ProPresenter and OBS are examples. No third-party app was switched in this qualification.

The separate four-device rehearsal used a single paired RDC request, a Rust coordinator, the existing Mini worker, and approved Apple USB storage adapters. The phone and tablet stored and returned marker bytes. The Mini returned its retained worker receipt. These paths establish concurrent reach and readback. They do not measure physical display timing or continuous production capacity.

Run the focused developer checks with `cargo test --locked --offline --test production_hub` from this crate.

Run the offline four-clock example with `cargo run --locked --offline --example production_cue`. Its synthetic targets share one local timer. Read the outcome of every target. A successful process exit can include withheld cues. Use the timing bound only while the same connection, clock epoch and assumed rate limits hold through the last allowable callback.

Use `timing::wait_once` for a positive wait, then sample the clock and check the window again. An error cannot authorize delivery. The macOS implementation uses a one-shot kernel timer with minimal coalescing for the final 250 ms. Longer waits sleep first. The timer closes on every exit and never spins. Other platforms use ordinary thread sleep. No process priority or global timer setting changes. Observed local timing cannot guarantee deadlines on other systems.
