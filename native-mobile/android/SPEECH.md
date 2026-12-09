# Spoken gateway status

Use **Check and speak result** to request a new gateway check and hear the summary once. The ordinary check stays silent. **Stop speech** cancels playback while the check can still finish on screen. Leaving the foreground, losing window focus or starting another check cancels the pending announcement.

The app offers the formatted online state and pending count to the Android speech engine. It selects an English voice that the engine reports as installed and usable without a network connection. Errors stay on screen. The app gives the check, initialization and queue a shared 30 seconds from the tap. If speech has yet to start, the app requests cancellation at expiry and checks the deadline again on the start callback. Timing is best effort because the main thread, device sleep and the external engine can delay callbacks or cancellation. Audio that started in time gets a separate 30 seconds to finish. The deadline says nothing about when the gateway last observed a device.

The manifest declares speech service visibility. No microphone permission is needed. This feature reads a result aloud inside the app. It does not accept spoken commands.

## Build and check

Pass a fresh output directory and the reviewed mobile status AAR to `bash build.sh` for the Rust formatter. Omitting the archive builds the Java variant. Both outputs are unsigned.

Run `bash tests/speech/run.sh /absolute/path/to/classes` for the host checks. They use stand-ins for Android callbacks and do not play audio. On a device, check that the ordinary action stays silent, the spoken action reads the displayed result once, and stopping or leaving during playback silences it. With no suitable voice, the screen should still show the result.
