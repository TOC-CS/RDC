# Inspect media through RDC

Check the selected worker and advertised tools. For a normal still, use rdc_file_read without byte offsets and verify an actual image block. Use text mode for source files and read-many for text batches. A historical PNG decoding failure may have been specific to the previous worker.

When advertised, rdc_media_preview accepts file_path and optional view, max_edge, crop, background, times_seconds, samples, start_seconds and duration_seconds. Use rdc_media_compare with file_paths for two to nine stills. Each numbered tile maps to a source path and SHA-256. The tools return a bounded image once, with separate metadata. They never modify originals.

| Need | Request |
| --- | --- |
| Read fine details | Crop using left, top, width, height after orientation. Select white, black or checker background. |
| Check video or audio properties | Request view info for duration, streams, rotation and dimensions. |
| Find scene changes | Inspect six default samples or choose up to twelve explicit times in seconds. Request a single time for a larger frame. |
| Inspect audio amplitude | Request view waveform with start and duration up to 120 seconds. The preview mixes channels to mono at 16 kHz. Inspect original audio for final quality decisions. |

Labels identify seek positions. Near the final frame the decoder can retry one nominal frame earlier. Compare requested_seconds and seek_seconds. Variable frame rates can differ from seek positions. Sampled images cannot establish every transition, motion smoothness or audio sync.

## Local setup

Install the optional media extra into the worker environment. For audio and video use POSIX FFmpeg and ffprobe supporting seekable fd input. HEIC requires the optional decoder. AVIF depends on installed codec support. Still inspection limits are 32 MiB and 24 megapixels, with the first frame only. Output edges range from 320 through 1600 pixels, subject to the configured byte limit.

```sh
.venv/bin/python -m pip install '.[media]'
scripts/install-wave.sh .venv/bin/python
.venv/bin/python -m unittest tests.test_media_preview tests.test_media_grid tests.test_wave_peaks
```

The second command optionally builds and installs the Rust waveform helper offline. It requires Cargo, rustfmt and Clippy. Python handles short ranges, missing binaries and native failures. Remove the optional helper under the virtual environment's lib/rdc-native/v1 to revert to portable reduction.

## Hosts with an older tool catalog

Use an authorized job with the local adapter, the real worker state directory and an existing granted private output directory. These examples assume the owner has configured an rdc-media wrapper supplying both directories. Otherwise invoke python -m rdc.media_cli with --state-dir and --output-dir. Put file paths before time lists.

```sh
rdc-media still.heic --crop 40 20 800 500 --background checker
rdc-media before.png after.png --edge 960
rdc-media clip.mp4 --view info
rdc-media clip.mp4 --times 1 3.5 9
rdc-media clip.mp4 --view waveform --start 5 --duration 30
```

Read the returned preview_path through rdc_file_read, verify pixels and remove only disposable previews after use. Treat previews like the originals. The adapter writes unique private files and needs an authorized job. Direct tools work without shell access when installed and exposed. A local installation does not publish new gateway tools. No AWS connection or continuous screen capture is required.

## Sampling performance

For nearby frames with compatible timing, RDC reads the authorized video once and selects frames in presentation order. The sheet preserves the requested order and repeated labels. Single frames, widely separated positions, uncertain timing, requests near the end and large decode workloads retain individual seeks. If the decoder cannot return a complete bounded batch, RDC retries individual seeks within the original deadline. An expired deadline remains an error.

For separate seeks, a worker can lend one extra decoder to a request when the source is at most 8.5 megapixels. The second handle is independently opened and checked against the original file identity. If the extra decoder is busy, the request proceeds serially. Repeated times reuse the same thumbnail. All attempts share the original deadline.

Measure with identical clips and timestamps. Compare complete image bytes and labels before interpreting elapsed time. Record decoder launches, host median and p95 separately from the hosted round trip. Include a moving fractional-rate clip, a rotated clip, repeated or reversed positions and the last display interval. Run the focused checks with `python -m unittest discover -s tests -p 'test_media*.py'`.

For a cluster of three or more distinct timestamps late in a clip, RDC can seek once to the whole second just before or at the first sample. FFmpeg keeps source presentation timestamps. The decoder budget counts the selected window. The existing checks still reject ambiguous frame collisions, unsupported timing and incomplete output. Test out-of-order timestamps, duplicates and the final partial frame against separate seeks.

## Exact file pages

Check the selected worker catalog first. A worker advertising bytes mode on rdc_file_read can return exact pages of arbitrary authorized regular files. This is useful when a UTF-8 character crosses a byte boundary or a binary asset must survive a transfer exactly. Text mode retains its existing display behavior. Decode each data_base64 field separately and join bytes before decoding text.

Start at offset zero. Keep the first sha256 and size. Pass that digest as expected_sha256 on every subsequent read. Verify offset, next_offset and the decoded length. Stop at truncated=false and check the assembled length and SHA-256. On conflict discard the partial version and restart. After an interruption recover the original operation if possible, then resume at the last verified byte. The worker checks the file identity during each read and recomputes the full digest for each page. Pages are capped at 256 KiB or the smaller local limit. For large workflows prefer local processing and transfer only required outputs.

The standalone candidate advertises the paired worker catalog after registration. The older hosted compatibility worker needs a separate catalog and installation update before clients can select bytes mode.
