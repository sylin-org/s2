# S² shared HTTPS streaming on three physical machines

**23 December 2026** · Koi local main `1887cdb4` · Linux x86-64 · Debian 13

## What ran

Three four-thread physical hosts ran a disposable, isolated Certmesh space. The viewer used one loopback port with two TLS names. An HTTPS client on that host validated each certificate against the disposable CA, sent the corresponding SNI, Host and capability, and consumed both streams concurrently. Koi transported the responses over direct LAN connections with the v1 member protocol. SSH carried setup and measurement commands only.

- **Metrics target** ran the S² release with `serve-protected --read-only` under a separate dynamic UID. It sampled the native Linux adapter every 500 ms. The [watch engine](../../crates/s2-engine/src/watch.rs) emits the initial rows and subsequent changes. The client counted JSON records containing `cpu.total`. An interval without a CPU change can span multiple polls.
- **Frame target** ran the S² web server with the [fixture adapter](../../crates/s2-web/examples/protected_fixture.rs). It generated moving 640 × 360 RGB test frames at 10 Hz. The client checked multipart boundaries, sequence numbers, content length, image signature and width and discarded each payload. Only this temporary consumer allowed Mesh display capture. The test never accessed a real screen, camera, microphone or audio device.
- **Viewer** used the [Koi release-mode driver](../../scripts/interop/koi_soak.rs), which embeds Koi’s Certmesh, protected listener and HTTPS handler. The installed daemon, its DNS integration, browser trust store and ordinary fleet traffic were outside the test. The two existing control connections count toward its idle TCP baseline.

The test recorded 20 seconds before client launch and 32 seconds after client exit. From seconds 100–150 a second reader consumed the same image stream at around two frames per second. From seconds 200–250 a fresh reader requested the same stream at full speed. The primary streams stayed open throughout.

![CPU and connection counts over time](shared-listener-soak.svg)

## Streams over 300 seconds

| Reader | Validated items | Items/s | Data (MiB) | First item (ms) | Longest gap (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Primary video | 3,001 | 10.00 | 38.58 | 44 | 132 |
| CPU updates | 533 | 1.77 | 0.19 | 79 | 1536 |
| Slow reader | 100 | 1.99 | 1.28 | 61 | 501 |
| Fresh reader | 501 | 10.01 | 6.44 | 51 | 121 |

Only validated payload bytes count. CPU totals exclude other SSE records. The slow reader sleeps 500 ms after each read. It can leave unread bytes in transport buffers.

## CPU usage as a percentage of one logical core

| Process | Before | Overall | Primary only | With slow reader | With fresh reader | After |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Koi viewer | 0.57% | 1.06% | 1.00% | 1.13% | 1.21% | 0.50% |
| Koi frame target | 0.43% | 0.68% | 0.60% | 0.74% | 0.87% | 0.41% |
| S² frame producer | 0.00% | 36.22% | 35.88% | 36.02% | 37.19% | 0.00% |
| Koi metrics target | 0.43% | 0.43% | 0.42% | 0.39% | 0.42% | 0.41% |
| S² native metrics | 0.00% | 1.80% | 1.81% | 1.78% | 1.78% | 0.00% |

Each measure uses the change in process and waited-child CPU time divided by host monotonic time. Overall excludes four seconds at each boundary. Reader phases omit five seconds at each boundary. Primary only uses the initial pair of streams. The after window starts five seconds after the client exits.

## Memory and connection cleanup

Each group shows the idle median, highest observed value during streaming, and median after disconnect. RSS includes retained memory. A two-second sample interval can miss short peaks.

| Process | RSS (MiB) | File descriptors | Threads | Established IPv4 TCP sockets |
| --- | --- | --- | --- | --- |
| Koi viewer | 8.70 / 9.76 / 9.76 | 14 / 20 / 14 | 5 / 5 / 5 | 2 / 8 / 2 |
| Koi frame target | 8.39 / 9.03 / 9.03 | 15 / 19 / 15 | 4 / 4 / 4 | 1 / 3 / 1 |
| S² frame producer | 6.04 / 10.82 / 7.98 | 11 / 13 / 11 | 5 / 6 / 5 | 0 / 0 / 0 |
| Koi metrics target | 8.50 / 8.87 / 8.87 | 14 / 16 / 14 | 4 / 4 / 4 | 1 / 2 / 1 |
| S² native metrics | 6.39 / 10.77 / 10.77 | 11 / 19 / 11 | 5 / 6 / 5 | 0 / 0 / 0 |

## Assessment

The primary reader received 100 sequential frames in each full ten-second window, plus a final boundary frame. It maintained this rate with a slow sibling and again with a second full-speed reader. All four HTTPS requests returned 200. Neither primary request needed to reconnect. The 1.536 s longest gap between CPU updates reflects the interval between changed rows. It does not establish an outage.

The largest CPU cost came from producing and encoding the test pattern. Adding a second full-speed reader left the producer close to its single-reader CPU cost. The viewer’s established TCP count went from two at idle to six during the primary streams and eight with an additional client. It returned to six after each additional reader disconnected and two after both primary readers left. The frame producer released its capture thread. Open file counts returned to baseline for every measured process.

Resident memory remained above the cold baseline after disconnect. The native metrics process returned to its original thread count about nine seconds after client exit. A single recovery period cannot distinguish retained allocator capacity from a leak. The next useful test is repeated connect and disconnect cycles over several hours, checking for a rising post-disconnect baseline. The moving pattern compresses well, so this run cannot predict the cost of a busy desktop at 30 Hz, a particular compositor, or saturation of transport buffers.

## Repeat the check

Use a workstation with PowerShell 7, Python 3.11+, OpenSSH, a Linux x86-64 Rust container image and an offline Cargo registry matching Koi. Use three distinct physical Debian 13 x86-64 machines with strict pinned OpenSSH aliases, Python 3, systemd, noninteractive sudo and mutual LAN connectivity. Set `$Viewer`, `$Metrics` and `$Frames` to those aliases. The temporary Koi processes require high TCP ports reachable on the test LAN. The driver checks the existing S² and Koi service states and the availability of the private local fixture socket.

```powershell
.\scripts\build-release.ps1 -Check
.\scripts\build-koi-soak.ps1 -KoiRoot ..\koi-prepare-main -Registry koi-linux-cargo
python -X utf8 scripts/interop/soak_lab.py --koi .build/soak/koi_soak --desk $Viewer --metrics $Metrics --frames $Frames --seconds 300 > .build/soak-full.jsonl
python -X utf8 scripts/interop/soak_report.py .build/soak-full.jsonl
```

The [controller](../../scripts/interop/soak_lab.py) transfers only locally built artifacts over verified SSH and checks their hashes. It starts transient units with a 15-minute lifetime, creates in-memory identities, and supplies configuration through private pipes. The [load client](../../scripts/interop/soak_client.py) runs on the viewer. Per-process sampling covers the three Koi processes and the two S² consumers. The client and monitoring tools are excluded. The [report](../../scripts/interop/soak_report.py) uses the anonymized JSONL counters. Keep raw logs local.

After the run, verify the final `clean` record. If the controller is interrupted, use the unique `run` value in the first log record to inspect the corresponding temporary units and paths under `/run` and `/opt` on all three machines. Remove only that run’s files after its units stop.

| Tested artifact | SHA-256 prefix |
| --- | --- |
| Koi harness | `18e14e592538e4d8` |
| S² native release | `54baf23599dda9e8` |
| S² synthetic consumer | `ab8f5d07e7360984` |

See also the [collection contract and isolated integration checks](../epics/multi-target-viewers.md).
