# Alexa development endpoint

This optional package lets Amazon exercise the existing US English RDC voice adapter. The skill can open, give help, reprompt, stop and cancel. A resolved device question always returns “The status could not be verified.” The package has no RDC account mapping, device registry, network client or device actions. It cannot confirm installation or connectivity.

The managed Python runtime checks the configured skill ID and forwards only the request and version to the bundled Rust example. Lambda has already decoded JSON, so the wrapper cannot recover duplicate keys from the original wire bytes. Keep this handler limited to guidance. Use the existing verified host contract for any future disclosure of saved observations. Never infer RDC authority from a spoken alias or the skill ID.

## Build and check

From `native/voice-alexa`, with the Rust musl target installed, run the following commands within the project's normal build lane. When cross-compiling, configure a compatible linker for the target.

```sh
cargo build --locked --release --target x86_64-unknown-linux-musl --example rdc-alexa-render
out=${CARGO_TARGET_DIR:-target}/x86_64-unknown-linux-musl/release/examples
python3 development/lambda/package_lambda.py "$out/rdc-alexa-render" /tmp/RDC-Alexa-Lambda.zip
```

Use a new output path for each package. On Linux x86_64, extract the ZIP with executable permissions, copy `test_handler.py` into that temporary directory and run it with Python. The tests use synthetic requests. The two files at the archive root are the wrapper and renderer.

## Development configuration

Use a Python 3.13 x86_64 Lambda function with handler `lambda_function.lambda_handler`. Configure only the public application identifier as `RDC_ALEXA_SKILL_ID`. Restrict the Alexa Skills Kit trigger to that same skill. Keep the function URL disabled. No RDC credentials or private receipts belong in this package.

Use the function ARN as the development skill endpoint. Check launch, Help, a named device question and Stop in the simulator. Record simulator speech separately from physical playback. Leave distribution disabled. To roll back, restore the prior development endpoint and remove this integration's trigger. Remove only resources created exclusively for this trial after checking for other users.
