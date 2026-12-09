# Private owner pairing

The desktop worker remains responsible for its own grants. Use a new standalone pairing and a verified loopback-only transport. Keep the service identity, source digest, durable journal, protected credentials and authenticated client distinct from the original route and any command-limited trial.

The Python entry point rdc.relay_v2.run_owner_pair(config_path, state_dir) supports concurrent verification of rdc_file_read and rdc_file_read_many only. Provide a private standalone-local RelayConfig with an explicit nonempty subset of those names, the expected device ID and the paired worker address. The same allowlist filters discovery and dispatch. A separate private journal and single-instance lock preserve original results across reconnects. Normal relay startup is unchanged.

Only promote after a real owner-authenticated hosted call, recovery, permission checks and a rollback exercise. Drain both queues. Stop the read verifier and primary relay under independent local supervision. Preserve their journals. The same entry point with full=True and a separately reviewed configuration also acquires the primary relay lock. If that lock is held, startup fails. Keep the same owner gateway identity so retained results remain recoverable. Refresh discovery and check approved activity through the owner connection. To roll back, drain, stop the exclusive owner relay, restore the previous primary service and verify both original results and new work. Never resubmit an uncertain mutation.

Private installation paths and service controls belong in the owner handoff. A direct gateway timing excludes the ChatGPT connector. Require hosted measurements before replacing a working route.
