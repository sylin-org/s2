# Observation and execution realignment

This assessment tracks the follow-up to [the architectural audit](architecture-falsification.md). The baseline is the 0.6.6 working tree with LinqR 0.4.0. Tests use synthetic names. No fleet identities or observations belong in Git.

## Baseline

A local invocation and a targeted remote invocation both labeled their subject `(this)`. The remote doctor recommended a local command and a watch that member admission rejects. In a 20-member run the first line arrived at 42.18 s and exit at 42.23 s with 10 failures. A separate JSON run took 39.96 s with eight failures. These are individual samples, not a controlled speed comparison. A failed Koi lookup was reported as an unreachable daemon without enough evidence to locate the cause.

## Dependency and verification log

| Package | State | Evidence |
| --- | --- | --- |
| OE0 | Passed | 23 fleet-filtered engine tests including empty successful answers, denied self, typed ordering and wire round trips. Latch and deadline fixtures passed under OE4. |
| OE1 | Passed | Renamed HostRollup and removed the producer target. Locality survives only within an attested invocation. Spoofed locality is ignored on decode. |
| OE2 | Passed | 20 renderer tests passed. Remote follow-ups are checked by the existing parser and admission plan. Web display and click use one binding. JavaScript syntax and nine isolated console binding checks passed. |
| OE3 | Passed | Mock Koi yielded a callable peer without a machine card, skipped the unready route and observed one inventory request. |
| OE4 | Passed | Latch, deadline, empty result, cancellation, ordering and global isolation tests. The observer path releases delivered payloads. A cancelled native call already running may finish. |
| OE5 | Passed | Current-thread and multi-thread callers use one runtime boundary. Existing transport tests passed. |
| OE6 | Passed | CLI human and JSON fixture tests. Interactive answers are now released after delivery except where wake learning needs evidence. |
| OE7 | Passed | No upstream changes. 10 federated merge and five stream cardinality tests passed in the sibling workspace. All 15 adapter source files matched pinned 0.4.0 after normalizing line endings. |
| OE8 | Passed | All 20 systems verified. Both the JSON and terminal matrices returned 400/400 answers. Initial workspace run exposed a stale catalog type in the manifest. Updated it and the full suite passed. Final workspace run passed 876 tests with one platform check run separately. The live Windows Koi pipe identity check passed. |

## Invariants

The producer supplies facts. Only the observing invocation knows its own identity. Follow-ups must preserve their subject. Source completion is independent of visible rows. A timeout after dispatch does not prove that a mutation failed. A lost reply never authorizes a retry. A verified route must never downgrade to ambient HTTP.


## What changed

- [Host facts](../../crates/s2-spec/src/context/host/model.rs) carry the OS hostname. The member envelope identifies the subject. The CLI derives locality from a local execution decision that Serde never imports or exports. A peer cannot assert that it is the observer. A remote executor and an invoking account need not be the same principal.
- [CLI guidance](../../crates/s2-node/src/render/mod.rs) binds operations to that subject, parses and preflights the resulting member command, and suppresses unsupported watches and nested scopes. The console binds displayed suggestions and click targets together. Existing command strings on the wire remain inputs to these consumers. Neither display nor discovery grants permission to execute them.
- [Membership](../../crates/s2-fleet/src/fanout.rs) binds one-shot calls from a locally validated Koi inventory. Each KOI/2 connection still checks the pinned machine key. Capability pruning needs evidence. Ordinary verified requests can proceed without a card. Full inventory, ambiguous alias reconciliation and verified wake learning can still require cards. Explicitly configured static peers and bounded mDNS discovery can delay the first response.
- [Fleet execution](../../crates/s2-engine/src/fleet_exec.rs) consumes at most eight active futures. Native adapters use the blocking pool. A 90-second deadline includes discovery. Completed host payloads flow directly to the terminal. Document consumers retain roster order. A dropped consumer closes pending network futures and aborts queued native work. Started native calls cannot be forcibly interrupted. A timeout is never a retry instruction.
- [LinqR](../../crates/s2-engine/src/fleet_exec.rs) still evaluates permitted queries and merges typed global partials. A feed can stop at a window limit before all peers finish. Following a question can repeat acquisition. Neither behavior defines command completion. The existing typed merger preserves host tie breaks, projection boundaries, overflow checks and group completeness. No additional reducer, watch, permanent roster cache, proxy endpoint or member framing was needed.
- A finite member reply is still decoded in full. The unit of delivery is one host. JSON, finite NDJSON, API responses, nested batches and global operations keep their document contracts. Removing the rollup's `target` changes its schema. Old clients requiring that field need to move with the fleet. Other command-specific target fields retain their original semantics.

## Verification

The earlier Windows caller emitted its first line at 42.18 seconds. A development build querying the still-running prior fleet emitted the first of 20 successes at 2.262 s and exited at 5.929 s. The first service count arrived at 0.828 s and the last at 4.758 s. These are single runs under different loads. The latch test proves delivery independently of relative speed. A separate targeted FreeBSD report and doctor check verified qualified follow-ups.

### Counterexamples tested during rollout preparation

An advertised card can spell an identity differently from the canonical route. A case-sensitive match could schedule the same participant twice. Execution now binds the card to the Koi label before dispatch. The mixed-case fixture checks the exact join key. A standalone advertisement retains its spelling.

A release candidate reading the previous installation returned 20/20 on seven of eight surface checks. The ask catalog returned 18/20 with two early connection closes. Three independent repeats gave 20, 20 and 19 successes. The diagnostic now distinguishes a KOI/2 close before request dispatch. The client never resends a handshake or request after a failure. These samples do not establish the reason for the closes.

## Deployment and installed acceptance · 2026-12-31

The final workspace suite ran single-threaded on Windows. The separate live pipe identity test passed. Strict workspace Clippy, formatting, whitespace checks and the release script with cross-target checks passed. The namespace manifest now agrees with the catalog. No public release or version bump was performed.

| Locally built candidate | SHA-256 prefix | Installations |
| --- | --- | ---: |
| Windows x86-64 | `8a3ebdd1ef7c3c95` | 1 |
| Linux x86-64 musl | `3e1e86f673f14b0c` | 17 |
| Linux i686 musl | `c0a5b00151a71d0b` | 1 |
| FreeBSD x86-64 | `8d31e2093b80b01f` | 1 |

All 20 installations passed preflight and post-install verification. Windows retained its elevated task, the same account and the same task definition. Linux checks included the running executable digest, and FreeBSD checks included the sole daemon's executable path. Service registration digests, normalized for changed artifact references, and effective policy digests remained stable. There were 80 local API checks across the 20 systems covering the host report, card, service count and dry-run hostname receipt. No hostname changed.

Debian packages and the Bluefin RPM contain the matching static Linux binaries. The local RPM is unsigned. The full package digest, RPM header and payload digests, installed file list and extracted binary were checked. The cache-only preview preserved 11 unrelated package versions. The rpm-ostree diff changed only S², and the live tree matched the staged deployment. Trust settings stayed unchanged. The local layer will need to move back to the repository package on a future public upgrade. Guix and NixOS switched their declarations to prebuilt artifacts, SteamOS retained its read-only configuration, and other mutable hosts kept their installed paths and service managers. No S² compilation occurred on a target and no host was rebooted.

| Installed Windows CLI | First host | Summary | Exit | Responses |
| --- | ---: | ---: | ---: | ---: |
| `s2 fleet/all` | 0.830 s | 4.229 s | 4.239 s | 20/20 |
| `s2 fleet/all service.inventory count` | 0.735 s | 3.772 s | 3.781 s | 20/20 |

The installed targeted FreeBSD rollup and doctor had no local marker and all offered follow-ups preserved the subject. The full terminal report had exactly one local marker. Three independent full-fleet ask queries from the final Windows binary had passed during staging after the earlier intermittent transport failures.

### Completed live matrix

- Each of 20 installed callers returned the same 20 distinct participants as JSON. All 400 reports passed. The initial SSH invocation on one Linux system could not resolve its configured alias. Retrying the same verified alias succeeded. The failure occurred before the S² command ran.
- Each installed caller also ran the human-readable query, producing 400 host blocks. Every invocation marked exactly one local block. Remote reports qualified doctor, card, snapshot and applicable inspection hints and omitted the unsupported member watch. This verified all 380 remote perspectives.
- Eight installed Windows queries returned 160/160 participant results without skips or failures. They covered rollups, cards, a merged card inventory, service counts, five globally ordered services, snapshots, volume descriptions and the ask catalog. Local and fleet workload recommendations assessed one and 20 candidates respectively.
- The remote FreeBSD card and snapshot suggestions ran successfully. A filtered service count with no matching rows returned a successful zero on that host. CBOR and NDJSON passed for counts, existence, pages and a service restart preview. The invalid Protobuf preview representation was rejected. No live action was used to test formatting.

### KOI/2 closure investigation

The installed build reproduced the staging symptom. The failure occurs while `koi-wire` 2.3.1 waits for the local daemon's `READY` in `member::connect_on`. [The Windows caller](../../crates/s2-fleet/src/member.rs) has opened the pipe and has yet to dispatch the S² HTTP request. Koi 2.3.4 (revision `9ad0fd4`, `crates/koi/src/surfaces/mesh.rs`) waits for the remote channel and service admission before replying. A failed dial drops the pipe. This explains why the CLI sees EOF without the underlying cause.

The first six diagnostic batches used the installed Windows CLI and no per-call retries. Each fleet query addressed 19 remote peers plus the local machine. Six additional targeted queries reached the two original peers.

| Workload | Fleet queries | Remote results | Early closes |
| --- | ---: | ---: | ---: |
| Targeted, spaced, repeated and mixed reads | 19 | 367/367 | 0 |
| Paired readers and replay of staging sequence | 26 | 494/494 | 0 |
| Concurrent local release-profile check | 22 | 418/418 | 0 |
| Local release test compilation and its tail | 83 | 1,573/1,577 | 4 |

Three failures affected `ask gpu` and one affected `describe audio.playback.volume` across four different peers. Sampled caller CPU during those commands was 85–100%. The four commands lasted 1.314–4.074 seconds. Even the entire command was shorter than the five-second Koi dial deadline. The two original staging failures also finished within 2.63 and 1.56 seconds of the preceding command's recorded completion.

- S² schedules eight participants at a time. Koi allows 128 outgoing and 128 incoming member sessions independently. Its TLS listener allows 512 connections. The four failing invocations peaked at 7–8 sampled Koi IPv4 connections to port 443, with at most 591 distinct local TCP ports in the 16,384-port dynamic range. Two concurrent readers reached 12 connections and returned all results. Samples can miss brief connections. No affected Linux listener reported kernel queue overflow or drops.
- Koi's `peer_handshakes_rejected` counter covers the Certmesh control listener. It cannot rule out a member admission failure. The TLS completion counter in `network/tls_front.rs` increments before routing to the member handler.
- In a synchronized 26-query batch one affected Linux peer recorded 26 TCP socket closures on port 443 and only 25 completed TLS handshakes. The failing socket had no payload bytes in either direction. The other 25 received 6,822–6,823 bytes each. This localizes that failure before the TLS ClientHello reached the peer, upstream of remote S² admission, local identity lookup on that peer and query execution.

#### Windows caller evidence

Two additional batches issued 32 and 28 fleet queries with member debug logging on the installed Windows daemon. Six short EOFs coincided with six Koi `member IPC client closed` entries reporting Winsock 10022 (`WSAEINVAL`). This indicates an invalid argument or socket state. Windows assigns code 10024 to too many open sockets. [Microsoft Winsock error definitions](https://learn.microsoft.com/en-us/windows/win32/winsock/windows-sockets-error-codes-2)

In the first batch, the two affected peers recorded 32 TCP closures each. One completed 31 TLS handshakes and the other completed 30. The three missing handshakes matched sockets with zero payload bytes in both directions.

The second batch included a 60-second Windows Winsock AFD trace. Matching the three 10022 timestamps to Koi's process, endpoint and connection lifetime yielded the same sequence each time. Times are milliseconds since each connect started.

| Sample | Connect start (1018) | Cleanup (1002) and abort (1032) | Connect completion (1017, status 0) | Sends (1003) |
| --- | ---: | ---: | ---: | ---: |
| A | 0 | 8.6 | 9.9 | 0 |
| B | 0 | 16.7 | 60.0 | 0 |
| C | 0 | 11.6 | 19.5 | 0 |

A different thread in the same Koi process cleaned up each socket before the initiating thread recorded successful completion. Koi logged 10022 in the same millisecond as cleanup. The failure is localized to Windows connection setup before the first recorded send. A socket readiness race is a hypothesis. Cleanup could itself be a consequence of an earlier error. Caller admission had already succeeded. Neither a full member semaphore nor remote query execution explains these three traces.

One 22.387-second invocation under sustained CPU pressure produced four additional EOFs and two eight-second member handshake timeouts. Koi logged five timeouts and one TLS close without notification in that interval. These events lack per-call correlation. The next invocation returned 13 results and one direct HTTP timeout, with incomplete discovery. Track this separately from the fast socket failures.

An isolated Windows client used the same Tokio 1.54.2 and Mio 1.2.6 versions, eight concurrent connections, TCP_NODELAY and fixed-size writes. All 4,000 loopback and 3,840 lab receiver exchanges succeeded, including CPU contention and vectored writes. No Koi or S² code was on this path. This control does not establish a general Tokio defect.

These traces left TCP connect, TCP_NODELAY and first TLS I/O in Koi's `crates/koi/src/surfaces/mesh/proof.rs` to distinguish. No evidence supported raising session limits or changing S² fan-out.

The temporary diagnostic task was removed. The original task definition and executable hash matched, one Koi daemon returned with 20 links and no attention items, and normal Windows fleet queries for the ask catalog, volume description and host rollup each returned 20/20. Product code, persistent settings and installed artifacts were unchanged.

#### Joint investigation

Koi independently reconstructed 267 connection lifetimes. Of those, 263 completed with sends, three matched the fast closures above, and one ended after about three seconds with an unsuccessful completion and no send. Keep that fourth case separate.

Tokio 1.54.2 returns from `connect_mio` after writable readiness and a clear socket error. Mio 1.2.6 also documents a `peer_addr()` check for pending connections. This difference suggests a measurement. Adding a wait before measuring could hide the timing issue.

#### Coordinated Windows diagnostics

On 2026-12-31 the Koi Implementor instrumented Koi 2.3.4 (`9ad0fd4a`) as the sole Windows daemon. The installed S² 0.6.6 client ran 116 measured `fleet/all ask gpu --json` queries through normal eight-way fan-out during compilation and recovery. All 116 accounted for 20 participants. Of these queries, 109 succeeded completely and seven had failures. The 2,320 participant outcomes comprised 2,312 successes and eight early EOFs. All eight occurred within the 31 queries averaging at least 90% workstation CPU. No requests were replayed.

| Matched Koi stage | Count | Evidence before local READY |
| --- | ---: | --- |
| TCP_NODELAY | 6 | Windows returned 10022 from `set_nodelay(true)` 7–11 µs after Tokio reported connect success. Zero TLS polls and zero bytes transferred. |
| Peer admission | 2 | The caller submitted its proof and was waiting for the admission byte when the shared five-second setup budget expired. |

**Confirmed immediate cause of the fast closures.** Koi's `proof::dial` propagates a socket tuning failure as a fatal dial error. At both failure stages `Router::client` closes the local pipe before READY, so the S² caller sees the same EOF before sending its application request. Immediate post-error peer probes succeeded and the pending socket error was clear on all six. Those probes cannot establish socket state at the earlier option call. A Windows connection finalization race remains a hypothesis. Neither the precise origin of 10022 nor the source of the admission delays is established. The shared budget covers the whole dial.

Koi verified restoration of the scheduled task, account, executable hash and logging configuration, removal of the temporary task and a single daemon with 20 links and zero attention items. S² independently verified the same 20 participants as before the window for `fleet/all ask gpu`, `fleet/all describe audio.playback.volume` and `fleet/all`. All 60 outcomes succeeded with no skips. This confirms recovery with the original installation. No production fix was applied.

#### Coordinated transport candidate and restoration

On 2026-12-31 Koi Implementor built a Windows candidate from the same shipped revision with socket tuning made advisory and session stages recorded separately. All 13 focused Koi tests passed. The candidate temporarily replaced the sole local daemon. The installed S² 0.6.6 reader issued two warmups followed by 116 sequential `s2 fleet/all ask gpu --json` queries, with 180 ms between calls, the existing eight-way fan-out and no retries. The workload was a local parallel release build. Message protection was outside this test.

| Observation | Instrumented baseline | Transport candidate |
| --- | ---: | ---: |
| Queries successful for all selected participants | 109/116 | 114/116 |
| Queries successful for all 20 original participants | 109/116 | 32/116 |
| Successful participant outcomes | 2,312/2,320 | 2,161/2,165 |
| Failures among selected participants | 0.345% | 0.185% |
| Queries averaging at least 90% workstation CPU | 31 | 34 |
| Successful outcomes in that CPU range | 612/620 | 612/616 |
| TCP_NODELAY errors followed by successful relay | 0/6 | 4/4 |
| Median / p95 query time, ms | 868.5 / 4,220 | 844.5 / 4,382 |

**The targeted fix worked under real load.** Four occurrences of Windows 10022 reached successful relay in queries 31, 83 (twice) and 88, all at 100% CPU. Each query returned every selected response. The other setup stages continued to fail closed. CPU pressure and participant counts varied between runs. The aggregate rates and nearest-rank p95 describe these samples only.

**Coverage changed during the experiment.** Both warmups returned 19/19. The measured roster contained 18 participants on queries 1–59, 19 on 60–66, 20 on 67–82, 18 on 83–95, 19 on 96–99 and 20 on 100–116. All 2,165 selected slots had exactly one result or failure with zero skips, unexpected identities or mismatched response kinds. Relative to a fixed 20, 155 slots were absent before dispatch. A successful command therefore did not guarantee full coverage.

Read-only checks of the four affected machines confirmed shutdowns and subsequent boots. One shutdown preceded the candidate swap, one occurred between warmup and load, and two occurred during query 82. All four machines subsequently showed Koi and S² active since boot with zero automatic restarts. The experiment did not initiate these shutdowns. This is different from the isolated status error reproduced below.

| Query | S² result | Koi events in the same window |
| --- | --- | --- |
| 82 | 18 successes, two early EOFs | Route permission denial and TLS connection reset (10054). Two remote shutdowns at 17:35:45 and 17:35:46 UTC fell inside the query window of 17:35:43.579–17:35:49.332 UTC. |
| 95 | 16 successes, one early EOF and one timeout | Member proof timed out on one session and ended with unexpected EOF on another. The 16.922 s query was the slowest measured. |

These correlations use time windows. They cannot attribute a given failure to a particular machine or establish the cause of the two proof failures. All four failures occurred under high CPU pressure. Retain the stage evidence and the roster denominator when evaluating follow-up work.

**Restoration passed.** Koi verified the original scheduled task XML, SYSTEM account, binary hash, removal of the diagnostic task and one running daemon with 20 links and zero attention items. The installed S² reader then verified `fleet/all ask gpu`, `fleet/all describe audio.playback.volume` and `fleet/all` against the original participant identities. All 60 responses matched the expected kinds with no failures or skips. The transport candidate was removed from service. No remote software or settings were changed by this test.

#### Member proof investigation

**Evidence boundary.** The original query 95 trace retained two Koi session outcomes in the proof stage. It did not identify the participants or the last completed operation. A read-only check of all 19 remote installations found no debug events in the sampled Koi logs and no member closure details for the interval, including after correcting the search window for one clock about 12 seconds ahead. The only machines booting near that query were already absent from its roster. There is no evidence of a rejected signature in the original trace.

The Windows [S² client](../../crates/s2-fleet/src/member.rs#L306) opens the pipe and then waits for `READY` under the [eight-second member connection limit](../../crates/s2-fleet/src/fanout.rs#L86). Koi's five-second outbound setup budget starts inside the daemon and spans TLS, proof and peer admission. The receiving Koi starts its own setup budget after TLS. The clocks start at different operations. A client timeout and a daemon EOF cannot be paired by error wording or order alone.

**Reproduction on 2026-12-31.** The installed reader used the same command, 180 ms spacing and no retries. Temporary participant indices and UTC query intervals joined the S² results to monotonic Koi session timings. An independent normal-priority thread recorded delays waking from a 100 ms wait. The instrumented Windows daemon was the only running Koi instance on the caller. No remote logging or services changed.

Both warmups returned 20/20. The next 116 queries averaged at least 90% workstation CPU on 58 calls. For 115 queries the original 20 participants produced 2,185 matched remote sessions and 115 local results. Twelve remote sessions failed, all under high load. Six reported proof timeout, three proof EOF, two failed at TLS and one timed out waiting for admission. The remaining query selected only 15 participants and produced 14 results and one read timeout with zero member sessions. That separate discovery event is excluded from setup measurements.

| Matched observation | What the timing establishes |
| --- | --- |
| Query 2, proof EOF | A task woken during TLS waited 11,879 ms before its next poll. The independent reader timer was at most 30 ms late. Koi finished TLS, wrote its identity and encountered EOF less than 1 ms later. S² had already timed out. |
| Query 58, two proof EOFs and one proof timeout | Two local identity lookups took 5,226 and 6,076 ms. The lookup takes the shared node lock. Elapsed time alone cannot distinguish a waiting thread from a descheduled lock holder. Across 127 snapshots, 399 of 402 ready-thread observations had priority 6 or 7. |
| Query 100, four proof timeouts | Three sessions reached their deadline within 1 ms of queueing the worker, after delays in earlier phases. The fourth had already spent over five seconds on TLS. |
| Query 101, proof timeout | The task waited 8,255 ms to resume while reading the challenge. The reader timer was at most 32 ms late. |

**Root cause of the reproduced failures.** The installed and diagnostic Windows tasks both used Task Scheduler priority 7. This launched Koi at base priority 6, below the compiler's 8. Under contention, runnable Koi work could wait longer than the entire setup budget. The stage recorded when the connection closed identifies where Koi noticed the elapsed deadline or EOF. It does not establish that proof computation was slow or that credentials failed validation. These measurements explain both observed failure classes without assigning an unrecorded cause to each original session. See Microsoft's [task priority mapping](https://learn.microsoft.com/en-us/windows/win32/taskschd/tasksettings-priority) and [thread scheduling rules](https://learn.microsoft.com/en-us/windows/win32/procthread/scheduling-priorities).

**Crossover control.** Koi Implementor changed only the temporary process priority in seven alternating 25-second blocks starting and ending at normal priority. The same reader ran 90 queries with all 20 participants. Compare only calls averaging at least 90% CPU that started and ended inside one block. Use nearest-rank percentiles for remote setup from dial start through peer admission.

| Process priority | Queries | Remote sessions | Setup p95 | Maximum | Setup ≥1 s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Below normal | 8 | 152 | 3,135 ms | 5,931 ms | 31 |
| Normal | 31 | 589 | 289 ms | 963 ms | 0 |

The crossover returned 1,799/1,800 results. Its only failure was in a query spanning a transition, excluded from both rows. The failed session itself ran entirely at below-normal priority. It waited 7,183 ms to resume after connect and encountered EOF during TLS. Other compilation jobs also ran on the workstation, so equal block duration does not imply equal load. After the first restoration all three fleet checks returned the original 20 participants, 60/60 with no skips.

#### Windows task correction and load verification

Koi's Windows adapter now shares a task definition between preview and registration for both the SYSTEM boot task and the per-user logon task (`crates/koi/src/platform/windows/task.rs` in Koi). It requests Task Scheduler priority 4 and checks the registered value. This gives the daemon normal scheduling without changing its account, authentication rules, setup budgets or S² concurrency. Applying the correction to an existing installation requires updating the task registration. Replacing the executable alone leaves the old priority in place.

Koi's workspace reported 494 tests passed and two intentionally ignored. Strict Clippy and formatting passed. Installer regression checks covered both scopes and PowerShell parsed both generated definitions. The second window used the same instrumented executable and original arguments under a temporary SYSTEM task with the corrected setting. Koi verified setting 4 and actual base priority 8 at launch. This exercised the live machine task behavior. The per-user task was outside the live test. Both warmups returned 20/20.

| Same 116-query workload | Priority 7 baseline | Priority 4 validation |
| --- | ---: | ---: |
| Queries with 20 original participants and no failures | 111 | 116 |
| Successful outcomes / selected participants | 2,302 / 2,315 | 2,320 / 2,320 |
| Remote Koi sessions | 2,185 | 2,204 |
| Setup failures (of which proof stage) | 12 (9) | 0 (0) |
| High-CPU queries / remote sessions | 58 / 1,083 | 44 / 836 |
| High-CPU setup p95 / maximum | 1,541 / 11,965 ms | 154 / 277 ms |
| High-CPU setup ≥1 s | 75 | 0 |
| High-CPU maximum delay from wake to next poll | 11,879 ms | 167 ms |

All 2,204 validation sessions reached successful relay, each matched to a unique query and participant. Sixteen timing records initially missing from the collector were recovered from the daemon logs and matched without replay. The final 20 queries returned 400/400 after the controlled load stopped. The validation had fewer high-CPU queries than the baseline. These results support the scheduling correction under the measured conditions and do not establish a universal latency bound.

**Final state.** Koi verified the original task XML, account, executable hash, sole running process, removal of the temporary registration and healthy links. S² independently confirmed the original base priority 6 and repeated the ask, namespace description and host rollup checks. All 60 responses matched the original 20 participants and expected response types, without failures or skips. The temporary participant map was removed. The correction is in Koi source and remains unapplied to the restored installation. No S² product code, persistent settings or remote installations changed. The separate discovery issue below remains open.

#### S² discovery degradation

**Confirmed cause of roster contraction.** A status lookup used only for the version field in the space summary gates access to the peer inventory. [`get_status`](../../crates/s2-fleet/src/koi/mod.rs#L527) applies `.ok()` to the entire call. [`checked_context`](../../crates/s2-fleet/src/koi/mod.rs#L259) returns `Ok(None)` for every status error as well as when Koi is disabled. [`plan_roster`](../../crates/s2-fleet/src/fanout.rs#L313) has already collected ordinary cards. Without a Koi context it cannot bind member calls or establish the local identity. [The engine](../../crates/s2-engine/src/fleet_exec.rs#L307) counts only the participants supplied to it. A read can therefore report success while excluding inventory-only participants. This happens before member selection. An established KOI/2 call is never retried over HTTP in this path.

An isolated diagnostic called the unmodified `MdnsFleetProvider::roster("all", false)` without dispatching any member requests. The loopback Koi fixture always had one local identity and 19 callable peers. Fourteen of those peers also had static cards. Multicast was disabled to hold ordinary discovery constant. Each row below varies only the stated condition.

| Condition | Peer inventory requests | Unique participants | Bound remote calls | Verified cards |
| --- | ---: | ---: | ---: | ---: |
| Healthy, before and after | 1 | 20 | 19 | 14 |
| Status headers or body delayed 2.85 s | 0 | 14 | 0 | 0 |
| Status HTTP 503 or invalid schema | 0 | 14 | 0 | 0 |
| Disabled or absent daemon | 0 | 14 | 0 | 0 |
| HTTPS metadata delayed 2.85 s | 1 | 20 | 19 | 14 |
| Peer inventory HTTP 503 or delayed 2.85 s | 1 | Explicit discovery error | — | — |

The installed Windows CLI independently ran `s2 fleet/all ask gpu --json` against loopback fixtures. With one static card, a 200 ms status delay retained the local participant. A delay beyond the 2.5 s status deadline removed it. Invalid status data and HTTP 503 had the same effect. The corresponding inventory failures stopped execution before any query POST. With 14 responsive static cards and delayed status, the CLI sent 14 direct read requests, received 14 results and exited successfully. Delaying just one card's read past six seconds produced 13 results, one HTTP timeout and exit 1. The HTTP timeout was a second failure after discovery had already contracted.

The historical load trace also lacks the usual inventory exchange during the smaller invocation. It records a 75-byte read without a response before socket cleanup. Two different local requests have that length, so the trace cannot identify the original status error. The controlled tests establish the S² decision that loses the roster independently of any Windows socket race. Preserve the distinction between an explicitly standalone caller, an absent daemon and an indeterminate status request when evaluating a correction.

#### Transport-independent requests, replies and gossip

Design only. Select the required trust for each participant before dispatch and retain it until completion. For an explicitly open LAN read, enforce the existing LAN capability and field restrictions before emitting any plaintext. An unsigned observation can satisfy only an ambient request and carries no authenticated machine identity. A failed status lookup cannot authorize open delivery.

At Koi `9ad0fd4a`, `certmesh/route.rs` binds proofs to a TLS exporter and `certmesh/transport/gossip.rs` advertises routes. Neither supplies portable evidence of who issued an application message. Independent message protection was requested from Koi separately from the socket candidate. A different return path alone cannot resolve either measured setup failure, which occurred before dispatch.

Koi would sign and verify the serialized message, including its purpose, mesh, authorized originating service, audience, identifier and expiration. When confidentiality is required it would encrypt for the recipient or authorized set. The audience can differ from the set of machines that carry the message. For example, an encrypted query may be relayed to a group, with each reply addressed only to the requester. Signed public announcements have no confidentiality guarantee.

Acceptance criteria for a future S² integration:

- Forward the same protected bytes over two paths. Check the origin independently of the last hop. Only the expected origin can fill its pending query slot, once. Bound duplicate tracking for unsolicited events separately. Do not turn duplicate delivery into a repeated action.
- Require the source's access policy before acquisition and again before sharing. Reject changes to audience, payload or purpose, expired messages and unauthorized origins. A relay outside the audience cannot read encrypted content.
- Test roster changes between send and receive. Exclude removed members from future confidential messages. Joining must not grant access to earlier ciphertext. Revocation cannot retract data already delivered. Distinguish unavailable membership evidence from open policy.
- Keep one S² decode and materialization path for accepted observations. Evaluate delivery, size limits and completion separately from origin verification.

### Remaining boundaries

The workload did not justify adding a LinqR operator. No claim is made that the transport streams individual rows, that a remote watch is supported or that in-flight native mutations can be rolled back by closing the terminal.
