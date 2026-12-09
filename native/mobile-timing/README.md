# Bounded iOS gestures

The mobile worker accepts rdc_mobile_gesture on a current iOS observation. Use a visible, enabled, noneditable anchor handle. Supply one or two distinct starting positions and all destinations in native logical screen coordinates inside that anchor. The adapter checks the hierarchy, screen size and live element rectangle before dispatch. A changing interface can still move between validation and execution.

Each path has start_x, start_y, end_x and end_y. Optional via is an array of up to seven {x,y} points. Both tracks need the same number of legs. Set move_ms per leg (50 to 2000, default 200). Total movement may take up to 2000 ms. Each track can override the common hold_ms (0 to 2000, default 0). The initial contact settle is 50 ms. Contacts remain down across legs and release within this request. A stationary leg can hold one contact while its peer moves. A new request needs a fresh observation.

Set post_observation to true for fresh redacted controls. A failed readback can follow successful input. Check performed, observation_status and observation_id before continuing. Never replay uncertain input. If release cleanup fails, close the exact session before starting again. A returned acknowledgement or scheduled release time cannot prove physical timing.

## Native verification

The offline Rust verifier checks aligned W3C event durations in source order. Its CLI accepts one or two comma-separated tracks. m means move, p means pause, d means down and u means up. The Swift interface is documented in include/rdc_mobile_timing.h. It borrows the supplied buffer for one call. No allocation crosses the interface.

From this directory, with the repository Python environment and Cargo on PATH, run the following commands.

```sh
cargo test --locked
cargo build --release --locked
python3 verify_adapter.py "${CARGO_TARGET_DIR:-target}/release/rdc-mobile-timing"
```

On the development Mac use the existing rdc-native apple helper with this directory, include and a fresh XCFramework output. Run bash apple/verify.sh with that output path. Add --simulate to create, run and remove temporary iPhone and iPad simulators. Override SIM_RUNTIME for a different installed runtime. The check links the device binary and executes the host and requested simulator consumers.

The Python adapter runs independently of Rust tooling and AWS. The native verification library is a development component. The hosted tool descriptor, integration and worker reload remain with the desktop owner.
