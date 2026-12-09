# RDC native terminal bridge

This macOS checkout experiment is disabled by default. From the repository root, build with

```sh
CARGO_TARGET_DIR="$PWD/native/terminal-capture/target" cargo build --manifest-path native/terminal-bridge/Cargo.toml --release --locked --offline
```

Set RDC_NATIVE_TERMINAL=1 only on the isolated RDC process. Keep the existing warm worker setting. Unset the flag and start a fresh process to return to Python. Allow assigned jobs to finish. Recover by original job ID or idempotency key after disconnect. Never repeat an uncertain assignment with a new key.

Python retains admission, policy, duplicate detection, warm socket validation, reconciliation and result collection. Unsupported requests or unavailable helpers select Python before handoff. The native helper reads the admitted specification from the existing store. A warm receiver prepares one Rust supervisor and releases the notice on a post-commit hint or worker exit. A notification only prompts a durable read.

The native claim uses an immediate transaction. Later mutations require the original job, worker PID, start timestamp and active status. Input delivery is acknowledged after the final chunk. Process death between a write and acknowledgement can leave delivery uncertain. Expired heartbeats become interrupted under existing reconciliation. No automatic replay occurs.

The private group anchor handles ordinary same-group descendants, including on supervisor death. A descendant that changes process group or session can escape. External destruction of the anchor can compromise cleanup. There is no power-loss or exactly-once guarantee for external effects. Use the Python route for unsupported workloads. No hosted, packaged, Windows or Linux activation is implied.

For integration tests set RDC_TEST_NATIVE to the absolute release binary and run unittest discovery under tests with pattern test_native*.py. Use disposable state. The development checkpoint holds matched raw results and qualification commands.
