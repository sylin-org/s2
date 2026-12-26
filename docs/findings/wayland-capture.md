# Wayland capture on a small Debian desktop

23 December 2026 · labwc · single 800 × 480 output at 60 Hz · 640 × 384 RGB preview

## What to use

For a bandwidth-sensitive preview choose **Lossy (JPEG)**, **Multipart** and **30 Hz** in Live. The optional Debian package `libjpeg-turbo-progs` provides `cjpeg`. A client can request the same settings with `watch display.capture width=640 mode=rgb compression=lossy every 30hz as mjpeg`. Verify `X-S2-Encoder` and the per-part content type. The server can still return PNG if JPEG is unavailable. Auto and Lossless preserve PNG on this host.

The [adapter ledger](../adapters/linux.md#24-wayland-preview-on-a-low-power-debian-system) explains the fallback behavior and an idea for optional package suggestions. No new Rust dependency or mandatory package was added.

## Where time went

The [earlier test](automatic-members.md#native-capture-and-reconnects) delivered 6.94 fps at a requested 30 Hz through an isolated shared listener. The later measurements use a different scene and transport. They are useful for diagnosing the system but do not isolate a single speedup factor.

Short probes on the physical host found median helper times of approximately 25 ms for each of two login queries, 7 ms for monitor discovery and 29 ms for a single PPM capture. The old helper loop also polled for completion in 8 ms steps. After moving the session queries to a persistent system bus connection, the two checks around a frame typically took 1–3 ms each. Readback still took about 35–45 ms, resizing about 5 ms and motion and color calculations about 5 ms. Encoding a detailed frame took about 38 ms as PNG. JPEG encoding generally took 13–21 ms in the short profiled run.

The adapter pins the chosen output and checks the session and socket on each request. High-rate previews can overlap two capture requests, with ordered delivery and bounded work. The hub reuses an encoded payload only for identical pixels and dimensions. A simulated session lock stopped the test stream after six frames with no further frame delivered. A separate moving labwc fixture with a virtual output and simulated login1 service delivered 1,800 PNG frames at 29.73 fps, with 1,783 transitions between different images.

## Installed service

All rows below requested JPEG at 30 Hz. Tests parsed the multipart stream, checked dimensions and JPEG markers, compared neighboring frames in memory and discarded image data. Rates use the gaps between the first and last received frames. First-frame latency is separate. Buffered delivery can inflate a short sample.

| Client | Frames | Rate | First frame | 95th percentile gap | Largest gap | Different successive images |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Local HTTP | 140 | 30.11 fps | 180 ms | 62 ms | 69 ms | 58 |
| Linux peer via Koi | 145 | 30.02 fps | 233 ms | 73 ms | 96 ms | 59 |
| Linux peer via Koi, 12.43 s | 360 | 29.38 fps | 214 ms | 72 ms | 132 ms | 148 |
| Windows via Koi, initial | 120 | 8.66 fps | 246 ms | 266 ms | 2,882 ms | 52 |
| Windows via Koi, retry | 145 | 30.15 fps | 268 ms | 63 ms | 76 ms | 58 |
| Windows via Koi, final check | 180 | 28.98 fps | 264 ms | 68 ms | 124 ms | 74 |

Three more Windows connections each returned 90 valid JPEG frames, with first-frame delays of 1.01, 1.75 and 3.77 seconds. The cause of the Windows delays was not isolated. An automatic PNG sample averaged 392 KB per frame. JPEG averaged roughly 70 KB, about 82% smaller for this scene. The hardware results establish near-30 Hz delivery in short runs. They do not establish 30 distinct desktop updates each second or sustained full-motion performance.

## Stability and limits

Seven prior boot journals ended abruptly. The subsequent boot reported an unclean journal. The available logs and persistent crash store showed no panic, out-of-memory kill, thermal shutdown or storage I/O failure. A USB disconnect preceded one interruption. Firmware errors affected battery-status reporting. Neither observation proves the reason for the resets.

During verification the host remained on the same boot, the system service reported no unexpected restarts, and the observed CPU throttle count stayed at zero. After disconnect the capture workers and helpers exited. The previous executable was preserved and the policy response matched before and after the replacement. No watchdog, boot, firmware, power or capability policy settings were changed.

For another recurrence, correlate the last journal timestamp with physical power and peripheral events. Check the power source and cabling independently before a long stress run. The physical-host tests were deliberately short.
